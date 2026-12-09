//! Everything the log's fold layout is derived from, computed in one order.
//!
//! The fold needs four derived facts, and each depends on the ones before it:
//!
//! 1. **turn boundaries** — rows that end a turn, from `LogItem::raw`/kind;
//! 2. **card rows** — the spans a tool card or thinking card paints;
//! 3. **commentary runs** — narration rows, minus the card rows from (2);
//! 4. **the fold table** — runs and regions, using (1) and (3).
//!
//! They are captured once per frame and shared by the mutable layout-preparation
//! pass and the pure renderer. This keeps the fold table, visible-index mapping,
//! and summary cells on the same ordered snapshot, so a newly ended turn cannot
//! fold using stale inputs.
//!
//! The fold rules themselves live in the two state modules
//! ([`activity_region`] and [`tool_group`]); this module only sequences them.

use std::collections::BTreeSet;

use crate::state::{
    LogItem, ThinkingState, ToolBlock, ToolState,
    activity_region::{self, ActivityRegion, CommentaryRun},
    tool_group,
};

/// One fold: a tool-only run or a mixed activity region, drawn as one row.
#[derive(Debug, Clone)]
pub struct Fold {
    /// Physical row the summary is painted on.
    pub phys_idx: usize,
    /// Rows the fold occupies when expanded.
    pub expanded_rows: usize,
    /// Rows it occupies when folded (always 1 today: the summary).
    pub folded_rows: usize,
    pub folded: bool,
    /// Stable identity used by both the summary cell and its hit target.
    pub identity: String,
    /// `Some` for a tool-only run, `None` for a mixed region.
    pub run: Option<tool_group::ToolRun>,
    /// `Some` for a mixed region, `None` for a tool-only run.
    pub region: Option<ActivityRegion>,
}

impl Fold {
    /// Whether this fold hides `phys` — everything after its summary row.
    fn hides(&self, phys: usize) -> bool {
        self.folded && phys > self.phys_idx && phys < self.phys_idx + self.expanded_rows
    }
}

/// The log's derived fold layout and the caches keyed on it.
#[derive(Debug, Default)]
pub struct LogProjection {
    /// `ToolState::fold_rev` this was built from; keys every cache below.
    pub rev: u64,
    /// The card row spans [`commentary_runs`](Self::commentary_runs) was built
    /// against, as `(first_row, rows)` pairs, tool cards first.
    ///
    /// The render pass needs the same pairs to know which rows a card paints;
    /// sharing them is what keeps "not narration" and "painted by a card"
    /// one fact instead of two scans that can drift.
    pub card_row_spans: Vec<(usize, usize)>,
    turn_boundary_rows: BTreeSet<usize>,
    commentary_runs: Vec<CommentaryRun>,
    runs_covered_by_region: BTreeSet<usize>,
    folds: Vec<Fold>,
}

impl LogProjection {
    /// Derive everything the fold needs from the log and the cards in it.
    ///
    /// The order is the contract: turn boundaries and card rows first, then
    /// narration runs (which must not swallow a card's blank rows), then the
    /// fold table (whose regions must not span a turn).
    pub fn capture(
        items: &[LogItem],
        tool_blocks: &[ToolBlock],
        thinking: &ThinkingState,
        state: &ToolState,
        fold_commentary: bool,
    ) -> Self {
        let turn_boundary_rows: BTreeSet<usize> = (0..items.len())
            .filter(|&phys| ends_turn(&items[phys]))
            .collect();

        // Card rows: a card's blank placeholder rows are not narration. The
        // scan and the renderer must agree on this set, which is why both read
        // it from here.
        let mut card_owned: BTreeSet<usize> = BTreeSet::new();
        let mut card_row_spans: Vec<(usize, usize)> = Vec::new();
        for block in tool_blocks {
            let rows = block.output.visual_rows(false).max(1);
            card_row_spans.push((block.phys_idx, rows));
            card_owned.extend(block.phys_idx..block.phys_idx + rows);
        }
        for active in &state.active {
            let rows = active.output.visual_rows(false).max(1);
            card_row_spans.push((active.phys_idx, rows));
            card_owned.extend(active.phys_idx..active.phys_idx + rows);
        }
        for block in &thinking.blocks {
            let rows = crate::render::cells::thinking::COMPLETED_THINKING_ROWS;
            card_row_spans.push((block.phys_idx, rows));
            card_owned.extend(block.phys_idx..block.phys_idx + rows);
        }
        if let Some(active) = thinking.active.as_ref() {
            let rows =
                crate::render::cells::thinking::thinking_visual_rows(active.body_line_count());
            card_row_spans.push((active.phys_idx, rows));
            card_owned.extend(active.phys_idx..active.phys_idx + rows);
        }

        let commentary_runs = if fold_commentary {
            activity_region::commentary_runs(items, |phys| card_owned.contains(&phys))
        } else {
            Vec::new()
        };

        let regions_found = activity_region::regions_with_commentary(
            &thinking.blocks,
            tool_blocks,
            &commentary_runs,
            |phys| turn_boundary_rows.contains(&phys),
        );
        // A run inside a mixed region folds with that region: an independent
        // run summary would paint a second row for a stretch the region already
        // stands for.
        let covered = |phys: usize| {
            regions_found
                .iter()
                .any(|region| region.folds_here() && region.contains(phys))
        };
        let mut folds: Vec<Fold> = tool_group::runs(tool_blocks)
            .into_iter()
            .filter(|run| !covered(run.phys_idx))
            .filter_map(|run| {
                let identity = tool_group::run_key(tool_blocks, &run)?.to_string();
                Some(Fold {
                    phys_idx: run.phys_idx,
                    expanded_rows: run.expanded_rows,
                    folded_rows: run.folded_rows,
                    folded: tool_group::is_folded(tool_blocks, &run, state),
                    identity,
                    run: Some(run),
                    region: None,
                })
            })
            .collect();
        folds.extend(regions_found.into_iter().map(|region| Fold {
            phys_idx: region.phys_idx,
            expanded_rows: region.expanded_rows,
            folded_rows: region.folded_rows,
            folded: activity_region::is_folded(
                tool_blocks,
                &region,
                &state.folded_regions,
                &state.unfolded_regions,
            ),
            identity: region.key.clone(),
            run: None,
            region: Some(region),
        }));
        folds.sort_by_key(|fold| fold.phys_idx);

        let runs_covered_by_region = folds
            .iter()
            .filter(|fold| fold.folded)
            .filter_map(|fold| fold.region.as_ref())
            .flat_map(|region| {
                folds
                    .iter()
                    .filter_map(|candidate| candidate.run.as_ref())
                    .filter_map(|run| region.contains(run.phys_idx).then_some(run.phys_idx))
            })
            .collect();

        Self {
            rev: state.fold_rev,
            card_row_spans,
            turn_boundary_rows,
            commentary_runs,
            runs_covered_by_region,
            folds,
        }
    }

    pub fn turn_boundary_rows(&self) -> &BTreeSet<usize> {
        &self.turn_boundary_rows
    }

    /// Whether this physical row ends a turn (see [`Self::capture`]).
    pub fn is_turn_boundary(&self, phys: usize) -> bool {
        self.turn_boundary_rows.contains(&phys)
    }

    pub fn commentary_runs(&self) -> &[CommentaryRun] {
        &self.commentary_runs
    }

    pub fn runs_covered_by_region(&self) -> &BTreeSet<usize> {
        &self.runs_covered_by_region
    }

    pub fn folds(&self) -> &[Fold] {
        &self.folds
    }

    /// A tool-only run that starts at `phys` and is currently folded.
    pub fn folded_run_at(&self, phys: usize) -> Option<&tool_group::ToolRun> {
        self.folds
            .iter()
            .find(|fold| fold.folded && fold.phys_idx == phys)
            .and_then(|fold| fold.run.as_ref())
    }

    /// A mixed activity region that starts at `phys` and is currently folded.
    pub fn folded_region_at(&self, phys: usize) -> Option<&ActivityRegion> {
        self.folds
            .iter()
            .find(|fold| fold.folded && fold.phys_idx == phys)
            .and_then(|fold| fold.region.as_ref())
    }

    /// Stable identity of an expanded tool run whose head is `phys`.
    pub fn expanded_run_head_at(&self, phys: usize) -> Option<&str> {
        self.folds
            .iter()
            .find(|fold| !fold.folded && fold.phys_idx == phys && fold.run.is_some())
            .map(|fold| fold.identity.as_str())
    }

    /// Stable identity of an expanded activity region whose head is `phys`.
    pub fn expanded_region_head_at(&self, phys: usize) -> Option<&str> {
        self.folds
            .iter()
            .find(|fold| {
                !fold.folded
                    && fold.phys_idx == phys
                    && fold.region.as_ref().is_some_and(ActivityRegion::folds_here)
            })
            .map(|fold| fold.identity.as_str())
    }

    /// Build a folded tool-run cell from this frame's captured fold table.
    pub fn folded_run_cell_at(
        &self,
        phys: usize,
        tools: &ToolState,
        theme: &crate::theme::Theme,
        msgs: &crate::i18n::Messages,
    ) -> Option<crate::render::cells::tool_run::ToolRunCell> {
        let fold = self
            .folds
            .iter()
            .find(|fold| fold.folded && fold.phys_idx == phys)?;
        let run = fold.run.as_ref()?;
        let members = run
            .members
            .iter()
            .filter_map(|&index| tools.blocks.get(index))
            .map(|block| (block.output.phase, block.output.title_raw.clone()))
            .collect();
        let elapsed = tool_group::total_span(&tools.blocks, run);
        Some(
            crate::render::cells::tool_run::ToolRunCell::new(
                run, members, elapsed, true, theme, msgs,
            )
            .with_identity(fold.identity.clone()),
        )
    }

    /// Build a folded activity-region cell from the region already captured for
    /// this frame; rendering never reconstructs regions once per visible row.
    pub fn folded_region_cell_at(
        &self,
        phys: usize,
        thinking: &ThinkingState,
        tools: &ToolState,
        theme: &crate::theme::Theme,
        msgs: &crate::i18n::Messages,
    ) -> Option<crate::render::cells::activity_region::ActivityRegionCell> {
        let fold = self
            .folds
            .iter()
            .find(|fold| fold.folded && fold.phys_idx == phys)?;
        let region = fold.region.as_ref()?;
        let titles = region
            .members
            .iter()
            .filter(|member| member.kind == activity_region::RegionMemberKind::Tool)
            .filter_map(|member| tools.blocks.get(member.index))
            .map(|block| (block.output.phase, block.output.title_raw.clone()))
            .collect();
        let elapsed = activity_region::total_span(&thinking.blocks, &tools.blocks, region);
        Some(
            crate::render::cells::activity_region::ActivityRegionCell::new(
                region,
                region.thoughts(),
                region.commentary(),
                titles,
                elapsed,
                true,
                theme,
                msgs,
            ),
        )
    }

    /// Is this physical row hidden by a folded run or region?
    ///
    /// The fold's first row carries the summary, so only the members after it
    /// disappear.
    pub fn hides(&self, phys: usize) -> bool {
        self.folds.iter().any(|fold| fold.hides(phys))
    }

    /// Rows the fold starting at `phys` reserves, or `None` when nothing
    /// starts there.
    pub fn folded_rows_at(&self, phys: usize) -> Option<usize> {
        self.folds
            .iter()
            .find(|fold| fold.folded && fold.phys_idx == phys)
            .map(|fold| fold.folded_rows)
    }
}

/// Whether a log row ends a turn.
///
/// Two things end a turn on screen: the trailing separator `TaskComplete`
/// appends, and the blank row a user message opens with. Both occupy a row of
/// their own, so both already break adjacency — but `activity_region` reads
/// rows, not turns, and a turn end that left no row would let two turns fuse
/// into one summary. Handing the answer in keeps the rule honest about what
/// the guarantee rests on.
fn ends_turn(item: &LogItem) -> bool {
    crate::render::cells::separator::is_task_end_separator(&item.raw)
        || (item.raw.is_empty() && item.kind.is_user())
}

#[cfg(test)]
mod tests;
