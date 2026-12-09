//! Interface tests for [`LogProjection`].
//!
//! These replace `crates/tui/src/render/fold.rs`'s unit tests: the fold
//! decisions are unchanged, but they are now asserted through the one capture
//! that also derives turn boundaries and narration runs — the ordering bug
//! those tests could not see.

use super::*;
use crate::{
    state::thinking::ThinkingBlock,
    widgets::tool_widget::{ToolLayout, ToolPhase, ToolRenderOutput},
};
use ratatui::text::Line;
use std::time::Duration;

fn block(tool_id: &str, phys_idx: usize, phase: ToolPhase) -> ToolBlock {
    ToolBlock {
        phys_idx,
        tool_id: tool_id.to_string(),
        output: ToolRenderOutput {
            title_raw: format!("$ Bash  {tool_id}"),
            phase,
            permission_label: None,
            error_message: None,
            duration_us: None,
            size_bytes: None,
            tool_name: "bash".to_string(),
            use_diff_gutter: false,
            arg_summary: tool_id.to_string(),
            arg_full: String::new(),
            layout: ToolLayout {
                preview_lines: 0,
                has_detail_card: false,
                detail_collapsed: true,
            },
            live_detail: false,
            detail_preview: Vec::new(),
            detail_total_lines: 0,
            detail_full: None,
            subagent_id: None,
            subagent_model: None,
            subagent_tokens: None,
            subagent_context_window: None,
            task_id: None,
            visual_kind: tact_protocol::ToolVisualKind::Command,
        },
        span: None,
    }
}

fn card(block_id: &str, phys_idx: usize) -> ThinkingBlock {
    ThinkingBlock::new(
        block_id.to_string(),
        phys_idx,
        "reasoned".into(),
        "reasoned".into(),
        Vec::new(),
        Duration::from_millis(200),
    )
}

fn three_successful() -> Vec<ToolBlock> {
    vec![
        block("a", 1, ToolPhase::Success),
        block("b", 3, ToolPhase::Success),
        block("c", 5, ToolPhase::Success),
    ]
}

/// The log's rows for these fixtures: blank rows only, no user rows and no
/// turn separators.
fn blank_log(rows: usize) -> Vec<LogItem> {
    (0..rows)
        .map(|_| {
            LogItem::new(
                Line::default(),
                String::new(),
                crate::LogItemKind::SystemTool,
            )
        })
        .collect()
}

fn capture(items: &[LogItem], blocks: &[ToolBlock], thinking: &ThinkingState) -> LogProjection {
    LogProjection::capture(items, blocks, thinking, &ToolState::default(), false)
}

#[test]
fn a_settled_run_starts_folded_and_hides_its_members() {
    let blocks = three_successful();
    let projection = capture(&blank_log(7), &blocks, &ThinkingState::default());
    assert!(
        projection.folded_run_at(1).is_some(),
        "the run starts folded"
    );
    assert!(!projection.hides(1), "the summary row itself is visible");
    assert!(projection.hides(3), "member b is hidden");
    assert!(projection.hides(5), "member c is hidden");
}

#[test]
fn expanding_shows_every_member_again() {
    let blocks = three_successful();
    let state = ToolState {
        blocks: blocks.clone(),
        ..ToolState::default()
    };
    let mut state = state;
    assert!(state.toggle_run_at(1));
    let projection = LogProjection::capture(
        &blank_log(7),
        &blocks,
        &ThinkingState::default(),
        &state,
        false,
    );
    assert!(projection.folded_run_at(1).is_none());
    for phys in [1, 3, 5] {
        assert!(!projection.hides(phys), "{phys} must be visible again");
    }
}

#[test]
fn a_live_run_never_folds() {
    let blocks = vec![
        block("a", 1, ToolPhase::Success),
        block("b", 3, ToolPhase::Running),
    ];
    let projection = capture(&blank_log(5), &blocks, &ThinkingState::default());
    assert!(projection.folded_run_at(1).is_none());
    assert!(!projection.hides(3));
}

#[test]
fn a_gap_between_runs_keeps_them_apart() {
    let blocks = vec![
        block("a", 1, ToolPhase::Success),
        block("b", 3, ToolPhase::Success),
        block("c", 9, ToolPhase::Success),
        block("d", 11, ToolPhase::Success),
    ];
    let projection = capture(&blank_log(13), &blocks, &ThinkingState::default());
    assert!(projection.folded_run_at(1).is_some());
    assert!(projection.folded_run_at(9).is_some());
    assert!(projection.hides(3), "first run's member");
    assert!(
        !projection.hides(6),
        "the gap row is not part of either run"
    );
    assert!(projection.hides(11), "second run's member");
}

#[test]
fn a_card_and_the_calls_after_it_fold_as_one_region() {
    // Card at row 1 (one row), calls at 2 and 4.
    let blocks = vec![
        block("a", 2, ToolPhase::Success),
        block("b", 4, ToolPhase::Success),
    ];
    let thinking = ThinkingState {
        blocks: vec![card("t1", 1)],
        ..Default::default()
    };
    let projection = capture(&blank_log(7), &blocks, &thinking);
    let region = projection
        .folded_region_at(1)
        .expect("a mixed region folds by default");
    assert_eq!(region.thoughts(), 1);
    assert_eq!(region.tools(), 2);
    assert_eq!(
        projection.folded_run_at(1),
        None,
        "the region wins: a tool-only run does not start at the card"
    );
    assert!(!projection.hides(1), "the summary row stays visible");
    assert!(projection.hides(2), "the first call is behind the summary");
    assert!(projection.hides(4), "the second call is too");
}

#[test]
fn a_tool_only_run_still_folds_through_the_tool_group() {
    let blocks = three_successful();
    let projection = capture(&blank_log(7), &blocks, &ThinkingState::default());
    assert!(projection.folded_region_at(1).is_none());
    assert!(projection.folded_run_at(1).is_some());
}

#[test]
fn a_folded_region_reserves_one_row_where_it_starts() {
    let blocks = vec![block("a", 2, ToolPhase::Success)];
    let thinking = ThinkingState {
        blocks: vec![card("t1", 1)],
        ..Default::default()
    };
    let projection = capture(&blank_log(5), &blocks, &thinking);
    assert_eq!(
        projection.folded_rows_at(1),
        Some(1),
        "the card's own row becomes the summary row"
    );
}

/// **The ordering fix.** A turn boundary must be derived from the log in the
/// same pass as the fold table: reading the previous frame's set let two turns
/// share one summary on the frame a turn ended.
#[test]
fn a_turn_boundary_ends_the_region_in_the_same_pass() {
    let mut items = blank_log(8);
    items[3] = LogItem::new(
        Line::default(),
        crate::render::cells::separator::task_end_separator_raw(7),
        crate::LogItemKind::SystemPlain(crate::SystemMsgStyle::Default),
    );
    // A card before and after the separator, with a call after each: without
    // the boundary they would be one region.
    let thinking = ThinkingState {
        blocks: vec![card("t1", 1), card("t2", 5)],
        ..Default::default()
    };
    let blocks = vec![
        block("a", 2, ToolPhase::Success),
        block("b", 6, ToolPhase::Success),
    ];

    let projection = capture(&items, &blocks, &thinking);

    assert!(projection.is_turn_boundary(3));
    assert_eq!(
        projection.folded_region_at(5).map(|r| r.thoughts()),
        Some(1),
        "the second card heads its own region, not the first's"
    );
    assert_ne!(
        projection.folded_region_at(1).map(|r| r.phys_idx),
        projection.folded_region_at(5).map(|r| r.phys_idx),
    );
}

/// The card spans the projection reports are the same set the narration scan
/// excluded, so a blank row a card paints cannot join a narration run.
#[test]
fn narration_runs_never_swallow_a_cards_blank_rows() {
    let mut items = blank_log(8);
    for item in items.iter_mut().take(2) {
        item.kind = crate::LogItemKind::AssistantCommentary;
        item.raw = "narration".into();
    }
    // Row 2 is a one-row card: blank like a paragraph gap, but painted.
    let thinking = ThinkingState {
        blocks: vec![card("t1", 2)],
        ..Default::default()
    };
    let projection = LogProjection::capture(&items, &[], &thinking, &ToolState::default(), true);

    assert!(projection.card_row_spans.contains(&(2, 1)));
    let runs = projection.commentary_runs();
    let crosses_card = runs
        .iter()
        .any(|run| run.phys_idx <= 2 && 2 < run.phys_idx + run.rows);
    assert!(!crosses_card, "the run absorbed the card's row: {runs:?}");
}
