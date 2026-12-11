//! The Trajectory page's own state and decisions.
//!
//! The page used to be nine loose `trajectory_*` fields on `DesktopRoot` plus
//! eight methods that walked them, so "what does the page remember" was only
//! answerable by grepping root. This module owns that state and every decision
//! that can be made without gpui:
//!
//! - the cached ledger projection (rebuilt on transcript revision, not per
//!   frame),
//! - the live query and the 1-based indexes it keeps,
//! - which record is selected, and whether the query still shows it,
//! - the ledger rows and the footer subtitle.
//!
//! What stays on `DesktopRoot` is only what needs an `Entity`/`Context`: the
//! search input, the list scroller, and the canvas track cell. Splitting there
//! is the point — those three are wiring, the rest is the page.

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    sync::Arc,
};

use gpui::{
    AnyElement, ClickEvent, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, canvas, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex};
use tact_desktop_core::{
    TrajectoryRecord, TrajectoryRecordId, TrajectorySummary, TrajectoryView, TranscriptView,
};

use crate::i18n::{self, TextKey};

use super::{
    shell::TrajectoryDetailTab,
    trajectory::{self as ledger, LedgerRow, StatsLabels, StatsLine, SummaryLine},
};

/// Everything the Trajectory page remembers between frames.
#[derive(Default)]
pub(crate) struct TrajectoryPane {
    /// The projection, keyed on the transcript revision it was built from.
    ///
    /// `RefCell` because the render pass reads it through `&self`: the page
    /// must be able to answer "the ledger for this revision" while it holds
    /// immutable borrows of the rest of the root.
    view: RefCell<Option<(u64, Arc<TrajectoryView>)>>,
    selected: Option<TrajectoryRecordId>,
    tab: TrajectoryDetailTab,
    query: String,
    /// The selected record's list position, so the list can paint it without
    /// re-walking the projection every frame.
    selected_index: Option<usize>,
}

impl TrajectoryPane {
    pub(crate) fn tab(&self) -> TrajectoryDetailTab {
        self.tab
    }

    pub(crate) fn set_tab(&mut self, tab: TrajectoryDetailTab) -> bool {
        if self.tab == tab {
            return false;
        }
        self.tab = tab;
        true
    }

    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    pub(crate) fn selected(&self) -> Option<TrajectoryRecordId> {
        self.selected
    }

    pub(crate) fn selected_index(&self) -> Option<usize> {
        self.selected_index
    }

    /// Drop the selection (leaving the page, or clearing it by hand).
    pub(crate) fn clear_selection(&mut self) {
        self.selected = None;
        self.selected_index = None;
    }

    /// The ledger for `revision`, rebuilt only when the transcript changed.
    ///
    /// The projection is pure, so the cache key can be the revision alone: a
    /// transcript that did not change cannot produce a different ledger.
    pub(crate) fn view(&self, revision: u64, transcript: &TranscriptView) -> Arc<TrajectoryView> {
        if let Some((cached, view)) = self.view.borrow().as_ref()
            && *cached == revision
        {
            return view.clone();
        }
        let view = Arc::new(TrajectoryView::from_transcript(transcript));
        *self.view.borrow_mut() = Some((revision, view.clone()));
        view
    }

    /// Change the live query. Returns `true` when it actually changed.
    pub(crate) fn set_query(&mut self, query: String) -> bool {
        if self.query == query {
            return false;
        }
        self.query = query;
        true
    }

    /// Whether the current query still shows the selection.
    ///
    /// The two `None` cases are not the same question: no selection is always
    /// fine, while a selection with no query filter is "shown" only if the
    /// record still exists in the ledger.
    pub(crate) fn shows_selected(&self, view: &TrajectoryView) -> bool {
        let Some(id) = self.selected else {
            return true;
        };
        let Some(visible) = self.visible_indexes(view) else {
            return view.position_of(id).is_some();
        };
        view.position_of(id)
            .is_some_and(|position| visible.contains(&(position + 1)))
    }

    /// 1-based record indexes the live query keeps, or `None` for "all".
    ///
    /// One-based on purpose: the ledger prints `#N` with the same numbering, so
    /// a search result list can drive it without translating.
    pub(crate) fn visible_indexes(&self, view: &TrajectoryView) -> Option<Vec<usize>> {
        if self.query.trim().is_empty() {
            return None;
        }
        Some(
            view.matches(&self.query)
                .into_iter()
                .map(|position| position + 1)
                .collect(),
        )
    }

    /// One list item per ledger row, filtered by the live query.
    pub(crate) fn list_rows(&self, view: &TrajectoryView) -> Vec<LedgerRow> {
        let visible = self.visible_indexes(view);
        ledger::ledger_rows(view, visible.as_deref())
    }

    /// Select a record that exists. Returns `false` for a stale id.
    ///
    /// The list index is recorded beside the id but is not the answer: a
    /// query can hide the selected row, in which case there is nothing to
    /// reveal even though the selection is valid.
    pub(crate) fn select(&mut self, id: TrajectoryRecordId, view: &TrajectoryView) -> bool {
        if view.position_of(id).is_none() {
            return false;
        }
        self.selected = Some(id);
        let rows = self.list_rows(view);
        self.selected_index = rows.iter().position(|row| row.id == id);
        true
    }

    /// Recompute the selected row's list position after the filter moved.
    pub(crate) fn refresh_selected_index(&mut self, rows: &[LedgerRow]) {
        self.selected_index = rows.iter().position(|row| Some(row.id) == self.selected);
    }

    /// The record the detail panel shows, cloned so the render pass can hold
    /// it while it mutates the root.
    pub(crate) fn selected_record(&self, view: &TrajectoryView) -> Option<TrajectoryRecord> {
        view.record(view.position_of(self.selected?)?).cloned()
    }

    /// The ledger's footer subtitle: `None` with no query, the empty-state
    /// sentence when nothing matches, else `shown / total`.
    pub(crate) fn subtitle(&self, shown: usize, total: usize, empty_label: &str) -> Option<String> {
        if self.query.trim().is_empty() {
            None
        } else if shown == 0 {
            Some(empty_label.to_string())
        } else {
            Some(format!("{shown} / {total}"))
        }
    }
}

/// Colours the Trajectory overview needs and the theme does not name.
///
/// The lanes borrow the shell's state colours instead of introducing a second
/// palette, so a tool block reads as the same "activity" colour as a running
/// tool card.
pub(crate) struct TrajectoryPalette {
    pub(crate) lanes: [gpui::Hsla; 3],
    pub(crate) rule: gpui::Hsla,
    pub(crate) selection: gpui::Hsla,
    pub(crate) accent: gpui::Hsla,
    pub(crate) error: gpui::Hsla,
}

impl TrajectoryPalette {
    pub(crate) fn new(theme: &gpui_component::Theme) -> Self {
        let dark = theme.is_dark();
        let input = theme.success.opacity(if dark { 0.69 } else { 0.75 });
        let model = if dark {
            gpui::rgba(0xbf8bffc4).into()
        } else {
            gpui::rgba(0xa06be0c8).into()
        };
        let tools = theme.warning.opacity(if dark { 0.88 } else { 0.85 });
        Self {
            lanes: [input, model, tools],
            rule: theme.border,
            selection: theme.primary.opacity(0.12),
            accent: theme.primary,
            error: theme.danger,
        }
    }

    /// Fade a block that the live search filtered out.
    pub(crate) fn dim(&self, color: gpui::Hsla) -> gpui::Hsla {
        let mut faded = color;
        faded.a *= 0.22;
        faded
    }
}

/// Paints one rectangle, optionally with a border.
pub(crate) fn paint_rect(
    left: gpui::Pixels,
    top: gpui::Pixels,
    width: gpui::Pixels,
    height: gpui::Pixels,
    background: gpui::Hsla,
    radius: gpui::Pixels,
    border: Option<gpui::Hsla>,
) -> gpui::PaintQuad {
    gpui::quad(
        gpui::Bounds {
            origin: gpui::point(left, top),
            size: gpui::size(width, height),
        },
        radius,
        background,
        if border.is_some() { radius } else { px(0.) },
        border.unwrap_or_else(gpui::transparent_black),
        gpui::BorderStyle::Solid,
    )
}

/// One Trajectory ledger item: a turn header plus the record beside it.
///
/// The row is deliberately monospaced and label-first — the ledger is evidence,
/// not prose — and every row activates the same selection the overview's block
/// does, so the two views drive one selection.
pub(crate) fn ledger_row_element(
    row: &super::trajectory::LedgerRow,
    selected: bool,
    on_select: impl Fn(TrajectoryRecordId, &mut gpui::App) + Clone + 'static,
    palette: LedgerPalette,
    language: tact_catalog::CatalogLocale,
) -> AnyElement {
    let id = row.index;
    let record_id = row.id;
    let kind = row.kind_label;
    let (kind_bg, kind_fg) = palette.kind(kind);
    let select = on_select.clone();
    let text = row.text.clone();
    let duration = row.duration.clone();
    let status = row.status;
    let failed = row.failed;
    let starts_turn = row.starts_turn;
    let turn = row.turn;
    v_flex()
        .id(SharedString::from(format!("trajectory-row-{id}")))
        .debug_selector(move || format!("trajectory-row-{id}"))
        .role(Role::ListItem)
        .aria_selected(selected)
        .aria_label(format!("#{id} {kind} {text}"))
        .w_full()
        .min_w_0()
        .when(starts_turn, |item| {
            item.child(
                h_flex()
                    .id(SharedString::from(format!("trajectory-turn-{id}")))
                    .debug_selector(move || format!("trajectory-turn-{id}"))
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .pt(px(12.))
                    .pb(px(5.))
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_semibold()
                            .font_family(crate::theme::MONO_FONT_FAMILY)
                            .text_color(palette.muted)
                            .child(format!(
                                "{} {}",
                                i18n::text(language, TextKey::TurnPrefix),
                                turn
                            )),
                    )
                    .child(div().flex_1().h(px(1.)).bg(palette.rule)),
            )
        })
        .child(
            h_flex()
                .id(SharedString::from(format!("trajectory-record-{id}")))
                .debug_selector(move || format!("trajectory-record-{id}"))
                .role(Role::Button)
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.bg(palette.selected_row))
                .aria_label(format!("#{id} {kind}"))
                .cursor_pointer()
                .w_full()
                .min_w_0()
                .items_center()
                .gap(px(9.))
                .px(px(10.))
                .py(px(6.))
                .when(selected, |line| line.bg(palette.selected_row))
                .hover(|style| style.bg(palette.hover_row))
                .child(
                    div()
                        .flex_none()
                        .w(px(30.))
                        .text_size(px(10.))
                        .font_family(crate::theme::MONO_FONT_FAMILY)
                        .text_color(palette.muted)
                        .child(format!("{id}")),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(74.))
                        .rounded(px(4.))
                        .bg(kind_bg)
                        .py(px(1.))
                        .text_size(px(9.5))
                        .font_semibold()
                        .font_family(crate::theme::MONO_FONT_FAMILY)
                        .text_color(kind_fg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(kind),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(if failed { palette.danger } else { palette.ink })
                        .child(text),
                )
                .when_some(duration, |line, duration| {
                    line.child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .font_family(crate::theme::MONO_FONT_FAMILY)
                            .text_color(palette.muted)
                            .child(duration),
                    )
                })
                .when(failed, |line| {
                    line.child(
                        div()
                            .flex_none()
                            .rounded(px(3.))
                            .bg(palette.danger_chip)
                            .px(px(4.))
                            .py(px(1.))
                            .text_size(px(9.5))
                            .font_family(crate::theme::MONO_FONT_FAMILY)
                            .text_color(palette.danger)
                            .child(status),
                    )
                })
                .on_click(move |_, _, cx: &mut gpui::App| select(record_id, cx)),
        )
        .into_any_element()
}

/// The ledger's colours, resolved from the theme once per frame.
///
/// `gpui::rgba` is RRGGBBAA, so every alpha here is written as a trailing
/// byte rather than OR-ed on: a mistaken `.into()` on `0xrrggbb22` would paint
/// a fully transparent tint and the chip would read as an empty box.
#[derive(Clone, Copy)]
pub(crate) struct LedgerPalette {
    ink: gpui::Hsla,
    muted: gpui::Hsla,
    danger: gpui::Hsla,
    user: (gpui::Hsla, gpui::Hsla),
    context: (gpui::Hsla, gpui::Hsla),
    assistant: (gpui::Hsla, gpui::Hsla),
    tool: (gpui::Hsla, gpui::Hsla),
    gate: (gpui::Hsla, gpui::Hsla),
    error: (gpui::Hsla, gpui::Hsla),
    other: (gpui::Hsla, gpui::Hsla),
    rule: gpui::Hsla,
    selected_row: gpui::Hsla,
    hover_row: gpui::Hsla,
    danger_chip: gpui::Hsla,
}

impl LedgerPalette {
    pub(crate) fn new(theme: &gpui_component::Theme) -> Self {
        let dark = theme.is_dark();
        let ink = theme.foreground;
        let muted = theme.muted_foreground;
        // Tints are the state colours at ~13% and the label colours are the
        // same hue at full strength, so a chip stays legible in both themes.
        let chip = |tint: u32, label: u32, tint_alpha: u8| {
            (
                gpui::Hsla::from(gpui::rgba((tint << 8) | tint_alpha as u32)),
                gpui::Hsla::from(gpui::rgba((label << 8) | 0xff)),
            )
        };
        let (user, user_label) = (
            theme.primary.opacity(if dark { 0.22 } else { 0.13 }),
            theme.primary,
        );
        let (context, context_label) = if dark {
            chip(0x30d158, 0x63e07f, 0x38)
        } else {
            chip(0x30d158, 0x1f7a3a, 0x22)
        };
        let (assistant, assistant_label) = if dark {
            chip(0xbf8bff, 0xd0aaff, 0x38)
        } else {
            chip(0xa06be0, 0x6b41a8, 0x22)
        };
        let (tool, tool_label) = if dark {
            chip(0xff9f0a, 0xffc061, 0x38)
        } else {
            chip(0xf08a1e, 0xa45c06, 0x22)
        };
        let (gate, gate_label) = if dark {
            chip(0xff9f0a, 0xffd08a, 0x38)
        } else {
            chip(0xff9f0a, 0xa45c06, 0x26)
        };
        let (error, error_label) = if dark {
            chip(0xff453a, 0xff8a80, 0x38)
        } else {
            chip(0xff453a, 0xd70015, 0x22)
        };
        let (other, other_label) = if dark {
            chip(0x98989d, 0xd8d8dc, 0x30)
        } else {
            chip(0x8e8e93, 0x545458, 0x22)
        };
        Self {
            ink,
            muted,
            danger: theme.danger,
            user: (user, user_label),
            context: (context, context_label),
            assistant: (assistant, assistant_label),
            tool: (tool, tool_label),
            gate: (gate, gate_label),
            error: (error, error_label),
            other: (other, other_label),
            rule: theme.border,
            selected_row: theme.primary.opacity(if dark { 0.20 } else { 0.10 }),
            hover_row: if dark {
                gpui::rgba(0xffffff0f).into()
            } else {
                gpui::rgba(0x0000000a).into()
            },
            danger_chip: theme.danger.opacity(if dark { 0.22 } else { 0.12 }),
        }
    }

    /// The kind chip's tint and label colours.
    fn kind(&self, kind: &str) -> (gpui::Hsla, gpui::Hsla) {
        match kind {
            "USER" => self.user,
            "CONTEXT" => self.context,
            "ASSISTANT" => self.assistant,
            "TOOL" => self.tool,
            "GATE" => self.gate,
            "ERROR" => self.error,
            _ => self.other,
        }
    }
}

pub(crate) fn render_overview(
    view: &Arc<TrajectoryView>,
    matches: Option<&[usize]>,
    selected_id: Option<TrajectoryRecordId>,
    track: Rc<Cell<(f32, f32)>>,
    language: tact_catalog::CatalogLocale,
    palette: TrajectoryPalette,
    cx: &mut gpui::Context<crate::root::DesktopRoot>,
) -> AnyElement {
    let match_set: Option<HashSet<usize>> =
        matches.map(|matches| matches.iter().map(|index| index - 1).collect());
    let has_filter = match_set.is_some();
    let selected = selected_id.and_then(|id| view.position_of(id));
    let layout_view = Arc::clone(view);
    let click_view = Arc::clone(view);
    let plot_track = track.clone();
    let track_width = track;
    let plot = canvas(
        move |bounds, _, _| {
            plot_track.set((f32::from(bounds.origin.x), f32::from(bounds.size.width)));
            bounds
        },
        move |bounds, _, window, _| {
            let track_left = bounds.origin.x + px(ledger::LABELS_WIDTH);
            let track_width = f32::from(bounds.size.width) - ledger::LABELS_WIDTH;
            if track_width <= 0. || layout_view.is_empty() {
                return;
            }
            let layout = ledger::TimelineLayout::new(&layout_view, track_width);
            // Turn rules sit behind the blocks so a boundary reads as a
            // divider, not as another record.
            for boundary in &layout.turn_marks {
                let left = track_left + px(layout.offset_of(*boundary));
                window.paint_quad(paint_rect(
                    left,
                    bounds.origin.y,
                    px(1.),
                    bounds.size.height,
                    palette.rule,
                    px(0.),
                    None,
                ));
            }
            for span in &layout.boxes {
                let Some(source) = layout_view.spans().get(span.index) else {
                    continue;
                };
                let matched = match_set
                    .as_ref()
                    .is_some_and(|matches| matches.contains(&source.index));
                let color = if source.is_error {
                    palette.error
                } else {
                    palette.lanes[source.lane.row()]
                };
                let color = if has_filter && !matched {
                    palette.dim(color)
                } else {
                    color
                };
                window.paint_quad(paint_rect(
                    track_left + px(span.left),
                    bounds.origin.y + px(span.top),
                    px(span.width),
                    px(ledger::BLOCK_HEIGHT),
                    color,
                    px(1.),
                    None,
                ));
            }
            if let Some(span) = selected.and_then(|index| layout.boxes.get(index)) {
                window.paint_quad(paint_rect(
                    track_left + px(span.left),
                    bounds.origin.y,
                    px(span.width),
                    bounds.size.height,
                    palette.selection,
                    px(1.),
                    Some(palette.accent),
                ));
            }
        },
    )
    .absolute()
    .inset_0();
    let labels: Vec<&'static str> = [TextKey::InputLane, TextKey::ModelLane, TextKey::ToolsLane]
        .into_iter()
        .map(|key| i18n::text(language, key))
        .collect();
    let lanes = v_flex()
        .w(px(ledger::LABELS_WIDTH))
        .flex_none()
        .h_full()
        .border_r_1()
        .border_color(cx.theme().border)
        .children(labels.into_iter().enumerate().map(|(index, label)| {
            div()
                .h(px(ledger::LANE_HEIGHT))
                .when(index == 0, |row| row.mt(px(ledger::LANE_TOP)))
                .flex()
                .items_center()
                .justify_end()
                .pr(px(4.))
                .text_size(px(10.))
                .text_color(cx.theme().muted_foreground)
                .child(label)
        }));
    h_flex()
        .id("trajectory-overview")
        .debug_selector(|| "trajectory-overview".into())
        .role(Role::Group)
        .aria_label(i18n::text(language, TextKey::Overview))
        .w_full()
        .flex_none()
        .h(px(ledger::PLOT_HEIGHT))
        .items_start()
        .border_1()
        .border_color(cx.theme().border)
        .rounded(px(6.))
        .overflow_hidden()
        .bg(cx.theme().group_box)
        .child(lanes)
        .child(
            div()
                .id("trajectory-overview-plot")
                .debug_selector(|| "trajectory-overview-plot".into())
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .cursor_pointer()
                .child(plot)
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    let (origin, width) = track_width.get();
                    if width <= 0. {
                        return;
                    }
                    let local = f32::from(event.position().x) - origin - ledger::LABELS_WIDTH;
                    let layout = ledger::TimelineLayout::new(&click_view, width);
                    if let Some(index) = layout.hit(local)
                        && let Some(id) = click_view.record(index).map(|record| record.id)
                    {
                        this.select_trajectory_record(id, cx);
                    }
                })),
        )
        .into_any_element()
}

pub(crate) fn render_detail(
    record: TrajectoryRecord,
    active: TrajectoryDetailTab,
    language: tact_catalog::CatalogLocale,
    scroll: &gpui::ScrollHandle,
    cx: &mut gpui::Context<crate::root::DesktopRoot>,
) -> AnyElement {
    let row_id = record.row;

    // A labelled value row: `label        value` on one line, the way the
    // reference panel reads.
    let attribute = |label: &'static str,
                     value: Option<String>,
                     cx: &mut gpui::Context<crate::root::DesktopRoot>| {
        h_flex()
            .w_full()
            .items_start()
            .gap(px(10.))
            .child(
                div()
                    .w(px(88.))
                    .flex_none()
                    .text_size(gpui::rems(crate::theme::BODY_TEXT_SIZE_REM))
                    .text_color(cx.theme().muted_foreground)
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(gpui::rems(crate::theme::BODY_TEXT_SIZE_REM))
                    .font_family(crate::theme::MONO_FONT_FAMILY)
                    .child(value.unwrap_or_else(|| {
                        i18n::text(language, TextKey::DetailNoValue).to_string()
                    })),
            )
    };
    // A monospace body block: payloads, results, schema.
    let block = |id: &'static str,
                 body: Option<String>,
                 cx: &mut gpui::Context<crate::root::DesktopRoot>| {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .w_full()
            .rounded(px(6.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().group_box)
            .p(px(8.))
            // Matches the composer's text rather than shrinking the body:
            // this panel shows the same bytes the tool card does, and the
            // two must not disagree about how they read.
            .text_size(gpui::rems(crate::theme::BODY_TEXT_SIZE_REM))
            .font_family(crate::theme::MONO_FONT_FAMILY)
            .child(body.unwrap_or_else(|| i18n::text(language, TextKey::DetailNoValue).to_string()))
    };

    let timing = record.duration_ms.map(ledger::format_duration);
    let header = h_flex()
        .w_full()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .rounded(px(4.))
                .bg(cx.theme().accent)
                .px(px(6.))
                .py(px(1.))
                .text_size(px(9.5))
                .font_semibold()
                .font_family(crate::theme::MONO_FONT_FAMILY)
                .text_color(cx.theme().link)
                .child(record.kind.label()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(10.))
                .font_family(crate::theme::MONO_FONT_FAMILY)
                .text_color(cx.theme().muted_foreground)
                .child(format!(
                    "{} {} · {} {}",
                    i18n::text(language, TextKey::TurnPrefix),
                    record.turn,
                    i18n::text(language, TextKey::Steps),
                    record.step
                )),
        )
        .child(
            div()
                .id("trajectory-detail-close")
                .debug_selector(|| "trajectory-detail-close".into())
                .role(Role::Button)
                .focusable()
                .tab_stop(true)
                .aria_label(i18n::text(language, TextKey::DetailClose))
                .cursor_pointer()
                .rounded(px(4.))
                .px(px(6.))
                .py(px(2.))
                .text_size(px(12.))
                .text_color(cx.theme().muted_foreground)
                .hover(|style| style.bg(cx.theme().muted))
                .child("×")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.clear_trajectory_detail(cx);
                })),
        );

    let tabs = h_flex()
        .id("trajectory-detail-tabs")
        .debug_selector(|| "trajectory-detail-tabs".into())
        .role(Role::TabList)
        .w_full()
        .gap(px(2.))
        .border_b_1()
        .border_color(cx.theme().border)
        .children(TrajectoryDetailTab::ALL.into_iter().map(|tab| {
            let selected = tab == active;
            div()
                .id(SharedString::from(tab.selector()))
                .debug_selector(move || tab.selector().to_string())
                .role(Role::Tab)
                .focusable()
                .tab_stop(true)
                .aria_label(i18n::text(language, tab.label_key()))
                .cursor_pointer()
                .border_b_2()
                .when(selected, |tab| tab.border_color(cx.theme().link))
                .when(!selected, |tab| tab.border_color(gpui::transparent_black()))
                .px(px(7.))
                .pb(px(4.))
                .text_size(px(11.))
                .when(selected, |tab| tab.text_color(cx.theme().link))
                .when(!selected, |tab| tab.text_color(cx.theme().muted_foreground))
                .hover(|style| style.text_color(cx.theme().foreground))
                .child(i18n::text(language, tab.label_key()))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_trajectory_detail_tab(tab, cx);
                }))
        }));

    let body: AnyElement = match active {
        TrajectoryDetailTab::Summary => v_flex()
            .id("trajectory-tab-body-summary")
            .debug_selector(|| "trajectory-tab-body-summary".into())
            .w_full()
            .gap(px(7.))
            .child(attribute(
                i18n::text(language, TextKey::DetailHierarchy),
                Some(format!(
                    "{} {} · {} {}",
                    i18n::text(language, TextKey::TurnPrefix),
                    record.turn,
                    i18n::text(language, TextKey::RecordPrefix),
                    record.index
                )),
                cx,
            ))
            .child(attribute(
                i18n::text(language, TextKey::RecordStatus),
                Some(record.status_label().to_string()),
                cx,
            ))
            .child(attribute(
                i18n::text(language, TextKey::DetailStarted),
                record.at.as_ref().map(|at| at.to_string()),
                cx,
            ))
            .child(attribute(
                i18n::text(language, TextKey::DetailDuration),
                timing.clone(),
                cx,
            ))
            .into_any_element(),
        TrajectoryDetailTab::Payload => v_flex()
            .id("trajectory-tab-body-payload")
            .debug_selector(|| "trajectory-tab-body-payload".into())
            .w_full()
            .gap(px(7.))
            .child(block(
                "trajectory-field-Payload",
                record.input.as_ref().map(|body| body.to_string()),
                cx,
            ))
            .into_any_element(),
        TrajectoryDetailTab::Result => v_flex()
            .id("trajectory-tab-body-result")
            .debug_selector(|| "trajectory-tab-body-result".into())
            .w_full()
            .gap(px(7.))
            .child(block(
                "trajectory-field-Result",
                record.output.as_ref().map(|body| body.to_string()),
                cx,
            ))
            .into_any_element(),
        TrajectoryDetailTab::Schema => v_flex()
            .id("trajectory-tab-body-schema")
            .debug_selector(|| "trajectory-tab-body-schema".into())
            .w_full()
            .gap(px(7.))
            .child(attribute(
                i18n::text(language, TextKey::DetailSchema),
                record.tool_name.as_ref().map(|name| name.to_string()),
                cx,
            ))
            .when_some(
                record.tool_id.as_ref().map(|id| id.to_string()),
                |body, id| body.child(attribute("ID", Some(id), cx)),
            )
            .into_any_element(),
        TrajectoryDetailTab::Timing => v_flex()
            .id("trajectory-tab-body-timing")
            .debug_selector(|| "trajectory-tab-body-timing".into())
            .w_full()
            .gap(px(7.))
            .child(attribute(
                i18n::text(language, TextKey::DetailDuration),
                Some(match timing {
                    Some(timing) => {
                        format!("{} · {}", timing, i18n::text(language, TextKey::Measured))
                    }
                    None => i18n::text(language, TextKey::NoRecordedDuration).to_string(),
                }),
                cx,
            ))
            .into_any_element(),
    };

    v_flex()
        .id("trajectory-detail")
        .debug_selector(|| "trajectory-detail".into())
        .role(Role::Complementary)
        .aria_label(i18n::text(language, TextKey::RecordDetail))
        .w(px(320.))
        .flex_none()
        .h_full()
        .min_h_0()
        .gap(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().popover)
        .p(px(14.))
        .child(header)
        .child(tabs)
        .child(
            v_flex()
                .id("trajectory-detail-body")
                .debug_selector(|| "trajectory-detail-body".into())
                .flex_1()
                .min_h_0()
                // A tool result can run to hundreds of lines. Without a
                // scroll owner the body lets that content set its height,
                // and the text paints straight past the column over the
                // ledger. Tracking the scroll bounds it to the column.
                .overflow_y_scroll()
                .track_scroll(scroll)
                .gap(px(8.))
                .child(
                    div()
                        .w_full()
                        .text_size(px(12.))
                        .font_semibold()
                        .child(record.text.to_string()),
                )
                .child(body),
        )
        .child(
            div()
                .id("trajectory-detail-open")
                .debug_selector(|| "trajectory-detail-open".into())
                .role(Role::Button)
                .focusable()
                .tab_stop(true)
                .aria_label(i18n::text(language, TextKey::OpenReader))
                .cursor_pointer()
                .rounded(px(6.))
                .border_1()
                .border_color(cx.theme().border)
                .px(px(8.))
                .py(px(4.))
                .text_size(px(11.))
                .text_color(cx.theme().link)
                .hover(|style| style.bg(cx.theme().muted))
                .child(i18n::text(language, TextKey::OpenInChat))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_trajectory_detail_in_chat(row_id, cx);
                })),
        )
        .into_any_element()
}

/// Localized labels used by the Trajectory page header.
pub(crate) struct SummaryLabels {
    pub(crate) measured: &'static str,
    pub(crate) duration: &'static str,
    pub(crate) turns: &'static str,
    pub(crate) calls: &'static str,
    pub(crate) records: &'static str,
}

/// Render the run totals beside the page's already-bound search input.
pub(crate) fn render_summary(
    summary: TrajectorySummary,
    labels: SummaryLabels,
    search_input: AnyElement,
    cx: &mut gpui::Context<crate::root::DesktopRoot>,
) -> AnyElement {
    let line = SummaryLine::new(summary, labels.measured);
    let metric =
        |label: &'static str, value: String, cx: &mut gpui::Context<crate::root::DesktopRoot>| {
            h_flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(cx.theme().muted_foreground)
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .font_family(crate::theme::MONO_FONT_FAMILY)
                        .text_color(cx.theme().foreground)
                        .child(value),
                )
        };
    h_flex()
        .id("trajectory-summary")
        .debug_selector(|| "trajectory-summary".into())
        .w_full()
        .flex_none()
        .gap(px(18.))
        .items_center()
        .child(metric(labels.duration, line.measured, cx))
        .child(metric(labels.turns, line.turns, cx))
        .child(metric(labels.calls, line.calls, cx))
        .child(metric(labels.records, line.records, cx))
        .child(div().flex_1())
        .child(search_input)
        .into_any_element()
}

/// Render the footer figures, omitting values the transcript cannot support.
pub(crate) fn render_stats(
    summary: TrajectorySummary,
    labels: StatsLabels,
    context_label: &'static str,
    cx: &mut gpui::Context<crate::root::DesktopRoot>,
) -> AnyElement {
    let line = StatsLine::new(summary, labels);
    let muted = cx.theme().muted_foreground;
    let mut figures: Vec<String> = Vec::new();
    if let Some(turns) = line.turns {
        figures.push(turns);
    }
    if let Some(rate) = line.rate {
        figures.push(rate);
    }
    if let Some(tokens) = line.tokens {
        figures.push(tokens);
    }
    if let Some(cache) = line.cache {
        figures.push(cache);
    }
    if let Some(context) = line.context {
        figures.push(format!("{context_label} {context}"));
    }
    let mut children: Vec<AnyElement> = Vec::new();
    for (position, figure) in figures.into_iter().enumerate() {
        if position > 0 {
            children.push(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(muted)
                    .child("·")
                    .into_any_element(),
            );
        }
        children.push(
            div()
                .flex_none()
                .text_size(px(11.))
                .font_family(crate::theme::MONO_FONT_FAMILY)
                .text_color(muted)
                .child(figure)
                .into_any_element(),
        );
    }
    h_flex()
        .id("trajectory-stats")
        .debug_selector(|| "trajectory-stats".into())
        .w_full()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .pt(px(2.))
        .children(children)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tact_desktop_core::transcript::AssistantRow;
    use tact_desktop_core::{RowBody, RowId, RowStatus, TranscriptRow, TranscriptView};

    fn row(id: u64, text: &str) -> TranscriptRow {
        TranscriptRow {
            id: RowId::new(id),
            ordinal: id,
            loop_id: None,
            time: None,
            message_ordinal: None,
            body: RowBody::Assistant(AssistantRow {
                markdown: Arc::from(text),
                status: RowStatus::Success,
                suggestions: Arc::from(Vec::new()),
                phase: None,
            }),
        }
    }

    fn transcript() -> TranscriptView {
        TranscriptView::from_rows(
            ["cargo build", "cargo test"]
                .into_iter()
                .enumerate()
                .map(|(index, text)| Arc::new(row(index as u64 + 1, text)))
                .collect(),
        )
    }

    fn view() -> TrajectoryView {
        TrajectoryView::from_transcript(&transcript())
    }

    #[test]
    fn a_blank_query_shows_everything() {
        let pane = TrajectoryPane::default();
        let view = view();
        assert!(pane.visible_indexes(&view).is_none());
        assert_eq!(pane.list_rows(&view).len(), 2);
        assert_eq!(pane.subtitle(2, 2, "no match"), None);
    }

    #[test]
    fn a_query_filters_and_reports_shown_over_total() {
        let mut pane = TrajectoryPane::default();
        let view = view();
        assert!(pane.set_query("test".into()));
        assert_eq!(pane.visible_indexes(&view), Some(vec![2]));
        assert_eq!(pane.list_rows(&view).len(), 1);
        assert_eq!(pane.subtitle(1, 2, "no match").as_deref(), Some("1 / 2"));
    }

    #[test]
    fn an_unmatched_query_gets_the_empty_sentence() {
        let mut pane = TrajectoryPane::default();
        pane.set_query("zzzz".into());
        assert_eq!(pane.subtitle(0, 2, "no match").as_deref(), Some("no match"));
    }

    /// A selection the query hides is dropped, but one the query keeps is
    /// preserved — the two are the same question asked of different states.
    #[test]
    fn a_hidden_selection_is_no_longer_shown() {
        let mut pane = TrajectoryPane::default();
        let view = view();
        assert!(pane.select(view.records()[0].id, &view));
        assert_eq!(pane.selected_index(), Some(0));
        assert!(pane.shows_selected(&view), "no query shows everything");

        pane.set_query("test".into());
        assert!(!pane.shows_selected(&view), "row 1 is filtered out");

        pane.set_query("build".into());
        assert!(pane.shows_selected(&view));
    }

    #[test]
    fn selecting_an_id_outside_the_ledger_changes_nothing() {
        let mut pane = TrajectoryPane::default();
        let view = view();
        assert!(!pane.select(TrajectoryRecordId { row: 999, slot: 0 }, &view));
        assert!(pane.selected().is_none());
    }

    /// The cache is keyed on the revision alone; a pane asked twice for the
    /// same revision must hand back the same projection.
    #[test]
    fn the_projection_is_cached_per_revision() {
        let pane = TrajectoryPane::default();
        let transcript = transcript();
        let first = pane.view(7, &transcript);
        let second = pane.view(7, &transcript);
        assert!(Arc::ptr_eq(&first, &second));
        let rebuilt = pane.view(8, &transcript);
        assert!(!Arc::ptr_eq(&first, &rebuilt));
    }
}
