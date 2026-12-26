//! Mouse handling extracted from the main event loop for testability.

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use tact_protocol::UserCommand;

use super::{scroll_active_sticky, sticky_scrollable};
use crate::widgets::state::{
    App, ChromeAction, FocusedPanel, LogSelection, LogTarget, PopupTextHit, PopupTextSelection,
    SubagentChromeAction, SurfaceId, TextPosition, VoicePhase, VoiceStartResult,
};

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MousePanelHit {
    pub in_log: bool,
    pub in_task_panel: bool,
}

fn panel_hit(app: &App, column: u16, row: u16) -> MousePanelHit {
    MousePanelHit {
        in_log: app.mouse.hits(SurfaceId::Log, column, row),
        in_task_panel: app.mouse.hits(SurfaceId::TaskPanel, column, row),
    }
}

fn point_in_rect(column: u16, row: u16, area: ratatui::layout::Rect) -> bool {
    column >= area.x && column < area.x + area.width && row >= area.y && row < area.y + area.height
}

/// The list popup under `(column, row)`, if any.
///
/// One table (`SurfaceId::LIST_POPUPS`) instead of one `if` per popup: a new
/// list popup costs a variant plus a hit-area write in its renderer, and can no
/// longer be forgotten (the palette and the file picker were, for as long as
/// they existed).
///
/// No `input_mode` check: a popup's renderer clears its area when it is not
/// active, and a cleared surface has a zero-size rect no point can fall inside.
/// The slash popup used to need a special case here precisely because activity
/// was inferred from the mode rather than from the surface.
fn list_popup_at(app: &App, column: u16, row: u16) -> Option<SurfaceId> {
    SurfaceId::LIST_POPUPS
        .iter()
        .copied()
        .find(|id| app.mouse.hits(*id, column, row))
}

/// Move the focused row of the list popup under the pointer by one step.
///
/// The `match` is exhaustive over the surfaces that own a cursor; a surface
/// without one falls through to `None` (nothing to scroll) rather than being
/// silently ignored by a `_` arm that would also swallow a new popup.
fn scroll_list_popup(app: &mut App, popup: SurfaceId, delta: i32) -> bool {
    match popup {
        SurfaceId::SelectPopup => {
            if delta < 0 {
                app.select.move_up();
            } else {
                app.select.move_down();
            }
            true
        }
        SurfaceId::SlashPopup => {
            app.step_slash_selection(delta);
            true
        }
        SurfaceId::PalettePopup => {
            app.step_palette_selection(delta);
            true
        }
        SurfaceId::FilePickerPopup => {
            if delta < 0 {
                app.file_picker.move_up();
            } else {
                app.file_picker.move_down();
            }
            true
        }
        SurfaceId::Log
        | SurfaceId::TaskPanel
        | SurfaceId::CodePopup
        | SurfaceId::MermaidPopup
        | SurfaceId::ThinkingPopup
        | SurfaceId::SubagentPopup
        | SurfaceId::TrajectoryPage
        | SurfaceId::DiffPopup
        | SurfaceId::TaskDagPopup
        | SurfaceId::SystemPromptPopup => false,
    }
}

/// Dispatch a mouse event (scroll, click, drag, resize).
pub(crate) fn handle_mouse_event(app: &mut App, mouse: MouseEvent) {
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            if let Some(popup) = list_popup_at(app, mouse.column, mouse.row) {
                scroll_list_popup(app, popup, -1);
                return;
            }
            let hit = panel_hit(app, mouse.column, mouse.row);
            handle_mouse_scroll_up(app, hit);
        }
        MouseEventKind::ScrollDown => {
            if let Some(popup) = list_popup_at(app, mouse.column, mouse.row) {
                scroll_list_popup(app, popup, 1);
                return;
            }
            let hit = panel_hit(app, mouse.column, mouse.row);
            handle_mouse_scroll_down(app, hit);
        }
        MouseEventKind::Down(MouseButton::Left)
            if app.tools_mut().popup.is_some()
                || app.thinking_mut().popup.is_some()
                || app.has_subagent_popup()
                || app.system_prompt_popup.is_some() =>
        {
            handle_text_popup_mouse_down(app, mouse);
        }
        MouseEventKind::Down(MouseButton::Left) => {
            let hit = panel_hit(app, mouse.column, mouse.row);
            handle_mouse_down(app, mouse, hit);
        }
        MouseEventKind::Drag(MouseButton::Left)
            if app.tools_mut().popup.is_some()
                || app.thinking_mut().popup.is_some()
                || app.has_subagent_popup()
                || app.system_prompt_popup.is_some() =>
        {
            handle_text_popup_mouse_drag(app, mouse);
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            let hit = panel_hit(app, mouse.column, mouse.row);
            handle_mouse_drag(app, mouse, hit);
        }
        MouseEventKind::Up(MouseButton::Left) => {
            app.mouse.popup_text_drag_origin = None;
            app.mouse.dragging_log = false;
        }
        _ => {}
    }
}

/// Handle mouse wheel up.
pub(crate) fn handle_mouse_scroll_up(app: &mut App, hit: MousePanelHit) {
    if app.has_overlay_popup() {
        app.overlay_popup_scroll_up();
    } else if app.on_subagent_view() {
        // A wheel-up is the same decision as `k`: stop following the tail.
        app.subagent_scroll_by(-(crate::widgets::state::app::scroll::SUBAGENT_WHEEL_STEP as isize));
    } else if app.on_trajectory_page() {
        // The page owns the main area, so the wheel means "previous record"
        // here whatever the pointer is over. Gating on the hit rect instead
        // would make the wheel do nothing whenever the pointer drifted onto
        // the page's border or a width the ledger does not paint.
        app.trajectory_scroll_by(
            -(crate::widgets::state::app::scroll::TRAJECTORY_WHEEL_STEP as isize),
        );
    } else if hit.in_task_panel && sticky_scrollable(app) {
        app.mouse.in_task_panel = true;
        scroll_active_sticky(app, -1);
    } else {
        // Outside a popup or the task panel the wheel belongs to the log,
        // including when the pointer rests over the input box or chrome.
        app.mouse.in_task_panel = false;
        app.scroll_log_up(crate::widgets::state::app::scroll::LOG_LINE_STEP);
    }
}

/// Handle mouse wheel down.
pub(crate) fn handle_mouse_scroll_down(app: &mut App, hit: MousePanelHit) {
    if app.has_overlay_popup() {
        app.overlay_popup_scroll_down();
    } else if app.on_subagent_view() {
        // Wheel-down re-arms following once it reaches the end (the helper).
        app.subagent_scroll_by(crate::widgets::state::app::scroll::SUBAGENT_WHEEL_STEP as isize);
    } else if app.on_trajectory_page() {
        app.trajectory_scroll_by(
            crate::widgets::state::app::scroll::TRAJECTORY_WHEEL_STEP as isize,
        );
    } else if hit.in_task_panel && sticky_scrollable(app) {
        app.mouse.in_task_panel = true;
        scroll_active_sticky(app, 1);
    } else {
        app.mouse.in_task_panel = false;
        app.scroll_log_down(crate::widgets::state::app::scroll::LOG_LINE_STEP);
    }
}

fn handle_mouse_down(app: &mut App, mouse: MouseEvent, hit: MousePanelHit) {
    match app.mouse.chrome.action_at(mouse.column, mouse.row) {
        Some(ChromeAction::VoiceButton) => {
            handle_voice_button_click(app);
            return;
        }
        // The hint and `esc` are the same action; the click is what makes it
        // discoverable without reading the keymap.
        Some(ChromeAction::LogScrollBack) => {
            app.scroll_log_to_bottom();
            return;
        }
        Some(ChromeAction::PendingCancel) => {
            // Clicking `[Cancel]` drops the queued messages only — the running
            // task keeps going (unlike `/cancel`, which stops it too).
            app.clear_pending_messages();
            return;
        }
        None => {}
    }
    if let Some(action) = app.mouse.open_action_at(mouse.column, mouse.row).cloned() {
        let is_fold = matches!(
            action.target,
            agent_tui_kit::render::log::OpenTarget::ToolRun { .. }
                | agent_tui_kit::render::log::OpenTarget::ActivityRegion { .. }
        );
        if is_fold {
            let now = std::time::Instant::now();
            let pos = (mouse.column, mouse.row);
            if app
                .mouse
                .last_fold_toggle
                .is_some_and(|(t, p)| p == pos && now.duration_since(t).as_millis() < 500)
            {
                // A double-click on the fold glyph must not expand and then
                // immediately collapse the same fold.
                return;
            }
            app.mouse.last_fold_toggle = Some((now, pos));
        }
        app.open_action(action.target);
        return;
    }
    if let Some(button) = app.mouse.cancel_button_at(mouse.column, mouse.row) {
        let child_id = button.child_id.clone();
        let _ = app
            .user_cmd_tx
            .send(UserCommand::CancelSubagent { child_id });
        return;
    }
    if app.close_overlay_on_outside_click(mouse.column, mouse.row) {
        return;
    }
    // Any click outside the Log panel (task strip, input bar, chrome) ends a
    // Log text selection — it is no longer what the user is looking at.
    if !hit.in_log {
        app.mouse.log_selection = None;
        app.mouse.card_selection = None;
        app.mouse.dragging_log = false;
    }
    if hit.in_task_panel && crate::render::task_panel::sticky_host_visible(app) {
        let active = crate::render::task_panel::active_sticky_tab(app);
        let clicked = app.mouse.chrome.sticky_tab_at(mouse.column, mouse.row);
        match clicked {
            // A visible tab that is not the active domain: switch to it and
            // expand it (the host now shows that domain's body).
            Some(tab) if tab != active => {
                app.mouse.active_sticky_tab = tab;
                app.mouse.in_task_panel = true;
                crate::render::task_panel::set_sticky_expanded(app, tab, true);
                app.dirty = true;
            }
            // Clicking the active tab (or anywhere else in the strip) toggles
            // the active domain's expansion.
            _ => {
                crate::render::task_panel::toggle_sticky_expanded(app, active);
                app.mouse.in_task_panel =
                    !crate::render::task_panel::sticky_tab_expanded(app, active);
                app.dirty = true;
            }
        }
        return;
    }
    if hit.in_log {
        app.mouse.in_task_panel = false;
        handle_log_click(app, mouse);
    }
}

fn handle_voice_button_click(app: &mut App) {
    match app.voice.phase {
        VoicePhase::Idle => match app.voice.try_start() {
            VoiceStartResult::MissingApiKey => {
                app.flash_msg = Some((
                    app.msgs().voice_missing_config.to_string(),
                    std::time::Instant::now(),
                ));
                app.dirty = true;
            }
            VoiceStartResult::Started => app.dirty = true,
            VoiceStartResult::Ignored => {}
        },
        VoicePhase::Recording { .. } => {
            app.voice.stop();
            app.dirty = true;
        }
        VoicePhase::Transcribing | VoicePhase::Disabled => {}
    }
}

fn handle_text_popup_mouse_down(app: &mut App, mouse: MouseEvent) {
    // The subagent view's breadcrumb row is its back affordance: the `‹` is the
    // promise and the click is what makes it discoverable. The view's body is
    // below it and means something else (a drag selects text), which is why the
    // two rects are separate.
    //
    // The pill and `G` are the same action; the click is what makes it
    // discoverable without reading the keymap. The table tests the pill before
    // the breadcrumb (they never overlap) so a mis-sized rect cannot swallow
    // the back click.
    if app.has_subagent_popup() {
        match app.mouse.chrome.subagent_action_at(mouse.column, mouse.row) {
            Some(SubagentChromeAction::ScrollBack) => {
                app.subagent_scroll_to_bottom();
                return;
            }
            Some(SubagentChromeAction::Back) => {
                app.close_subagent_popup();
                return;
            }
            // A capped block's overflow row (`⋯ 12 more lines · ▾ expand`)
            // toggles that block — the row states the count, so it is the
            // affordance, not chrome.
            Some(SubagentChromeAction::ToggleBlock(key)) => {
                app.toggle_subagent_step_expanded(&key);
                return;
            }
            None => {}
        }
    }
    app.mouse.popup_text_drag_origin = None;
    let popup_area = if app.thinking_mut().popup.is_some() {
        app.mouse.area(SurfaceId::ThinkingPopup)
    } else if app.has_subagent_popup() {
        app.mouse.area(SurfaceId::SubagentPopup)
    } else if app.system_prompt_popup.is_some() {
        app.mouse.area(SurfaceId::SystemPromptPopup)
    } else {
        app.mouse.area(SurfaceId::DiffPopup)
    };
    let inside_popup = point_in_rect(mouse.column, mouse.row, popup_area);
    app.close_overlay_on_outside_click(mouse.column, mouse.row);
    if !inside_popup || !point_in_rect(mouse.column, mouse.row, app.mouse.popup_text_body_area) {
        return;
    }

    let Some(origin) = popup_text_hit(app, mouse.column, mouse.row, false) else {
        return;
    };
    if let Some(popup) = app.thinking_mut().popup.as_mut() {
        popup.selection = Some(PopupTextSelection::new(origin.start, origin.start));
        app.mouse.popup_text_drag_origin = Some(origin);
    } else if let Some(popup) = app.tools_mut().popup.as_mut() {
        popup.selection = Some(PopupTextSelection::new(origin.start, origin.start));
        app.mouse.popup_text_drag_origin = Some(origin);
    } else if let Some(popup) = app.subagent_popup_mut() {
        popup.selection = Some(PopupTextSelection::new(origin.start, origin.start));
        app.mouse.popup_text_drag_origin = Some(origin);
    } else if let Some(popup) = app.system_prompt_popup.as_mut() {
        popup.selection = Some(PopupTextSelection::new(origin.start, origin.start));
        app.mouse.popup_text_drag_origin = Some(origin);
    }
}

fn popup_text_hit(app: &App, column: u16, row: u16, clamp_vertical: bool) -> Option<PopupTextHit> {
    let first = app.mouse.popup_text_hit_rows.first()?;
    let last = app.mouse.popup_text_hit_rows.last()?;
    let body = app.mouse.popup_text_body_area;

    if row < body.y {
        return clamp_vertical.then(|| PopupTextHit::empty(first.line_start));
    }
    if row >= body.y.saturating_add(body.height) {
        return clamp_vertical.then(|| PopupTextHit::empty(last.line_end));
    }
    app.mouse
        .popup_text_hit_rows
        .iter()
        .find(|hit_row| hit_row.screen_y == row)
        .map(|hit_row| hit_row.hit(column))
}

/// Where a pointer landed inside the log panel.
///
/// The click path and the drag path used to each subtract `area.y + 1` and
/// `area.x + 1` themselves. That is one assumption written twice: the moment
/// the panel draws anything above the first log row (a pinned prompt), the two
/// copies have to be corrected together or a click resolves one row off from
/// what it looks like. Deriving both here keeps a single answer.
struct LogHit {
    /// The visual row the pointer is on, or `None` when it is below the drawn
    /// viewport (the stats row and the bottom border own no log line).
    visual_row: Option<usize>,
    /// The visual row as computed, before the viewport check. Callers that
    /// extend a selection past the edge still want it.
    raw_visual_row: usize,
    /// Column relative to the content area's left edge.
    col: usize,
}

/// Resolve a pointer position against the log panel.
///
/// `area.y + 1` is the panel's top border. `log_scroll.pinned_top_inset` is any
/// row the host reserved above the first log row — the render pass publishes it
/// and shrinks `height` by the same amount, so adding it back here is what keeps
/// a click on the row the reader is actually pointing at. A pointer landing on
/// that reserved row yields no row at all: it is a header, not history.
fn log_hit(app: &App, mouse: MouseEvent) -> LogHit {
    let area = app.mouse.area(SurfaceId::Log);
    let visual_base = app.log_viewport_top();
    let inset = app.log_scroll.pinned_top_inset;
    let row_offset = mouse.row.saturating_sub(area.y + 1);
    let on_reserved_row = row_offset < inset;
    let raw_visual_row = visual_base + row_offset.saturating_sub(inset) as usize;
    let visual_row = (!on_reserved_row && !below_log_viewport(app, visual_base, raw_visual_row))
        .then_some(raw_visual_row);
    LogHit {
        visual_row,
        raw_visual_row,
        col: mouse.column.saturating_sub(area.x + 1) as usize,
    }
}

/// True when `visual_row` falls below the drawn log viewport.
///
/// The Log panel's content area can be taller than the viewport: the live task
/// stats row is drawn on its last content row, and the bottom border takes one
/// more. Those rows own no log line, so a click or drag there must not resolve
/// to whatever row happens to sit just below the viewport.
fn below_log_viewport(app: &App, visual_base: usize, visual_row: usize) -> bool {
    visual_row >= visual_base + app.log_scroll.height as usize
}

fn selection_phys_at_logical(app: &App, line_idx: usize) -> Option<usize> {
    if let Some((phys_idx, _, _)) = app.find_thinking_at_logical(line_idx) {
        return Some(phys_idx);
    }
    if let Some((_, phys_idx, _, _)) = app.find_tool_at_logical(line_idx) {
        return Some(phys_idx);
    }
    app.visible_message_index(line_idx)
}

fn extend_card_selection(app: &mut App, line_idx: usize) {
    let Some(anchor_phys_idx) = app
        .mouse
        .card_selection
        .as_ref()
        .map(|selection| selection.phys_idx)
    else {
        return;
    };
    let Some(anchor_logical) = (0..app.total_log_lines())
        .find(|logical| selection_phys_at_logical(app, *logical) == Some(anchor_phys_idx))
    else {
        return;
    };
    let Some(end_phys_idx) = selection_phys_at_logical(app, line_idx) else {
        return;
    };
    let (first_line, last_line) = if anchor_logical <= line_idx {
        (anchor_logical, line_idx)
    } else {
        (line_idx, anchor_logical)
    };

    let mut selected_phys_indices = Vec::new();
    for logical in first_line..=last_line {
        if let Some(phys_idx) = selection_phys_at_logical(app, logical)
            && selected_phys_indices.last() != Some(&phys_idx)
        {
            // A virtual card spans several placeholder rows. Its semantic text
            // is represented by its anchor and copied once; ordinary rows keep
            // their own physical index and remain in transcript order.
            selected_phys_indices.push(phys_idx);
        }
    }
    if !selected_phys_indices.contains(&anchor_phys_idx) {
        selected_phys_indices.push(anchor_phys_idx);
        selected_phys_indices.sort_unstable();
    }

    if let Some(selection) = app.mouse.card_selection.as_mut() {
        selection.end_phys_idx = end_phys_idx;
        // A drag that stays inside the anchor card selects that card; one that
        // crosses cards is joined from the per-row texts, where `start`/`end`
        // are not read.
        selection.start = 0;
        selection.end = selection.text.len();
        selection.selected_phys_indices = selected_phys_indices;
    }
}

/// Arm a drag on a card without selecting it.
///
/// The press that may become a drag must not *be* a selection: a click that
/// never moves leaves nothing behind, and the first real drag materialises the
/// range (`extend_card_selection`). Selecting a whole card is a double click
/// ([`start_card_selection`]), the same "click 1 arms, click 2 acts" rule the
/// `[Open]` buttons and the hook blocks follow.
fn arm_card_selection(app: &mut App, phys_idx: usize) {
    let Some(text) = app.card_selection_text(phys_idx) else {
        app.mouse.clear_log_selection();
        app.mouse.dragging_log = false;
        return;
    };
    app.mouse.log_selection = None;
    app.mouse.card_selection = Some(crate::widgets::state::CardSelection::anchor(phys_idx, text));
    app.mouse.dragging_log = true;
}

fn start_card_selection(app: &mut App, phys_idx: usize) {
    let Some(text) = app.card_selection_text(phys_idx) else {
        app.mouse.clear_log_selection();
        app.mouse.dragging_log = false;
        return;
    };
    app.mouse.log_selection = None;
    app.mouse.card_selection = Some(crate::widgets::state::CardSelection::full(phys_idx, text));
    app.mouse.dragging_log = true;
}

fn handle_log_click(app: &mut App, mouse: MouseEvent) {
    app.focused_panel = FocusedPanel::Log;
    let hit = log_hit(app, mouse);
    let Some(visual_row) = hit.visual_row else {
        app.mouse.clear_log_selection();
        app.mouse.dragging_log = false;
        return;
    };
    let line_idx = app.logical_from_visual(visual_row);
    let col = hit.col;

    let now = std::time::Instant::now();
    let pos = (mouse.column, mouse.row);
    let is_same_click = app.mouse.last_click_pos == Some(pos)
        && app
            .mouse
            .last_click_time
            .is_some_and(|t| now.duration_since(t).as_millis() < 500);
    if is_same_click {
        app.mouse.click_count = (app.mouse.click_count + 1).min(3);
    } else {
        app.mouse.click_count = 1;
    }
    app.mouse.last_click_time = Some(now);
    app.mouse.last_click_pos = Some(pos);

    let Some(phys_idx) = app.visible_message_index(line_idx) else {
        // Clicked in empty space below the last message: nothing here can
        // extend a selection, so clear it instead of keeping a stale one.
        app.mouse.clear_log_selection();
        app.mouse.dragging_log = false;
        return;
    };

    // A row carrying its own popup source is a control, not text: a
    // the Open affordance opens the full body it stands for (a hook block's header and
    // its "more lines" tail both do this), and a single click must not leave an
    // invisible selection behind on a row the reader cannot select.
    if let Some(source) = app
        .log
        .items
        .get(phys_idx)
        .and_then(|item| item.popup_source.clone())
    {
        let title = app.log.items[phys_idx].raw.clone();
        if app.mouse.click_count == 2 {
            app.open_markdown_popup(title, source);
        } else {
            app.mouse.log_selection = None;
            app.mouse.dragging_log = false;
        }
        return;
    }

    if app.is_markdown_row(phys_idx) {
        // One click arms the drag, a double click selects the card: a press that
        // never moves must not leave a whole paragraph highlighted behind it.
        if app.mouse.click_count >= 2 {
            start_card_selection(app, phys_idx);
        } else {
            arm_card_selection(app, phys_idx);
        }
        return;
    }

    // Task-stats copy button (`⎘`): copy this turn's log text. Only clicks that
    // land inside the button glyphs count — the rest of the row selects text.
    if let Some(item) = app.log.items.get(phys_idx)
        && crate::widgets::state::is_task_stats_line(&item.raw)
        && let Some((btn_start, btn_end)) =
            crate::widgets::state::find_task_stats_copy_button(&item.raw)
        && let Some((_, byte)) = app.byte_offset_from_log_position(line_idx, visual_row, col)
        && byte >= btn_start
        && byte < btn_end
    {
        app.copy_turn_ending_at_stats(phys_idx);
        app.mouse.log_selection = None;
        app.mouse.dragging_log = false;
        return;
    }

    // A task-stats row is a HUD, not transcript text: it is centered by a pad
    // baked into its line, which the selection overlay (it re-wraps `raw`) does
    // not know about. Refuse the selection here, symmetric with rendering — the
    // `⎘` button above is the only thing on the row that answers a click.
    if crate::widgets::state::is_task_stats_line(&app.log.items[phys_idx].raw) {
        app.mouse.log_selection = None;
        app.mouse.dragging_log = false;
        return;
    }

    match app.mouse.row_target_at(line_idx).cloned() {
        Some(LogTarget::Thinking { block_id, phys_idx }) => {
            // The card's semantic content is selectable even though the
            // shared-log rows are placeholders. The footer Open button remains
            // a control.
            let open_block_id =
                app.mouse
                    .open_action_at(mouse.column, mouse.row)
                    .and_then(|action| {
                        let agent_tui_kit::render::log::OpenTarget::Thinking { block_id: open_id } =
                            &action.target
                        else {
                            return None;
                        };
                        (open_id == &block_id).then(|| open_id.clone())
                    });
            let on_button = open_block_id.is_some();
            if on_button {
                if app.mouse.click_count == 1 {
                    app.mouse.last_click_card = Some(phys_idx);
                    app.mouse.log_selection = None;
                    app.mouse.dragging_log = false;
                } else if app.mouse.click_count == 2
                    && app.mouse.last_click_card == Some(phys_idx)
                    && let Some(block_id) = open_block_id
                {
                    app.open_thinking_popup_by_id(&block_id);
                }
            } else {
                app.mouse.last_click_card = None;
                if app.mouse.click_count >= 2 {
                    start_card_selection(app, phys_idx);
                } else {
                    arm_card_selection(app, phys_idx);
                }
            }
            return;
        }
        Some(LogTarget::Tool {
            index,
            phys_idx,
            logical_start,
        }) => {
            app.mouse.last_click_card = None;
            let relative_row = line_idx.saturating_sub(logical_start);
            handle_tool_block_click(app, index, phys_idx, relative_row, col);
            if app.mouse.click_count >= 3 {
                handle_log_triple_click(app, line_idx, false);
            }
            return;
        }
        Some(LogTarget::Code { index, block_id }) => {
            app.mouse.last_click_card = None;
            app.mouse.last_click_tool = None;
            if app.mouse.click_count == 1 {
                app.mouse.last_click_code = Some(index);
                app.mouse.log_selection = None;
                app.mouse.dragging_log = false;
            } else if app.mouse.click_count == 2 && app.mouse.last_click_code == Some(index) {
                app.open_code_popup_by_id(&block_id);
            } else if app.mouse.click_count >= 3 {
                handle_log_triple_click(app, line_idx, false);
            }
            return;
        }
        Some(LogTarget::Mermaid { index, block_id }) => {
            app.mouse.last_click_card = None;
            app.mouse.last_click_tool = None;
            app.mouse.last_click_code = None;
            if app.mouse.click_count == 1 {
                app.mouse.last_click_mermaid = Some(index);
                app.mouse.log_selection = None;
                app.mouse.dragging_log = false;
            } else if app.mouse.click_count == 2 && app.mouse.last_click_mermaid == Some(index) {
                app.open_mermaid_popup_by_id(&block_id);
            } else if app.mouse.click_count >= 3 {
                handle_log_triple_click(app, line_idx, false);
            }
            return;
        }
        None => {
            app.mouse.last_click_card = None;
            app.mouse.last_click_tool = None;
            app.mouse.last_click_code = None;
            app.mouse.last_click_mermaid = None;
        }
    }
    if app.mouse.click_count == 2 {
        if let Some((phys, byte)) = app.byte_offset_from_log_position(line_idx, visual_row, col)
            && let Some((ws, we)) = app.find_word_bounds(line_idx, byte)
        {
            app.mouse.log_selection = Some(LogSelection::span(phys, ws, we));
        }
        app.mouse.dragging_log = true;
    } else if app.mouse.click_count >= 3 {
        handle_log_triple_click(app, line_idx, true);
    } else if let Some((phys, byte)) = app.byte_offset_from_log_position(line_idx, visual_row, col)
    {
        app.mouse.card_selection = None;
        app.mouse.log_selection = Some(LogSelection::span(phys, byte, byte));
        app.mouse.dragging_log = true;
    }
}

fn handle_mouse_drag(app: &mut App, mouse: MouseEvent, hit: MousePanelHit) {
    if app.mouse.dragging_log && hit.in_log {
        let log = log_hit(app, mouse);
        if log.visual_row.is_none() {
            return;
        }
        let visual_row = log.raw_visual_row;
        let line_idx = app.logical_from_visual(visual_row);
        if app.mouse.card_selection.is_some() {
            extend_card_selection(app, line_idx);
            return;
        }
        let col = log.col;
        if line_idx < app.total_log_lines()
            && let Some((phys, byte)) = app.byte_offset_from_log_position(line_idx, visual_row, col)
        {
            if app.is_markdown_row(phys) {
                start_card_selection(app, phys);
                return;
            }
            if crate::widgets::state::is_task_stats_line(&app.log.items[phys].raw) {
                return;
            }
            if let Some(ref mut sel) = app.mouse.log_selection {
                sel.end = TextPosition::new(phys, byte);
            }
        }
    }
}

fn handle_text_popup_mouse_drag(app: &mut App, mouse: MouseEvent) {
    let Some(origin) = app.mouse.popup_text_drag_origin else {
        return;
    };
    let Some(current) = popup_text_hit(app, mouse.column, mouse.row, true) else {
        return;
    };
    let selection = if current.end > origin.start {
        PopupTextSelection::new(origin.start, current.end)
    } else {
        PopupTextSelection::new(origin.end, current.start)
    };
    if let Some(popup) = app.thinking_mut().popup.as_mut() {
        popup.selection = Some(selection);
    } else if let Some(popup) = app.tools_mut().popup.as_mut() {
        popup.selection = Some(selection);
    } else if let Some(popup) = app.subagent_popup_mut() {
        popup.selection = Some(selection);
    } else if let Some(popup) = app.system_prompt_popup.as_mut() {
        popup.selection = Some(selection);
    }
}

/// Triple-click on a log line selects the line (or whole code block when enabled).
pub(crate) fn handle_log_triple_click(app: &mut App, line_idx: usize, expand_code_blocks: bool) {
    if expand_code_blocks
        && let Some((cb_start, cb_end)) = app.find_code_block_containing_logical(line_idx)
    {
        if let Some(start_phys) = app.visible_message_index(cb_start) {
            let end_phys = app.visible_message_index(cb_end).unwrap_or(start_phys);
            let end_len = app.log.items[end_phys].raw.len();
            app.mouse.log_selection = Some(LogSelection::new(
                TextPosition::new(start_phys, 0),
                TextPosition::new(end_phys, end_len),
            ));
        }
        app.mouse.dragging_log = true;
        return;
    }
    if let Some(phys) = app.visible_message_index(line_idx) {
        if app.is_markdown_row(phys) {
            start_card_selection(app, phys);
            return;
        }
        let len = app.log.items[phys].raw.len();
        app.mouse.log_selection = Some(LogSelection::full_message(phys, len));
    }
    app.mouse.dragging_log = true;
}

/// Click handling for a tool block's text.
///
/// One click only arms a drag — a press that never moves leaves no selection
/// behind, the same rule Markdown and Thinking cards follow. A double click on
/// a **subagent** card selects its text (its log rows are placeholders for the
/// live card, so the semantic text lives on the card); the card footer
/// (`Click for buffered output` / `[Open]`) stays the popup control, which the
/// renderer registers as an open action. Other tool blocks keep their legacy
/// double click: it opens the detail popup when the click is on the popup's
/// own region (the detail card or a collapsed command's hint).
pub(crate) fn handle_tool_block_click(
    app: &mut App,
    tool_idx: usize,
    phys_idx: usize,
    relative_row: usize,
    col: usize,
) {
    if app.mouse.click_count == 2 && app.mouse.last_click_tool == Some(tool_idx) {
        let is_subagent = app
            .tools_mut()
            .active
            .iter()
            .find(|a| a.phys_idx == phys_idx)
            .map(|a| a.output.tool_name.as_str() == "spawn_subagent")
            .or_else(|| {
                app.tools_mut()
                    .blocks
                    .iter()
                    .find(|b| b.phys_idx == phys_idx)
                    .map(|b| b.output.tool_name.as_str() == "spawn_subagent")
            })
            .unwrap_or(false);
        if is_subagent {
            start_card_selection(app, phys_idx);
        } else {
            app.open_diff_popup_at_physical_index(phys_idx, relative_row, col);
        }
        return;
    }
    if app.mouse.click_count == 1 {
        app.mouse.last_click_tool = Some(tool_idx);
        arm_card_selection(app, phys_idx);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use agent_tui_kit::render::cells::tool::ToolCell;
    use crossterm::event::KeyModifiers;
    use ratatui::layout::Rect;
    use tact_protocol::{AgentUpdate, PlanStep, ThinkingChunk, ToolPresentationInfo};

    use super::*;
    use crate::test_fixtures::StepCall;
    use crate::{
        render::test_harness::make_app,
        widgets::{
            state::{
                DiffPopup, LogSelection, OverlayPopup, PopupHitRow, PopupTextHit,
                PopupTextSelection, ThinkingPopup,
            },
            tool_widget::{TOOL_HEADER_ROWS, TOOL_META_ROW},
        },
    };

    fn mouse_event(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn mouse_down(column: u16, row: u16) -> MouseEvent {
        mouse_event(MouseEventKind::Down(MouseButton::Left), column, row)
    }

    fn mouse_drag(column: u16, row: u16) -> MouseEvent {
        mouse_event(MouseEventKind::Drag(MouseButton::Left), column, row)
    }

    fn mouse_up(column: u16, row: u16) -> MouseEvent {
        mouse_event(MouseEventKind::Up(MouseButton::Left), column, row)
    }

    /// The subagent view's breadcrumb row is its back affordance; the body below
    /// it is still a text surface, so a click there must not return.
    #[test]
    fn clicking_the_subagent_breadcrumb_closes_the_view() {
        let mut app = make_app();
        crate::render::test_harness::seed_subagent_view(&mut app);
        // The renderer is what records both rects; the handler only reads them.
        crate::render::test_harness::render_main_area_terminal(&mut app, 100, 40);
        let back = app.mouse.chrome.subagent_back();
        let body = app.mouse.popup_text_body_area;
        assert!(!back.is_empty(), "the breadcrumb row must be recorded");
        assert!(!body.is_empty(), "the body must be recorded");

        handle_mouse_event(&mut app, mouse_down(body.x + 1, body.y));
        assert!(
            app.has_subagent_popup(),
            "a click in the body is not a return"
        );

        handle_mouse_event(&mut app, mouse_down(back.x + 1, back.y));
        assert!(
            !app.has_subagent_popup(),
            "the breadcrumb must return to the log"
        );
        assert!(
            app.mouse.chrome.subagent_back().is_empty(),
            "closing must clear the hit rect, or a later click hits a stale one"
        );
    }

    /// The log scrolls one line per wheel notch; the subagent transcript keeps
    /// its coarser step, because it is one bounded card rather than a column
    /// read line by line.
    #[test]
    fn a_wheel_notch_steps_one_line_in_the_log_and_three_in_the_subagent_view() {
        let mut app = make_app();
        for i in 0..40 {
            app.add_system_message(format!("row-{i:02}"));
        }
        let _ = crate::render::test_harness::render_log_panel_text(&mut app, 60, 10);
        app.scroll_log_to_top();

        handle_mouse_scroll_down(
            &mut app,
            MousePanelHit {
                in_log: true,
                in_task_panel: false,
            },
        );
        assert_eq!(app.log_viewport_top(), 1, "one line in the log");

        crate::render::test_harness::seed_subagent_view(&mut app);
        // A short body, so the transcript overflows and a notch has somewhere
        // to land.
        crate::render::test_harness::render_main_area_terminal(&mut app, 100, 8);
        let body = app.mouse.popup_text_body_area;
        let max_scroll = app
            .subagent_popup()
            .expect("view")
            .layout
            .as_ref()
            .expect("layout")
            .total_rows
            .saturating_sub(body.height as usize);
        assert!(
            max_scroll >= crate::widgets::state::app::scroll::SUBAGENT_WHEEL_STEP,
            "fixture: the transcript must overflow by more than one notch"
        );

        // The view opens on the tail; one notch up is three lines short of it.
        handle_mouse_event(
            &mut app,
            mouse_event(MouseEventKind::ScrollUp, body.x + 1, body.y + 1),
        );
        assert_eq!(
            app.subagent_popup().expect("view").scroll,
            (max_scroll - crate::widgets::state::app::scroll::SUBAGENT_WHEEL_STEP) as u16,
            "three lines in the transcript"
        );
    }

    /// A drag across a tool block's output selects it: the view is a reading
    /// surface, and the command a child ran plus what it printed is what a reader
    /// copies. The rail is cells without bytes, so a drag that starts on it
    /// selects from the line's start.
    #[test]
    fn dragging_over_a_block_row_selects_its_text() {
        let mut app = make_app();
        crate::render::test_harness::seed_subagent_view(&mut app);
        crate::render::test_harness::render_main_area_terminal(&mut app, 100, 40);
        let layout = app
            .subagent_popup()
            .expect("view")
            .layout
            .clone()
            .expect("layout");
        let at = layout
            .selection_text
            .find("line 3")
            .expect("the output line is in the copy buffer");
        let hit = app
            .mouse
            .popup_text_hit_rows
            .iter()
            .find(|hit| hit.line_start == at)
            .cloned()
            .expect("a block row is a hit row");

        // `    │ line 3`: column `text_x + 6` is the first content cell.
        handle_mouse_event(&mut app, mouse_down(hit.text_x + 6, hit.screen_y));
        handle_mouse_event(&mut app, mouse_drag(hit.text_x + 11, hit.screen_y));

        let popup = app.subagent_popup().expect("view");
        let selection = popup.selection.expect("a selection");
        let range = selection
            .normalized_non_empty(&layout.selection_text)
            .expect("a non-empty selection");
        let selected = &layout.selection_text[range];
        assert_eq!(
            selected, "line 3",
            "the drag selected the output line, not the rail"
        );
    }

    /// A capped block's overflow row is its own toggle: the click expands *that*
    /// block and the view stays open. The row says `⋯ 12 more lines · ▾ expand`
    /// — the count is the affordance.
    #[test]
    fn clicking_a_block_overflow_row_expands_that_block() {
        let mut app = make_app();
        crate::render::test_harness::seed_subagent_view(&mut app);
        crate::render::test_harness::render_main_area_terminal(&mut app, 100, 40);

        let (key, rect) = app
            .mouse
            .chrome
            .subagent_block_toggles()
            .first()
            .cloned()
            .expect("a capped block draws a toggle row");
        assert_eq!(key, "c1");
        assert!(
            app.subagent_popup()
                .expect("view")
                .expanded_steps
                .is_empty(),
            "nothing is expanded before the click"
        );

        handle_mouse_event(&mut app, mouse_down(rect.x + 1, rect.y));
        assert!(app.has_subagent_popup(), "expanding is not a return");
        assert!(
            app.subagent_popup()
                .expect("view")
                .expanded_steps
                .contains("c1")
        );

        // Redraw: the same row now reads as the collapse gesture, and clicking
        // it puts the cap back.
        crate::render::test_harness::render_main_area_terminal(&mut app, 100, 40);
        let (key, rect) = app
            .mouse
            .chrome
            .subagent_block_toggles()
            .first()
            .cloned()
            .expect("an expanded block still offers the way back");
        assert_eq!(key, "c1");

        handle_mouse_event(&mut app, mouse_down(rect.x + 1, rect.y));
        assert!(
            app.subagent_popup()
                .expect("view")
                .expanded_steps
                .is_empty(),
            "the second click collapses it again"
        );
    }

    #[test]
    fn click_task_panel_toggles_expanded() {
        use tact_protocol::{TaskSnapshot, TaskStatusSnapshot};

        let mut app = make_app();
        app.task_panel_mut().visible = true;
        app.task_panel_mut().expanded = false;
        app.task_panel_mut().expanded = false;
        app.task_panel_mut().snapshot = vec![TaskSnapshot {
            id: 1,
            subject: "Fix auth".into(),
            status: TaskStatusSnapshot::InProgress,
            session_id: String::new(),
            owner: String::new(),
            blocks: Vec::new(),
            blocked_by: Vec::new(),
            created_at: None,
            started_at: None,
            completed_at: None,
        }];
        app.mouse
            .set_area(SurfaceId::TaskPanel, Rect::new(0, 10, 40, 1));

        // Click outside tab strip (x>=18) toggles expand when both tabs aren't shown.
        handle_mouse_event(&mut app, mouse_down(20, 10));
        assert!(app.task_panel_mut().expanded);
        assert!(app.task_panel_mut().expanded);

        handle_mouse_event(&mut app, mouse_down(20, 10));
        assert!(!app.task_panel_mut().expanded);
        assert!(!app.task_panel_mut().expanded);
    }

    #[test]
    fn click_background_tab_switches_domain_and_scrolls_active_panel() {
        use agent_tui_kit::state::StickyTab;

        let mut app = make_app();
        // Two visible domains: Tasks (active by default) and Background (a
        // task is running, so `sync_background_sticky` made the strip visible).
        app.task_panel_mut().visible = true;
        app.task_panel_mut().expanded = false;
        app.background_panel_mut().apply_running(1);
        app.background_panel_mut().expanded = false;
        app.mouse
            .set_area(SurfaceId::TaskPanel, Rect::new(0, 10, 60, 1));
        // Renderer populates these each frame; the test stands in for it.
        app.mouse.chrome.set_sticky_tabs(vec![
            (StickyTab::Tasks, Rect::new(0, 10, 7, 1)),
            (StickyTab::Background, Rect::new(10, 10, 12, 1)),
        ]);

        // Click the Background tab: it becomes the active domain and expands.
        handle_mouse_event(&mut app, mouse_down(12, 10));
        assert_eq!(app.mouse.active_sticky_tab, StickyTab::Background);
        assert!(app.background_panel_mut().expanded);

        // A wheel scroll now moves the background panel, not the tasks panel.
        app.task_panel_mut().scroll = 0;
        app.background_panel_mut().scroll = 0;
        handle_mouse_event(
            &mut app,
            mouse_event(crossterm::event::MouseEventKind::ScrollDown, 20, 10),
        );
        assert_eq!(
            app.background_panel_mut().scroll,
            1,
            "background panel scroll should advance"
        );
        assert_eq!(app.task_panel_mut().scroll, 0, "tasks scroll untouched");

        // Clicking the active tab again collapses it (and its scroll resets
        // when the last task ends and the strip hides).
        handle_mouse_event(&mut app, mouse_down(20, 10));
        assert!(!app.background_panel_mut().expanded);
        app.background_panel_mut().apply_running(0);
        assert!(!app.background_panel().visible);
        assert_eq!(app.background_panel().scroll, 0);
    }

    #[test]
    fn click_goal_tab_switches_domain_and_scrolls_goal_panel() {
        use agent_tui_kit::state::StickyTab;
        use tact_protocol::GoalSnapshot;

        let mut app = make_app();
        app.task_panel_mut().visible = true;
        app.task_panel_mut().expanded = false;
        app.goal_panel_mut().apply_snapshot(vec![GoalSnapshot {
            id: "goal-1".into(),
            title: "ship".into(),
            ..Default::default()
        }]);
        app.goal_panel_mut().expanded = false;
        app.mouse.active_sticky_tab = StickyTab::Tasks;
        app.mouse
            .set_area(SurfaceId::TaskPanel, Rect::new(0, 10, 60, 1));
        app.mouse.chrome.set_sticky_tabs(vec![
            (StickyTab::Goals, Rect::new(0, 10, 7, 1)),
            (StickyTab::Tasks, Rect::new(10, 10, 7, 1)),
        ]);

        handle_mouse_event(&mut app, mouse_down(2, 10));
        assert_eq!(app.mouse.active_sticky_tab, StickyTab::Goals);
        assert!(app.goal_panel().expanded);

        app.goal_panel_mut().scroll = 0;
        app.task_panel_mut().scroll = 0;
        handle_mouse_event(
            &mut app,
            mouse_event(crossterm::event::MouseEventKind::ScrollDown, 20, 10),
        );
        assert_eq!(app.goal_panel().scroll, 1);
        assert_eq!(app.task_panel().scroll, 0);
    }

    #[test]
    fn click_subagent_tab_switches_domain_and_scrolls_active_panel() {
        use agent_tui_kit::state::StickyTab;
        use tact_protocol::{SubagentRunSnapshot, SubagentStatusSnapshot};

        let mut app = make_app();
        // Two visible domains: Tasks (active by default, collapsed) and
        // Subagent (running, expanded false).
        app.task_panel_mut().visible = true;
        app.task_panel_mut().expanded = false;
        app.subagent_panel_mut().visible = true;
        app.subagent_panel_mut().expanded = false;
        app.subagent_panel_mut().snapshot = vec![SubagentRunSnapshot {
            child_id: "child-abc".into(),
            status: SubagentStatusSnapshot::Running,
            summary_first: "working".into(),
            started_at: None,
            finished_at: None,
        }];
        app.mouse
            .set_area(SurfaceId::TaskPanel, Rect::new(0, 10, 60, 1));
        // Renderer populates these each frame; the test stands in for it.
        app.mouse.chrome.set_sticky_tabs(vec![
            (StickyTab::Tasks, Rect::new(0, 10, 7, 1)),
            (StickyTab::Subagent, Rect::new(10, 10, 10, 1)),
        ]);

        // Click the Subagent tab: it becomes the active domain and expands.
        handle_mouse_event(&mut app, mouse_down(11, 10));
        assert_eq!(app.mouse.active_sticky_tab, StickyTab::Subagent);
        assert!(app.subagent_panel_mut().expanded);
        assert!(
            crate::render::task_panel::sticky_tab_expanded(
                &app,
                crate::render::task_panel::active_sticky_tab(&app)
            ),
            "active domain must be expanded after tab click"
        );

        // A wheel scroll now moves the subagent panel, not the tasks panel.
        app.task_panel_mut().scroll = 0;
        app.subagent_panel_mut().scroll = 0;
        handle_mouse_event(
            &mut app,
            mouse_event(crossterm::event::MouseEventKind::ScrollDown, 20, 10),
        );
        assert_eq!(
            app.subagent_panel_mut().scroll,
            1,
            "subagent panel scroll should advance"
        );
        assert_eq!(app.task_panel_mut().scroll, 0, "tasks scroll untouched");
    }

    #[test]
    fn voice_button_click_starts_and_stops_recording() {
        use tact::voice::VoiceCommand;
        use tokio::sync::mpsc::unbounded_channel;

        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = unbounded_channel();
        let (_event_tx, event_rx) = unbounded_channel();
        app.voice = crate::widgets::state::VoiceState::enabled(
            tact::voice::VoiceWorkerHandle::stub_for_test(cmd_tx, event_rx),
            false,
        );
        let title_row = 0u16;
        let button_x = 70u16;
        app.mouse
            .chrome
            .set_voice_button(Rect::new(button_x, title_row, 8, 1));

        handle_mouse_event(&mut app, mouse_down(button_x, title_row));
        assert!(matches!(cmd_rx.try_recv(), Ok(VoiceCommand::Start)));

        app.voice
            .apply_event(tact::voice::VoiceEvent::RecordingStarted);
        handle_mouse_event(&mut app, mouse_down(button_x, title_row));
        assert!(matches!(cmd_rx.try_recv(), Ok(VoiceCommand::Stop)));

        handle_mouse_event(&mut app, mouse_down(1, title_row));
        assert!(
            cmd_rx.try_recv().is_err(),
            "outside click should not send commands"
        );
    }

    #[test]
    fn pending_cancel_button_drops_queue_without_touching_task() {
        use tact_protocol::UserCommand;
        use tokio::sync::mpsc::unbounded_channel;

        let (_agent_tx, agent_rx) = unbounded_channel::<tact_protocol::AgentUpdate>();
        let (user_cmd_tx, mut user_cmd_rx) = unbounded_channel::<UserCommand>();
        let (plugin_tx, _plugin_request_rx) = unbounded_channel();
        let (_plugin_event_tx, plugin_rx) = unbounded_channel();
        let (history_tx, _history_rx) = unbounded_channel();
        let mut app = App::new(
            agent_rx,
            None,
            plugin_rx,
            plugin_tx,
            user_cmd_tx,
            std::path::PathBuf::from("."),
            Vec::new(),
            "test-session".to_string(),
            history_tx,
            "retro".to_string(),
            String::new(),
            Vec::new(),
        );
        app.status = crate::widgets::state::Status::Executing {
            current_step: 0,
            total: 1,
        };
        app.queue_pending_message("regret".into(), "regret".into());
        app.set_cancel_button_area(Rect::new(70, 0, 10, 1));

        // Click [Cancel]: the queue is dropped, the running task is untouched.
        handle_mouse_event(&mut app, mouse_down(71, 0));

        assert!(
            app.pending_messages.is_empty(),
            "[Cancel] must drop the queued messages"
        );
        assert!(
            matches!(app.status, crate::widgets::state::Status::Executing { .. }),
            "[Cancel] must not change the task status"
        );
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "[Cancel] must not dispatch Cancel/SubmitTask"
        );
    }

    #[test]
    fn subagent_cancel_button_sends_cancel_subagent() {
        use tokio::sync::mpsc::unbounded_channel;

        let (_agent_tx, agent_rx) = unbounded_channel::<tact_protocol::AgentUpdate>();
        let (user_cmd_tx, mut user_cmd_rx) = unbounded_channel::<UserCommand>();
        let (plugin_tx, _plugin_request_rx) = unbounded_channel();
        let (_plugin_event_tx, plugin_rx) = unbounded_channel();
        let (history_tx, _history_rx) = unbounded_channel();
        let mut app = App::new(
            agent_rx,
            None,
            plugin_rx,
            plugin_tx,
            user_cmd_tx,
            std::path::PathBuf::from("."),
            Vec::new(),
            "test-session".to_string(),
            history_tx,
            "retro".to_string(),
            String::new(),
            Vec::new(),
        );
        app.mouse.replace_log_frame_hits(
            agent_tui_kit::state::LogHitMap::default(),
            Vec::new(),
            vec![agent_tui_kit::render::log::SubagentCancelButton {
                child_id: "child-123".to_string(),
                rect: Rect::new(70, 0, 10, 1),
            }],
        );

        // Click the live subagent card's [Cancel] button.
        handle_mouse_event(&mut app, mouse_down(71, 0));

        assert!(matches!(
            user_cmd_rx.try_recv().expect("expected CancelSubagent"),
            UserCommand::CancelSubagent { ref child_id } if child_id == "child-123"
        ));
    }

    #[test]
    fn pending_cancel_click_hits_the_rendered_button() {
        let mut app = crate::render::test_harness::make_app();
        app.status = crate::widgets::state::Status::Executing {
            current_step: 0,
            total: 1,
        };
        app.queue_pending_message("regret".into(), "regret".into());
        app.input = "a\nb\nc".into();
        app.input_cursor = app.input.len();

        let rendered = crate::render::test_harness::render_app_text(&mut app, 100, 24);
        let (button_row, button_line) = rendered
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("[Cancel]"))
            .expect("rendered pending block must contain Cancel");
        let button_col = button_line.find("[Cancel]").expect("Cancel column") as u16 + 3;
        let area = app.mouse.chrome.pending_cancel();
        assert!(
            !area.is_empty(),
            "rendered pending block must expose Cancel area"
        );
        assert!(
            point_in_rect(button_col, button_row as u16, area),
            "visible Cancel button must fall inside its recorded hit area: visible=({}, {}), area={area:?}",
            button_col,
            button_row
        );

        handle_mouse_event(&mut app, mouse_down(button_col, button_row as u16));

        assert!(
            app.pending_messages.is_empty(),
            "clicking the rendered [Cancel] button must clear the queue"
        );
        assert!(matches!(
            app.status,
            crate::widgets::state::Status::Executing { .. }
        ));
        assert!(
            app.mouse.chrome.pending_cancel().is_empty(),
            "clearing the queue must invalidate the old button hit area"
        );
    }

    fn popup_hit_row(screen_y: u16, text_x: u16, line_start: usize, text: &str) -> PopupHitRow {
        let cells = text
            .char_indices()
            .map(|(offset, ch)| {
                PopupTextHit::new(line_start + offset, line_start + offset + ch.len_utf8())
            })
            .collect();
        PopupHitRow {
            screen_y,
            text_x,
            line_start,
            line_end: line_start + text.len(),
            cells,
        }
    }

    fn app_with_selectable_tool_popup() -> App {
        let mut app = make_app();
        app.activate_overlay(OverlayPopup::Diff);
        app.add_system_message("under the popup".into());
        app.mouse.set_area(SurfaceId::Log, Rect::new(0, 0, 40, 20));
        app.mouse
            .set_area(SurfaceId::DiffPopup, Rect::new(5, 5, 24, 8));
        app.mouse.popup_text_body_area = Rect::new(6, 6, 22, 5);
        app.mouse.popup_text_hit_rows = vec![
            popup_hit_row(6, 10, 0, "alpha"),
            popup_hit_row(7, 10, 6, "omega"),
        ];
        app.tools_mut().popup = Some(DiffPopup {
            tool_name: None,
            title: "tool output".into(),
            file_path: None,
            git_diff_path: None,
            workspace_dir: None,
            inline_content: Some("alpha\nomega".into()),
            lang: String::new(),
            use_diff_gutter: false,
            is_diff: false,
            scroll: 0,
            selection: None,
            cached_content: Some("alpha\nomega".into()),
            highlighted_lines: Vec::new(),
        });
        app
    }

    fn app_with_selectable_thinking_popup() -> App {
        let mut app = make_app();
        app.activate_overlay(OverlayPopup::Thinking);
        app.mouse.set_area(SurfaceId::Log, Rect::new(0, 0, 40, 20));
        app.mouse
            .set_area(SurfaceId::ThinkingPopup, Rect::new(5, 5, 24, 8));
        app.mouse.popup_text_body_area = Rect::new(6, 6, 22, 5);
        app.mouse.popup_text_hit_rows = vec![
            popup_hit_row(6, 6, 0, "alpha"),
            popup_hit_row(7, 6, 6, "omega"),
        ];
        app.thinking_mut().popup = Some(ThinkingPopup {
            block_id: "test-thinking".into(),
            phys_idx: 0,
            title: "thinking".into(),
            scroll: 0,
            selection: None,
            selection_text: "alpha\nomega".into(),
        });
        app
    }

    #[test]
    fn thinking_popup_mouse_drag_selects_visible_text() {
        let mut app = app_with_selectable_thinking_popup();

        handle_mouse_event(&mut app, mouse_down(6, 6));
        handle_mouse_event(&mut app, mouse_drag(10, 6));

        let popup = app.thinking_mut().popup.as_ref().expect("thinking popup");
        assert_eq!(popup.copy_content("raw reasoning"), "alpha");
    }

    #[test]
    fn thinking_popup_mouse_scroll_preserves_selection() {
        let mut app = app_with_selectable_thinking_popup();
        handle_mouse_event(&mut app, mouse_down(6, 6));
        handle_mouse_event(&mut app, mouse_drag(10, 6));
        let selection = app.thinking_mut().popup.as_ref().expect("popup").selection;

        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollDown, 10, 6));

        let popup = app.thinking_mut().popup.as_ref().expect("thinking popup");
        assert_eq!(popup.scroll, 1);
        assert_eq!(popup.selection, selection);
    }

    #[test]
    fn popup_mouse_down_starts_empty_selection_without_selecting_log() {
        let mut app = app_with_selectable_tool_popup();

        handle_mouse_event(&mut app, mouse_down(10, 6));

        assert_eq!(
            app.tools_mut().popup.as_ref().unwrap().selection,
            Some(PopupTextSelection::new(0, 0))
        );
        assert!(app.mouse.log_selection.is_none());
    }

    #[test]
    fn popup_mouse_down_in_body_prefix_starts_selection() {
        let mut app = app_with_selectable_tool_popup();

        handle_mouse_event(&mut app, mouse_down(9, 6));

        assert_eq!(
            app.tools_mut().popup.as_ref().unwrap().selection,
            Some(PopupTextSelection::new(0, 0))
        );
        assert_eq!(
            app.mouse.popup_text_drag_origin,
            Some(PopupTextHit::empty(0))
        );
    }

    #[test]
    fn popup_chrome_mouse_down_clears_stale_drag_without_changing_selection() {
        for (column, row) in [(5, 6), (10, 5), (28, 6)] {
            let mut app = app_with_selectable_tool_popup();
            let selection = Some(PopupTextSelection::new(1, 4));
            app.tools_mut().popup.as_mut().unwrap().selection = selection;
            app.mouse.popup_text_drag_origin = Some(PopupTextHit::new(1, 2));

            handle_mouse_event(&mut app, mouse_down(column, row));
            handle_mouse_event(&mut app, mouse_drag(14, 7));

            assert_eq!(app.tools_mut().popup.as_ref().unwrap().selection, selection);
            assert!(app.mouse.popup_text_drag_origin.is_none());
        }
    }

    #[test]
    fn popup_forward_drag_includes_both_endpoint_scalars() {
        let mut app = app_with_selectable_tool_popup();

        handle_mouse_event(&mut app, mouse_down(10, 6));
        handle_mouse_event(&mut app, mouse_drag(14, 6));

        assert_eq!(
            app.tools_mut()
                .popup
                .as_ref()
                .unwrap()
                .copy_content()
                .as_deref(),
            Some("alpha")
        );
    }

    #[test]
    fn popup_backward_drag_includes_both_endpoint_scalars() {
        let mut app = app_with_selectable_tool_popup();

        handle_mouse_event(&mut app, mouse_down(14, 6));
        handle_mouse_event(&mut app, mouse_drag(10, 6));

        assert_eq!(
            app.tools_mut()
                .popup
                .as_ref()
                .unwrap()
                .copy_content()
                .as_deref(),
            Some("alpha")
        );
    }

    #[test]
    fn popup_drag_from_first_scalar_into_prefix_includes_origin_scalar() {
        let mut app = app_with_selectable_tool_popup();

        handle_mouse_event(&mut app, mouse_down(10, 6));
        handle_mouse_event(&mut app, mouse_drag(9, 6));

        let popup = app.tools_mut().popup.as_ref().unwrap();
        assert_eq!(popup.selection, Some(PopupTextSelection::new(1, 0)));
        assert_eq!(popup.copy_content().as_deref(), Some("a"));
    }

    #[test]
    fn popup_mouse_up_stops_future_drag_updates() {
        let mut app = app_with_selectable_tool_popup();
        handle_mouse_event(&mut app, mouse_down(10, 6));
        handle_mouse_event(&mut app, mouse_drag(14, 6));
        handle_mouse_event(&mut app, mouse_up(14, 6));

        handle_mouse_event(&mut app, mouse_drag(14, 7));

        assert_eq!(
            app.tools_mut()
                .popup
                .as_ref()
                .unwrap()
                .copy_content()
                .as_deref(),
            Some("alpha")
        );
    }

    #[test]
    fn popup_scroll_preserves_selection() {
        let mut app = app_with_selectable_tool_popup();
        handle_mouse_event(&mut app, mouse_down(10, 6));
        handle_mouse_event(&mut app, mouse_drag(14, 6));
        let selection = app.tools_mut().popup.as_ref().unwrap().selection;

        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollDown, 10, 6));

        let popup = app.tools_mut().popup.as_ref().unwrap();
        assert_eq!(popup.scroll, 1);
        assert_eq!(selection, Some(PopupTextSelection::new(0, 5)));
        assert_eq!(popup.selection, selection);
    }

    #[test]
    fn popup_drag_above_body_clamps_to_first_visible_boundary_without_scrolling() {
        let mut app = app_with_selectable_tool_popup();
        handle_mouse_event(&mut app, mouse_down(14, 7));

        handle_mouse_event(&mut app, mouse_drag(14, 5));

        let popup = app.tools_mut().popup.as_ref().unwrap();
        assert_eq!(popup.selection, Some(PopupTextSelection::new(11, 0)));
        assert_eq!(popup.copy_content().as_deref(), Some("alpha\nomega"));
        assert_eq!(popup.scroll, 0);
    }

    #[test]
    fn popup_drag_below_body_clamps_to_last_visible_boundary_without_scrolling() {
        let mut app = app_with_selectable_tool_popup();
        handle_mouse_event(&mut app, mouse_down(10, 6));

        handle_mouse_event(&mut app, mouse_drag(10, 11));

        let popup = app.tools_mut().popup.as_ref().unwrap();
        assert_eq!(popup.selection, Some(PopupTextSelection::new(0, 11)));
        assert_eq!(popup.copy_content().as_deref(), Some("alpha\nomega"));
        assert_eq!(popup.scroll, 0);
    }

    #[test]
    fn outside_click_still_closes_tool_popup() {
        let mut app = app_with_selectable_tool_popup();

        handle_mouse_event(&mut app, mouse_down(0, 0));

        assert!(app.tools_mut().popup.is_none());
        assert!(app.mouse.log_selection.is_none());
    }

    #[test]
    fn mouse_wheel_over_slash_popup_steps_selection() {
        use crate::widgets::state::{InputMode, SkillEntry};

        let mut app = make_app();
        app.input_mode = InputMode::Insert;
        app.input = "/".into();
        app.input_cursor = 1;
        app.slash_command.active = true;
        app.slash_command.start_pos = 0;
        app.slash_command.selected = 0;
        app.skills_data = (0..40)
            .map(|i| SkillEntry {
                name: format!("skill-{i:02}"),
                description: format!("Skill number {i} description"),
                body: String::new(),

                dir: String::new(),
                disabled: false,
            })
            .collect();
        app.mouse
            .set_area(SurfaceId::SlashPopup, Rect::new(20, 5, 60, 14));

        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollDown, 30, 8));
        assert_eq!(
            app.slash_command.selected, 1,
            "wheel down must advance selection"
        );

        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollUp, 30, 8));
        assert_eq!(
            app.slash_command.selected, 0,
            "wheel up must move selection back"
        );

        // Wheel outside the recorded popup rect must not move the selection.
        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollDown, 1, 20));
        assert_eq!(
            app.slash_command.selected, 0,
            "wheel outside the slash popup must not move selection"
        );
    }

    #[test]
    fn mouse_wheel_over_select_popup_steps_selection() {
        use crate::widgets::state::{ModelTarget, SelectKind};

        let mut app = make_app();
        app.input_mode = crate::widgets::state::InputMode::Select;
        app.select_kind = SelectKind::ModelPick(ModelTarget::Main);
        app.select.set_local(
            "Select model".into(),
            (0..30).map(|i| format!("model-{i:02}")).collect(),
            0,
            false,
        );
        app.mouse
            .set_area(SurfaceId::SelectPopup, Rect::new(20, 5, 60, 14));

        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollDown, 30, 8));
        assert_eq!(app.select.selected, 1, "wheel down must advance selection");

        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollUp, 30, 8));
        assert_eq!(app.select.selected, 0, "wheel up must move selection back");

        // Wheel outside the recorded popup rect must not move the selection.
        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollDown, 1, 20));
        assert_eq!(
            app.select.selected, 0,
            "wheel outside the select popup must not move selection"
        );
    }

    #[test]
    fn mouse_wheel_over_palette_popup_steps_selection() {
        use crate::widgets::state::InputMode;

        let mut app = make_app();
        app.input_mode = InputMode::Palette;
        app.mouse
            .set_area(SurfaceId::PalettePopup, Rect::new(20, 5, 60, 14));

        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollDown, 30, 8));
        assert_eq!(
            app.palette_selected, 1,
            "wheel down must advance the palette selection"
        );

        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollUp, 30, 8));
        assert_eq!(
            app.palette_selected, 0,
            "wheel up must move the palette selection back"
        );

        // Wheel outside the recorded popup rect must not move the selection.
        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollDown, 1, 20));
        assert_eq!(
            app.palette_selected, 0,
            "wheel outside the palette popup must not move selection"
        );
    }

    #[test]
    fn mouse_wheel_over_file_picker_steps_selection() {
        use crate::widgets::state::InputMode;

        let mut app = make_app();
        app.input_mode = InputMode::FilePicker;
        app.file_picker.options = vec!["a.rs".into(), "b.rs".into(), "c.rs".into()];
        app.mouse
            .set_area(SurfaceId::FilePickerPopup, Rect::new(20, 5, 60, 14));

        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollDown, 30, 8));
        assert_eq!(
            app.file_picker.selected, 1,
            "wheel down must advance the file-picker selection"
        );

        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollUp, 30, 8));
        assert_eq!(
            app.file_picker.selected, 0,
            "wheel up must move the file-picker selection back"
        );

        handle_mouse_event(&mut app, mouse_event(MouseEventKind::ScrollDown, 1, 20));
        assert_eq!(
            app.file_picker.selected, 0,
            "wheel outside the file-picker popup must not move selection"
        );
    }

    #[test]
    fn scroll_up_in_log_decrements_offset() {
        let mut app = make_app();
        for i in 0..10 {
            app.add_system_message(format!("row-{i}"));
        }
        let _ = crate::render::test_harness::render_log_panel_text(&mut app, 60, 4);
        app.log_scroll.visual_top = 4;

        handle_mouse_scroll_up(
            &mut app,
            MousePanelHit {
                in_log: true,
                in_task_panel: false,
            },
        );

        assert_eq!(
            app.log_scroll.visual_top, 3,
            "a notch moves one visual line, the same as a key press"
        );
    }

    #[test]
    fn scroll_down_in_log_increments_offset() {
        let mut app = make_app();
        for i in 0..10 {
            app.add_system_message(format!("row-{i}"));
        }
        let _ = crate::render::test_harness::render_log_panel_text(&mut app, 60, 4);
        app.scroll_log_to_top();

        handle_mouse_scroll_down(
            &mut app,
            MousePanelHit {
                in_log: true,
                in_task_panel: false,
            },
        );

        assert_eq!(
            app.log_scroll.offset, 1,
            "the row mirror lands on the line one visual line down"
        );
    }

    #[test]
    fn scroll_outside_the_log_still_scrolls_the_log() {
        let mut app = make_app();
        for i in 0..10 {
            app.add_system_message(format!("row-{i}"));
        }
        let _ = crate::render::test_harness::render_log_panel_text(&mut app, 60, 4);
        app.log_scroll.visual_top = 4;

        handle_mouse_scroll_up(&mut app, MousePanelHit::default());

        assert_eq!(
            app.log_scroll.visual_top, 3,
            "the wheel over the input box or chrome belongs to the log"
        );
    }

    #[test]
    fn scroll_in_diff_popup_increments_popup_scroll() {
        let mut app = make_app();
        app.activate_overlay(OverlayPopup::Diff);
        app.tools_mut().popup = Some(DiffPopup {
            tool_name: None,
            title: "t".into(),
            file_path: None,
            git_diff_path: None,
            workspace_dir: None,
            inline_content: Some("line\n".into()),
            lang: String::new(),
            use_diff_gutter: false,
            is_diff: false,
            scroll: 0,
            selection: None,
            cached_content: None,
            highlighted_lines: Vec::new(),
        });

        handle_mouse_scroll_down(&mut app, MousePanelHit::default());

        assert_eq!(app.tools_mut().popup.as_ref().unwrap().scroll, 1);
    }

    /// Feed a finished, collapsed `bash` block (the shape whose hint is the only
    /// thing left to click) into an app already in `language`.
    fn app_with_collapsed_command(language: crate::i18n::Language) -> App {
        let mut app = make_app();
        app.language = language;
        app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
            "run",
            "bash",
            "b1",
            HashMap::from([("command".to_string(), "echo hi".to_string())]),
        )));
        app.handle_agent_update(StepCall::new(0, "b1", "bash", "echo hi").started());
        app.handle_agent_update(
            StepCall::new(0, "b1", "bash", "echo hi")
                .detail("hi\n")
                .finished(),
        );
        app
    }

    /// Screen row and first column of `needle`'s glyphs in a rendered frame —
    /// read off the buffer, so wide characters are located where they are drawn.
    fn glyph_origin(buf: &ratatui::buffer::Buffer, needle: &str) -> (u16, u16) {
        let wanted: Vec<char> = needle.chars().collect();
        for y in 0..buf.area.height {
            let glyphs: Vec<(u16, char)> = (0..buf.area.width)
                .filter_map(|x| {
                    let sym = buf[(x, y)].symbol();
                    let ch = sym.chars().next()?;
                    (!ch.is_whitespace()).then_some((x, ch))
                })
                .collect();
            if let Some(i) = glyphs
                .windows(wanted.len())
                .position(|w| w.iter().map(|(_, c)| *c).eq(wanted.iter().copied()))
            {
                return (glyphs[i].0, y);
            }
        }
        panic!("{needle:?} is not drawn");
    }

    /// Open the first activity region in the log, so its members draw again.
    ///
    /// A region that mixes a thinking card with a call folds by default; a test
    /// that needs to see the members has to open it the way the reader would.
    fn unfold_activity_region(app: &mut App) {
        let regions = agent_tui_kit::state::activity_region::regions(
            &app.thinking().blocks,
            &app.tools().blocks,
        );
        let region = regions
            .into_iter()
            .find(|region| region.mixes_thinking_and_tools())
            .expect("a mixed activity region");
        assert!(app.toggle_region(region), "the region must be foldable");
    }

    fn collapsed_hint_rect(app: &App, phys_idx: usize) -> Rect {
        let block = app
            .tools()
            .blocks
            .iter()
            .find(|block| block.phys_idx == phys_idx)
            .expect("finished tool block");
        let output = &block.output;
        let theme = &app.theme;
        let msgs = app.msgs();
        let cell = ToolCell::from_borrowed(
            output,
            None,
            ' ',
            false,
            theme.accent,
            theme.bg,
            theme.fg,
            theme.muted,
            theme.success,
            theme.warning,
            theme.error,
            theme.block_border_type(),
            &msgs,
        );
        cell.hits(
            Rect::new(0, 0, app.log_scroll.width.max(80), TOOL_HEADER_ROWS as u16),
            0,
        )
        .collapsed_action
        .expect("collapsed output action")
    }

    /// Does the legacy double-click path open the collapsed block's popup?
    fn double_click_opens(app: &mut App, column: u16, row: u16) -> bool {
        app.close_overlay_popup();
        handle_log_click(app, mouse_down(column, row));
        handle_log_click(app, mouse_down(column, row));
        let opened = app.tools_mut().popup.is_some();
        app.close_overlay_popup();
        opened
    }

    /// A hook block's header is a control: the legacy double-click path opens the whole body
    /// (the log only holds the head of it), and a single click selects nothing.
    #[test]
    fn double_click_on_a_hook_header_opens_the_full_body() {
        let mut app = make_app();
        let body = (1..=20)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        app.append_hook_context_markdown(Some("plugin demo"), &body);

        let terminal = crate::render::test_harness::render_log_panel_terminal(&mut app, 100, 40);
        let (x, y) = glyph_origin(terminal.backend().buffer(), "hookcontext");

        handle_log_click(&mut app, mouse_down(x, y));
        assert!(app.system_prompt_popup.is_none(), "one click opens nothing");
        assert!(
            app.mouse.log_selection.is_none(),
            "a control row must not start a selection"
        );

        handle_log_click(&mut app, mouse_down(x, y));
        let popup = app
            .system_prompt_popup
            .as_ref()
            .expect("legacy double-click opens the read-out popup");
        assert!(
            popup.source.contains("line 20"),
            "the popup carries the whole body, not the head: {}",
            popup.source
        );
    }

    /// Does the legacy double-click path open the Thinking card's popup?
    fn double_click_opens_thinking(app: &mut App, column: u16, row: u16) -> bool {
        app.close_overlay_popup();
        handle_log_click(app, mouse_down(column, row));
        handle_log_click(app, mouse_down(column, row));
        let opened = app.thinking_mut().popup.is_some();
        app.close_overlay_popup();
        opened
    }

    /// An app whose log holds one completed Thinking card.
    fn app_with_thinking_card(language: crate::i18n::Language) -> App {
        let mut app = make_app();
        app.language = language;
        app.handle_agent_update(AgentUpdate::ThinkingChunk(ThinkingChunk::Delta(
            "one\ntwo\nthree\nfour\n".into(),
        )));
        app.handle_agent_update(AgentUpdate::ThinkingChunk(ThinkingChunk::Finished));
        app
    }

    /// A Thinking card has one target: the `[󰜼 Open]` button on its footer.
    /// Its reasoning and title arm card selection instead of opening the popup,
    /// so — like a whole-Markdown row — only the button answers an open: not its
    /// summary and not its title.
    ///
    /// The probe reads the rendered frame: the hit rects are recorded from the
    /// geometry the frame drew, and this proves they land on the glyphs.
    #[test]
    fn thinking_popup_opens_from_the_drawn_button_only() {
        use crate::i18n::Language;
        use crate::render::test_harness::render_main_area_terminal;
        use agent_tui_kit::widgets::button::ButtonChrome;
        use unicode_width::UnicodeWidthStr;

        for lang in [Language::English, Language::Chinese] {
            let mut app = app_with_thinking_card(lang);
            let ctx = format!("{lang:?}");
            let width = UnicodeWidthStr::width(
                ButtonChrome::Brackets
                    .wrap(app.msgs().thinking_card_action)
                    .as_str(),
            ) as u16;

            let terminal = render_main_area_terminal(&mut app, 100, 20);
            let buf = terminal.backend().buffer().clone();
            let (start, row) = glyph_origin(&buf, "[󰜼");
            let end = start + width;
            assert_eq!(
                buf[(end - 1, row)].symbol(),
                "]",
                "{ctx}: the measured width must land on the drawn button's last glyph"
            );
            // The card is its summary row then its footer, and the title now
            // leads the footer — on the same row as the button.
            let title_row = row;
            let title: String = (0..buf.area.width)
                .map(|x| buf[(x, title_row)].symbol())
                .collect();
            assert!(
                title.contains('🧠'),
                "{ctx}: the card title must be where this test thinks it is: {title:?}"
            );

            assert!(
                double_click_opens_thinking(&mut app, start, row),
                "{ctx}: the button's first glyph must open the popup"
            );
            assert!(
                double_click_opens_thinking(&mut app, end - 1, row),
                "{ctx}: the button's last glyph must open the popup"
            );
            assert!(
                !double_click_opens_thinking(&mut app, start - 1, row),
                "{ctx}: the readout left of the button must stay inert"
            );
            assert!(
                !double_click_opens_thinking(&mut app, end, row),
                "{ctx}: the column after the button must stay inert"
            );
            assert!(
                !double_click_opens_thinking(&mut app, start, row - 1),
                "{ctx}: the card's reasoning must stay inert"
            );
            // The title shares the footer row with the button, so the title's
            // own columns are what must stay inert — not the whole row.
            let title_glyph = (0..buf.area.width)
                .find(|&x| buf[(x, title_row)].symbol() == "🧠")
                .expect("the title is drawn");
            assert!(
                !double_click_opens_thinking(&mut app, title_glyph, title_row),
                "{ctx}: the card's title must stay inert"
            );
        }
    }

    #[test]
    fn single_click_on_each_rendered_open_button_routes_to_its_popup() {
        use crate::render::test_harness::render_main_area_terminal;

        let click_first_open = |app: &mut App| {
            let action = app
                .mouse
                .open_actions()
                .first()
                .cloned()
                .expect("renderer records an Open hitbox");
            let x = action.rect.x + action.rect.width / 2;
            let y = action.rect.y;
            handle_mouse_event(app, mouse_down(x, y));
        };

        let mut collapsed = make_app();
        collapsed.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
            "run",
            "bash",
            "single-tool",
            HashMap::<String, String>::from([("command".into(), "echo hi".into())]),
        )));
        collapsed.handle_agent_update(StepCall::new(0, "single-tool", "bash", "echo hi").started());
        collapsed.handle_agent_update(
            StepCall::new(0, "single-tool", "bash", "echo hi")
                .detail("hi\n")
                .finished(),
        );
        let _ = render_main_area_terminal(&mut collapsed, 100, 20);
        click_first_open(&mut collapsed);
        assert!(collapsed.tools_mut().popup.is_some());

        let mut subagent = make_app();
        subagent.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
            "audit",
            "spawn_subagent",
            "single-subagent",
            HashMap::<String, String>::from([("prompt".into(), "audit".into())]),
        )));
        subagent.handle_agent_update(
            StepCall::new(0, "single-subagent", "spawn_subagent", "audit").started(),
        );
        subagent.handle_agent_update(
            StepCall::new(0, "single-subagent", "spawn_subagent", "audit")
                .detail("child output")
                .finished(),
        );
        let _ = render_main_area_terminal(&mut subagent, 100, 20);
        click_first_open(&mut subagent);
        assert!(subagent.has_subagent_popup());

        let mut thinking = app_with_thinking_card(crate::i18n::Language::English);
        let _ = render_main_area_terminal(&mut thinking, 100, 20);
        click_first_open(&mut thinking);
        assert!(thinking.thinking_mut().popup.is_some());
    }

    #[test]
    fn drag_from_thinking_through_tool_to_markdown_selects_each_card_once() {
        use crate::render::test_harness::render_main_area_terminal;

        let mut app = app_with_thinking_card(crate::i18n::Language::English);
        app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
            "run echo",
            "bash",
            "cross-card-tool",
            HashMap::from([("command".to_string(), "echo output".to_string())]),
        )));
        app.handle_agent_update(
            StepCall::new(0, "cross-card-tool", "bash", "echo output").started(),
        );
        app.handle_agent_update(
            StepCall::new(0, "cross-card-tool", "bash", "echo output")
                .detail("tool output for selection")
                .finished(),
        );
        app.append_markdown("# Target Card\n");

        // The card and the call beside it are one activity region now, so they
        // start folded into a single summary row. This test is about selecting
        // *across* the two cards, so open the region first: a hidden card has
        // no row to start the drag on.
        let _ = render_main_area_terminal(&mut app, 100, 60);
        unfold_activity_region(&mut app);

        let terminal = render_main_area_terminal(&mut app, 100, 60);
        let buf = terminal.backend().buffer().clone();
        // The card draws one row, and its body is not on screen any more, so the
        // drag starts on the status row's title — inert, unlike the button
        // beside it.
        let (thinking_x, thinking_y) = glyph_origin(&buf, "Thought");
        let (target_x, target_y) = glyph_origin(&buf, "Target");
        let thinking_phys = app.thinking().blocks[0].phys_idx;
        let tool_phys = app.tools().blocks[0].phys_idx;
        let markdown_phys = app
            .log
            .items
            .iter()
            .position(|item| item.raw == "# Target Card\n")
            .expect("target Markdown card");

        handle_mouse_event(&mut app, mouse_down(thinking_x, thinking_y));
        handle_mouse_event(&mut app, mouse_drag(target_x, target_y));

        let selection = app.mouse.card_selection.as_ref().expect("card range");
        assert_eq!(
            selection.selected_phys_indices,
            vec![thinking_phys, tool_phys, markdown_phys]
        );
        let copied = app.extract_card_selection().expect("selected card text");
        assert!(
            copied.contains("one\ntwo"),
            "thinking card missing: {copied:?}"
        );
        assert!(
            copied.contains("tool output for selection"),
            "tool card missing: {copied:?}"
        );
        assert!(
            copied.contains("# Target Card"),
            "Markdown card missing: {copied:?}"
        );

        let selected_frame = render_main_area_terminal(&mut app, 100, 60);
        let selected_buf = selected_frame.backend().buffer();
        for needle in ["Thought", "Bash", "Target"] {
            let (_, row) = glyph_origin(selected_buf, needle);
            assert!(
                (0..selected_buf.area.width).any(|x| selected_buf[(x, row)]
                    .modifier
                    .contains(ratatui::style::Modifier::REVERSED)),
                "selected card {needle:?} should be highlighted"
            );
        }

        handle_mouse_event(&mut app, mouse_down(target_x, target_y));
        handle_mouse_event(&mut app, mouse_drag(thinking_x, thinking_y));
        assert_eq!(
            app.mouse
                .card_selection
                .as_ref()
                .expect("reverse card range")
                .selected_phys_indices,
            vec![thinking_phys, tool_phys, markdown_phys]
        );
    }

    /// The card's own row is selectable even though it draws no reasoning: the
    /// card carries the full content, so a click on the title arms a selection
    /// of it. Only the `[Open]` button is a control — and it sits on the very
    /// same row, so this also proves the two are told apart by column.
    #[test]
    fn clicking_a_thinking_card_row_starts_text_selection() {
        use crate::render::test_harness::render_main_area_terminal;

        let mut app = app_with_thinking_card(crate::i18n::Language::English);
        let terminal = render_main_area_terminal(&mut app, 100, 20);
        let buf = terminal.backend().buffer().clone();
        let (title_x, row) = glyph_origin(&buf, "Thought");
        let (_, button_row) = glyph_origin(&buf, "[󰜼");
        assert_eq!(row, button_row, "the title and the button share the row");

        app.mouse.last_click_time = Some(std::time::Instant::now());
        app.mouse.last_click_pos = Some((title_x, row));
        app.mouse.click_count = 3;
        handle_log_click(&mut app, mouse_down(title_x, row));

        assert!(
            app.mouse.dragging_log,
            "the card's row should start a drag selection"
        );
        assert!(
            app.mouse.card_selection.is_some(),
            "card selection should expose a selectable range"
        );
    }

    /// The hint's click window has to be the glyphs the row **draws**, in every
    /// locale — including blocks built before a `/lang` switch, whose row is
    /// painted in the new language while the block itself is not rebuilt.
    ///
    /// The other collapsed-hint tests ask the cell for hit geometry; this one
    /// ties that frame-scoped hit to the rendered buffer the user clicks.
    #[test]
    fn collapsed_hint_click_window_matches_the_drawn_glyphs() {
        use crate::i18n::Language;
        use crate::render::test_harness::render_main_area_terminal;
        use agent_tui_kit::widgets::tool_widget::collapsed_action_text;
        use unicode_width::UnicodeWidthStr;

        for lang in [Language::English, Language::Chinese] {
            for toggled_after_build in [false, true] {
                // Either the app is already in `lang` when the command finishes,
                // or it finishes in the other language and `/lang` flips after —
                // a toggle repaints rows, it does not rebuild them.
                let mut app = if toggled_after_build {
                    let other = if lang == Language::English {
                        Language::Chinese
                    } else {
                        Language::English
                    };
                    let mut app = app_with_collapsed_command(other);
                    app.toggle_language();
                    app
                } else {
                    app_with_collapsed_command(lang)
                };
                assert_eq!(app.language, lang, "{lang:?}");

                let action = collapsed_action_text(&app.msgs());
                let width = UnicodeWidthStr::width(action.as_str()) as u16;
                let terminal = render_main_area_terminal(&mut app, 100, 20);
                let buf = terminal.backend().buffer().clone();
                // The probe stops at the opening bracket plus the glyph:
                // `glyph_origin` matches runs with whitespace dropped, so a
                // needle spanning the label's space could never match. Bracket
                // and glyph are the same in every locale, so one probe serves
                // both languages — the width above still comes from the whole
                // drawn label.
                let (start, row) = glyph_origin(&buf, "[󰜼");
                let end = start + width;
                let ctx = format!("{lang:?} (toggled after build: {toggled_after_build})");
                // Pin the other edge against the frame too: `width` is the
                // measured one, so only this ties the *drawn* tail to it.
                assert_eq!(
                    buf[(end - 1, row)].symbol(),
                    "]",
                    "{ctx}: the hit range must end on the drawn button's last glyph"
                );

                assert!(
                    double_click_opens(&mut app, start, row),
                    "{ctx}: the hint's first glyph must open the popup"
                );
                assert!(
                    double_click_opens(&mut app, end - 1, row),
                    "{ctx}: the hint's last glyph must open the popup"
                );
                assert!(
                    !double_click_opens(&mut app, end, row),
                    "{ctx}: the blank column after the hint must stay inert"
                );
                assert!(
                    !double_click_opens(&mut app, start - 1, row),
                    "{ctx}: the meta text before the hint must stay inert"
                );
            }
        }
    }

    /// A finished command collapses its output card, so the meta row's
    /// `[󰜼 Open]` button is the only thing left to click.
    #[test]
    fn double_click_collapsed_command_hint_opens_diff_popup() {
        let mut app = make_app();
        app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
            "run",
            "bash",
            "b1",
            HashMap::from([("command".to_string(), "echo hi".to_string())]),
        )));
        app.handle_agent_update(StepCall::new(0, "b1", "bash", "echo hi").started());
        app.handle_agent_update(
            StepCall::new(0, "b1", "bash", "echo hi")
                .detail("hi\n")
                .finished(),
        );

        let phys_idx = app.tools_mut().blocks.last().unwrap().phys_idx;
        // The collapsed block is exactly the two header rows, and its one target
        // is the hint at the end of the meta row.
        let msgs = app.msgs();
        let block = app.tools().blocks.last().unwrap();
        assert_eq!(block.output.visual_rows(false), TOOL_HEADER_ROWS);
        let hint = collapsed_hint_rect(&app, phys_idx);
        let meta = block.output.meta_text(&msgs).expect("meta row");
        assert!(meta.ends_with("[󰜼 Open]"), "{meta}");
        assert_eq!(
            hint.width as usize,
            unicode_width::UnicodeWidthStr::width("[󰜼 Open]"),
            "the target is the button's glyphs alone: {hint:?}"
        );

        app.mouse.click_count = 1;
        handle_tool_block_click(&mut app, 0, phys_idx, TOOL_META_ROW, hint.x as usize);
        assert!(app.tools_mut().popup.is_none());

        app.mouse.click_count = 2;
        app.mouse.last_click_tool = Some(0);
        handle_tool_block_click(
            &mut app,
            0,
            phys_idx,
            TOOL_META_ROW,
            hint.right().saturating_sub(1) as usize,
        );
        let popup = app
            .tools_mut()
            .popup
            .as_ref()
            .expect("collapsed output popup");
        assert!(
            popup
                .inline_content
                .as_deref()
                .unwrap_or_default()
                .contains("hi"),
            "popup must carry the hidden output"
        );

        // Left of the hint — the success mark, the duration, the line count — is
        // part of the same row but not part of the gesture.
        app.close_overlay_popup();
        handle_tool_block_click(
            &mut app,
            0,
            phys_idx,
            TOOL_META_ROW,
            hint.x.saturating_sub(1) as usize,
        );
        assert!(
            app.tools_mut().popup.is_none(),
            "the meta row's earlier text must stay inert"
        );

        // Neither is the parameter row above, at the very columns of the hint.
        handle_tool_block_click(
            &mut app,
            0,
            phys_idx,
            0,
            hint.right().saturating_sub(1) as usize,
        );
        assert!(
            app.tools_mut().popup.is_none(),
            "the parameter row must stay inert"
        );
    }

    /// The trigger is the `[󰜼 Open]` button alone — not the row it sits in, and
    /// not the parameter row the command is written on.
    #[test]
    fn collapsed_command_ignores_clicks_off_the_hint() {
        let long_command = "cd /home/rg/Projects/tact && no_proxy=127.0.0.1,localhost \
                            cargo test --workspace 2>&1 | tail -20";
        let mut app = make_app();
        app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
            "run",
            "bash",
            "b1",
            HashMap::from([("command".to_string(), long_command.to_string())]),
        )));
        app.handle_agent_update(StepCall::new(0, "b1", "bash", long_command).started());
        app.handle_agent_update(
            StepCall::new(0, "b1", "bash", long_command)
                .detail("done\n")
                .finished(),
        );

        let phys_idx = app.tools_mut().blocks.last().unwrap().phys_idx;
        let block = app.tools().blocks.last().unwrap();
        let hint = collapsed_hint_rect(&app, phys_idx);
        assert!(
            block.output.title_raw.len() as u16 > hint.x,
            "the report's case: the command outruns the hint's columns"
        );

        app.mouse.click_count = 2;
        app.mouse.last_click_tool = Some(0);

        // The command is long, so the title row still has text at the columns the
        // hint occupies — and clicking there must do nothing.
        handle_tool_block_click(&mut app, 0, phys_idx, 0, (hint.x + 1) as usize);
        assert!(
            app.tools_mut().popup.is_none(),
            "the parameter row must not act, however long the command is"
        );

        // The meta row's own text — success mark, duration, line count — is inert
        // even though the row extends all the way to the hint.
        handle_tool_block_click(
            &mut app,
            0,
            phys_idx,
            TOOL_META_ROW,
            hint.x.saturating_sub(1) as usize,
        );
        assert!(
            app.tools_mut().popup.is_none(),
            "the text left of the hint is inert"
        );
        handle_tool_block_click(&mut app, 0, phys_idx, TOOL_META_ROW, 0);
        assert!(
            app.tools_mut().popup.is_none(),
            "the indent gutter is inert"
        );
        handle_tool_block_click(&mut app, 0, phys_idx, TOOL_META_ROW, hint.right() as usize);
        assert!(app.tools_mut().popup.is_none(), "past the hint");

        // And the hint itself still opens the output.
        handle_tool_block_click(&mut app, 0, phys_idx, TOOL_META_ROW, hint.x as usize);
        assert!(app.tools_mut().popup.is_some(), "the hint opens the output");
    }

    /// A finished edit collapses exactly like a command: two header rows, the
    /// hint as the only target, with the diff available through legacy double-click.
    #[test]
    fn double_click_collapsed_edit_hint_opens_diff_popup() {
        let mut app = make_app();
        app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
            "patch",
            "edit_file",
            "e1",
            HashMap::from([
                ("path".to_string(), "src/lib.rs".to_string()),
                ("old_text".to_string(), "fn old()".to_string()),
                ("new_text".to_string(), "fn new()".to_string()),
            ]),
        )));
        app.handle_agent_update(StepCall::new(0, "e1", "edit_file", "src/lib.rs").started());
        app.handle_agent_update(
            StepCall::new(0, "e1", "edit_file", "src/lib.rs")
                .message("edited")
                .detail("- fn old()\n+ fn new()")
                .finished(),
        );

        let phys_idx = app.tools_mut().blocks.last().unwrap().phys_idx;
        let block = app.tools().blocks.last().unwrap();
        assert!(block.output.layout.detail_collapsed);
        assert_eq!(block.output.visual_rows(false), TOOL_HEADER_ROWS);
        let hint = collapsed_hint_rect(&app, phys_idx);

        app.mouse.click_count = 2;
        app.mouse.last_click_tool = Some(0);
        handle_tool_block_click(&mut app, 0, phys_idx, TOOL_META_ROW, hint.x as usize);
        let popup = app.tools_mut().popup.as_ref().expect("edit diff popup");
        assert!(popup.is_diff, "the edit popup is the git diff");
        assert_eq!(popup.title, "src/lib.rs");

        // As for a command, the parameter row stays inert.
        app.close_overlay_popup();
        handle_tool_block_click(&mut app, 0, phys_idx, 0, hint.x as usize);
        assert!(app.tools_mut().popup.is_none());
    }

    /// A finished read collapses exactly like a command: two header rows, the
    /// hint as the only target, with the body available through legacy double-click.
    #[test]
    fn double_click_collapsed_read_hint_opens_diff_popup() {
        let mut app = make_app();
        app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
            "read",
            "read_file",
            "r1",
            HashMap::from([("path".to_string(), "src/lib.rs".to_string())]),
        )));
        app.handle_agent_update(StepCall::new(0, "r1", "read_file", "src/lib.rs").started());
        app.handle_agent_update(
            StepCall::new(0, "r1", "read_file", "src/lib.rs")
                .detail("fn main() {}\nfn helper() {}")
                .finished(),
        );

        let phys_idx = app.tools_mut().blocks.last().unwrap().phys_idx;
        let block = app.tools().blocks.last().unwrap();
        assert!(block.output.layout.detail_collapsed);
        assert_eq!(block.output.visual_rows(false), TOOL_HEADER_ROWS);
        let hint = collapsed_hint_rect(&app, phys_idx);

        app.mouse.click_count = 2;
        app.mouse.last_click_tool = Some(0);
        handle_tool_block_click(&mut app, 0, phys_idx, TOOL_META_ROW, hint.x as usize);
        let popup = app.tools_mut().popup.as_ref().expect("read body popup");
        assert!(!popup.is_diff, "a read body is not a diff");
        assert_eq!(popup.title, "src/lib.rs");
        assert_eq!(
            popup.inline_content.as_deref(),
            Some("fn main() {}\nfn helper() {}")
        );

        // As for a command, the parameter row stays inert.
        app.close_overlay_popup();
        handle_tool_block_click(&mut app, 0, phys_idx, 0, hint.x as usize);
        assert!(app.tools_mut().popup.is_none());
    }

    /// A kind that draws no card (here a `Task`) used to lose its result
    /// entirely — no card, no popup, no click target. A multi-line result now
    /// collapses, so the hint opens it.
    #[test]
    fn double_click_cardless_tool_hint_opens_result_popup() {
        let mut app = make_app();
        let task_presentation = || ToolPresentationInfo {
            visual_kind: tact_protocol::ToolVisualKind::Task,
            display_name: "📋 Task".into(),
            ..ToolPresentationInfo::generic("task_list")
        };
        app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
            "list tasks",
            "task_list",
            "t1",
            HashMap::<String, String>::new(),
        )));
        app.handle_agent_update(
            StepCall::new(0, "t1", "task_list", String::new())
                .presentation(task_presentation())
                .started(),
        );
        app.handle_agent_update(
            StepCall::new(0, "t1", "task_list", String::new())
                .no_arg_full()
                .message("2 tasks")
                .detail("[1] pending  wire the parser\n[2] in_progress  run the suite")
                .presentation(task_presentation())
                .finished(),
        );

        let phys_idx = app.tools_mut().blocks.last().unwrap().phys_idx;
        let block = app.tools().blocks.last().unwrap();
        assert!(block.output.layout.detail_collapsed);
        assert_eq!(block.output.visual_rows(false), TOOL_HEADER_ROWS);
        let hint = collapsed_hint_rect(&app, phys_idx);

        app.mouse.click_count = 2;
        app.mouse.last_click_tool = Some(0);
        handle_tool_block_click(&mut app, 0, phys_idx, TOOL_META_ROW, hint.x as usize);
        let popup = app.tools_mut().popup.as_ref().expect("result popup");
        assert!(!popup.is_diff);
        assert_eq!(
            popup.title, "task_list output",
            "a cardless tool is not headed by its bare name"
        );
        assert_eq!(
            popup.inline_content.as_deref(),
            Some("[1] pending  wire the parser\n[2] in_progress  run the suite")
        );

        // The parameter row stays inert, as for every other collapsed block.
        app.close_overlay_popup();
        handle_tool_block_click(&mut app, 0, phys_idx, 0, hint.x as usize);
        assert!(app.tools_mut().popup.is_none());
    }

    /// A tool that still draws a card keeps its header rows out of the popup
    /// gesture: only the card's own footer opens it. A finished subagent is the
    /// one successful tool left that draws one (everything else collapses its
    /// card).
    #[test]
    fn double_click_subagent_header_does_not_open_diff_popup() {
        let mut app = make_app();
        app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
            "audit",
            "spawn_subagent",
            "s1",
            HashMap::from([("prompt".to_string(), "audit the repo".to_string())]),
        )));
        app.handle_agent_update(
            StepCall::new(0, "s1", "spawn_subagent", "audit the repo").started(),
        );
        app.handle_agent_update(
            StepCall::new(0, "s1", "spawn_subagent", "audit the repo")
                .message("done")
                .detail("child summary")
                .finished(),
        );

        let phys_idx = app.tools_mut().blocks.last().unwrap().phys_idx;
        assert!(
            app.tools_mut()
                .blocks
                .last()
                .unwrap()
                .output
                .layout
                .has_detail_card,
            "a subagent still renders a card"
        );
        app.mouse.click_count = 2;
        app.mouse.last_click_tool = Some(0);
        handle_tool_block_click(&mut app, 0, phys_idx, 0, 10);
        assert!(app.tools_mut().popup.is_none());
        handle_tool_block_click(&mut app, 0, phys_idx, TOOL_HEADER_ROWS - 1, 10);
        assert!(app.tools_mut().popup.is_none());
    }

    /// A subagent card follows the Thinking selection rule: the press only
    /// arms a drag (nothing is highlighted), and the second click selects the
    /// card's text. The view moved to the card footer, which the renderer
    /// registers as an open action.
    #[test]
    fn subagent_card_selects_on_double_click_not_on_press() {
        let mut app = make_app();
        app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
            "audit",
            "spawn_subagent",
            "s1",
            HashMap::from([("prompt".to_string(), "audit the repo".to_string())]),
        )));
        app.handle_agent_update(
            StepCall::new(0, "s1", "spawn_subagent", "audit the repo").started(),
        );
        app.handle_agent_update(
            StepCall::new(0, "s1", "spawn_subagent", "audit the repo")
                .message("done")
                .detail("child summary")
                .finished(),
        );

        let phys_idx = app.tools_mut().blocks.last().unwrap().phys_idx;

        app.mouse.click_count = 1;
        app.mouse.last_click_tool = None;
        handle_tool_block_click(&mut app, 0, phys_idx, TOOL_HEADER_ROWS, 4);
        let armed = app
            .mouse
            .card_selection
            .as_ref()
            .expect("press arms a drag");
        assert!(
            armed.selected_phys_indices.is_empty(),
            "a single press must leave no selection behind"
        );
        assert!(app.mouse.dragging_log);

        app.mouse.click_count = 2;
        app.mouse.last_click_tool = Some(0);
        handle_tool_block_click(&mut app, 0, phys_idx, TOOL_HEADER_ROWS, 4);
        let selected = app
            .mouse
            .card_selection
            .as_ref()
            .expect("double click selects");
        assert_eq!(selected.selected_phys_indices, vec![phys_idx]);
        assert!(
            !selected.selected_text().is_empty(),
            "the whole card text is selected"
        );
        assert!(
            !app.has_subagent_popup(),
            "a double click on the card text no longer opens the view"
        );
    }

    #[test]
    fn triple_click_selects_single_line() {
        let mut app = make_app();
        app.add_system_message("pick this line".into());

        handle_log_triple_click(&mut app, 0, false);

        let expected = Some(LogSelection::full_message(0, "pick this line".len()));
        assert_eq!(app.mouse.log_selection, expected);
        assert!(app.mouse.dragging_log);
    }

    #[test]
    fn triple_click_inside_code_fence_selects_whole_block() {
        let mut app = make_app();
        let (lines, raw) =
            crate::render::render_md::render_markdown_tui("```rust\nfn main() {}\n```", &app.theme);
        app.extend_msgs(
            lines,
            raw,
            crate::widgets::state::LogItemKind::SystemMarkdown,
        );

        let inside_line = (0..20)
            .find(|&logical| app.find_code_block_containing_logical(logical).is_some())
            .expect("logical line inside fenced code block");
        let (cb_start, cb_end) = app
            .find_code_block_containing_logical(inside_line)
            .expect("code block range");

        handle_log_triple_click(&mut app, inside_line, true);

        let start_phys = app.visible_message_index(cb_start).unwrap();
        let end_phys = app.visible_message_index(cb_end).unwrap();
        let expected = Some(LogSelection::new(
            TextPosition::new(start_phys, 0),
            TextPosition::new(end_phys, app.log.items[end_phys].raw.len()),
        ));
        assert_eq!(app.mouse.log_selection, expected);
        assert!(
            expected.as_ref().unwrap().end.phys_idx > expected.as_ref().unwrap().start.phys_idx
                || expected.as_ref().unwrap().end.byte_offset
                    > expected.as_ref().unwrap().start.byte_offset,
            "expected multi-line block selection"
        );
        assert!(app.mouse.dragging_log);
    }

    /// Set up a one-row log panel at (0,0) with a 40x10 click surface so
    /// `handle_mouse_event` clicks can resolve positions.
    fn app_with_clickable_log() -> App {
        let mut app = make_app();
        app.mouse.set_area(SurfaceId::Log, Rect::new(0, 0, 40, 10));
        app
    }

    #[test]
    fn double_click_selects_cjk_run() {
        let mut app = app_with_clickable_log();
        app.add_system_message("你好世界 hello".into());
        app.log_scroll.set_visual_starts(vec![0, 1]);

        handle_mouse_event(&mut app, mouse_down(1, 1));
        handle_mouse_event(&mut app, mouse_down(1, 1));

        let expected = Some(LogSelection::span(0, 0, "你好世界".len()));
        assert_eq!(app.mouse.log_selection, expected);
    }

    /// The Log panel's content area is taller than its viewport once a row is
    /// reserved (the live task-stats row sits on the last content row): a click
    /// on a reserved row must not resolve to a line hidden just below the
    /// viewport. One long message wraps over several visual rows, so row 4 is
    /// still inside a *valid* logical line — the viewport bound is what stops
    /// it.
    #[test]
    fn a_click_on_a_row_below_the_viewport_starts_no_selection() {
        let mut app = app_with_clickable_log();
        app.add_system_message("x".repeat(200));
        let _ = crate::render::test_harness::render_log_panel_text(&mut app, 40, 10);
        app.log_scroll.height = 4; // rows 1..=4 are the viewport; row 5 is reserved

        handle_mouse_event(&mut app, mouse_down(1, 3));
        assert!(
            app.mouse.log_selection.is_some(),
            "a row inside the viewport still selects"
        );

        handle_mouse_event(&mut app, mouse_down(1, 5));
        assert!(
            app.mouse.log_selection.is_none(),
            "a reserved row owns no log line"
        );
        assert!(!app.mouse.dragging_log);
    }

    /// With a pinned prompt header, the first log row is drawn one row lower —
    /// so a click there must resolve to the same line as it would without the
    /// header, and a click on the header itself must resolve to nothing.
    #[test]
    fn a_pinned_header_shifts_the_rows_a_click_resolves_to() {
        let mut app = app_with_clickable_log();
        app.add_system_message("first body row".into());
        app.log_scroll.set_visual_starts(vec![0, 1]);
        app.log_scroll.height = 4;

        // Without a header: row 1 is the first log row.
        handle_mouse_event(&mut app, mouse_down(1, 1));
        let without = app.mouse.log_selection;

        // With a one-row header reserved: the body now starts at row 2.
        app.mouse.clear_log_selection();
        app.log_scroll.pinned_top_inset = 1;

        handle_mouse_event(&mut app, mouse_down(1, 1));
        assert!(
            app.mouse.log_selection.is_none(),
            "the header row owns no log line, so a click there selects nothing"
        );
        assert!(!app.mouse.dragging_log, "and it starts no drag");

        handle_mouse_event(&mut app, mouse_down(1, 2));
        assert_eq!(
            app.mouse.log_selection, without,
            "the row after the header resolves to the line the header displaced"
        );
    }

    /// The header only exists while the panel can spare the row.
    #[test]
    fn a_short_panel_does_not_reserve_a_header_row() {
        let mut app = app_with_clickable_log();
        app.add_system_message("hello".into());
        // Too short: the body would lose the only row it has.
        let _ = crate::render::test_harness::render_log_panel_text(&mut app, 40, 4);
        assert_eq!(
            app.log_scroll.pinned_top_inset, 0,
            "a panel this short must spend its rows on the body"
        );
    }

    /// The `⎘` on a frozen stats row is centered with the row, and the click
    /// that lands on the glyph must still copy the turn — which means the pad
    /// the render baked into the line is subtracted on the way to the byte
    /// offset. The click is aimed at the *drawn* glyph, not at column 1.
    #[test]
    fn a_click_on_the_centered_stats_button_copies_the_turn() {
        let mut app = app_with_clickable_log();
        app.add_user_message("the turn".into());
        app.add_system_message("the answer".into());
        app.last_prompt_elapsed_secs = Some(5);
        app.add_task_stats_block();

        let terminal = crate::render::test_harness::render_log_panel_terminal(&mut app, 40, 10);
        let buffer = terminal.backend().buffer();
        let (x, y) = (1..39)
            .flat_map(|x| (1..9).map(move |y| (x, y)))
            .find(|&(x, y)| buffer[(x, y)].symbol() == "⎘")
            .expect("the ⎘ glyph on the frozen stats row");
        assert!(
            x > 1,
            "the row is centered, so the glyph is not at column 1"
        );

        handle_mouse_event(&mut app, mouse_down(x, y));
        assert!(
            app.copy_flash_at.is_some(),
            "a click on the centered ⎘ must copy the turn"
        );
    }

    /// The rest of a stats row is a HUD, not text: it takes no selection, since
    /// the overlay re-wraps `raw` and would draw the highlight where the baked
    /// centering pad is not.
    #[test]
    fn a_click_on_a_stats_row_body_starts_no_selection() {
        let mut app = app_with_clickable_log();
        app.add_user_message("the turn".into());
        app.add_system_message("the answer".into());
        app.last_prompt_elapsed_secs = Some(5);
        app.add_task_stats_block();

        let terminal = crate::render::test_harness::render_log_panel_terminal(&mut app, 40, 10);
        let buffer = terminal.backend().buffer();
        let (_, y) = (1..39)
            .flat_map(|x| (1..9).map(move |y| (x, y)))
            .find(|&(x, y)| buffer[(x, y)].symbol() == "⎘")
            .expect("the ⎘ glyph on the frozen stats row");

        // Well past the button glyphs, still on the row.
        handle_mouse_event(&mut app, mouse_down(30, y));
        assert!(
            app.mouse.log_selection.is_none(),
            "a stats row is a HUD: it takes no selection"
        );
        assert!(!app.mouse.dragging_log);
    }

    #[test]
    fn click_below_last_message_clears_selection() {
        let mut app = app_with_clickable_log();
        app.add_system_message("only row".into());
        app.log_scroll.set_visual_starts(vec![0, 1]);
        app.mouse.log_selection = Some(LogSelection::full_message(0, "only row".len()));

        // Row 5 is below the only message row.
        handle_mouse_event(&mut app, mouse_down(1, 5));

        assert!(app.mouse.log_selection.is_none());
        assert!(!app.mouse.dragging_log);
    }

    /// A press on a card only *arms* the drag: nothing is highlighted until the
    /// pointer actually moves, so a click that was meant for something else
    /// cannot leave a whole paragraph inverted behind it.
    #[test]
    fn click_on_markdown_row_arms_without_selecting_it() {
        let mut app = app_with_clickable_log();
        app.append_markdown("# Title\n");
        app.log_scroll.set_visual_starts(vec![0, 1]);

        handle_mouse_event(&mut app, mouse_down(1, 1));

        let selection = app.mouse.card_selection.as_ref().expect("drag anchor");
        assert!(app.mouse.dragging_log, "the drag is still armed");
        assert!(
            !selection.contains_phys(0),
            "one click must not highlight the card"
        );
        assert!(
            app.extract_card_selection()
                .is_none_or(|text| text.is_empty()),
            "one click must not put the card's text on the clipboard target"
        );

        // The drag that follows still selects it.
        handle_mouse_event(&mut app, mouse_drag(1, 1));
        assert_eq!(app.extract_card_selection().as_deref(), Some("# Title\n"));
    }

    /// The card is selected by the second click, which is what makes the
    /// gesture deliberate.
    #[test]
    fn double_click_on_markdown_row_selects_the_card() {
        let mut app = app_with_clickable_log();
        app.append_markdown("# Title\n");
        app.log_scroll.set_visual_starts(vec![0, 1]);

        handle_mouse_event(&mut app, mouse_down(1, 1));
        handle_mouse_event(&mut app, mouse_down(1, 1));

        assert_eq!(app.extract_card_selection().as_deref(), Some("# Title\n"));
    }

    /// The read-out popup takes a text selection like the thinking / tool
    /// popups: drag inside it to select, `y` to copy what is selected.
    #[test]
    fn drag_inside_a_readout_popup_selects_its_rendered_text() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use ratatui::style::Modifier;

        let mut app = make_app();
        app.open_markdown_popup(
            "Goal: review code".into(),
            "**ID:** `216ae6be`\n\nStatus: `running`\n".into(),
        );
        // One frame: the layout that produced the hit rows is the one the mouse
        // coordinates below are read off.
        let _ = crate::render::test_harness::render_main_area_terminal(&mut app, 100, 20);
        let first = app
            .mouse
            .popup_text_hit_rows
            .first()
            .cloned()
            .expect("the read-out popup publishes hit rows");

        let x = first.text_x + 4;
        handle_mouse_event(&mut app, mouse_down(x, first.screen_y));
        handle_mouse_event(&mut app, mouse_drag(x, first.screen_y + 1));

        let popup = app.system_prompt_popup.as_ref().expect("popup still open");
        let range = popup
            .selection
            .and_then(|selection| selection.normalized_non_empty(&popup.selection_text))
            .expect("a drag must leave a non-empty range");
        let selected = popup.selection_text[range].to_string();
        assert!(
            selected.contains("216ae6be"),
            "the selection covers the rendered text: {selected:?}"
        );
        assert!(
            !selected.contains('`'),
            "the copy buffer is the rendered text, not the Markdown source: {selected:?}"
        );

        // Drawn as a selection, not just stored: the anchor cell is inverted.
        let terminal = crate::render::test_harness::render_main_area_terminal(&mut app, 100, 20);
        let buf = terminal.backend().buffer().clone();
        assert!(
            buf[(x, first.screen_y)]
                .style()
                .add_modifier
                .contains(Modifier::REVERSED),
            "the selected glyphs are painted"
        );

        // `y` copies the selection — not the Markdown source the popup was
        // built from, which would be the answer with nothing selected.
        assert!(crate::handlers::handle_overlay_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)
        ));
        let copied = app
            .log
            .items
            .iter()
            .map(|item| item.raw.clone())
            .find(|raw| raw.contains("216ae6be") && !raw.contains("ID:"))
            .expect("a copy notice quoting the selection");
        assert!(
            !copied.contains("**ID:**"),
            "the source is not what `y` copies while something is selected: {copied:?}"
        );
    }

    /// A press inside a read-out popup (`/goal show`, `/stats`, `/background`,
    /// `/view-system-prompt`) must not reach the Log underneath it. It used to:
    /// such a click silently selected log text the reader never pointed at,
    /// because only the *text-selection* popups published a rect.
    #[test]
    fn click_inside_a_readout_popup_selects_nothing_behind_it() {
        let mut app = make_app();
        app.add_system_message("behind the popup".into());
        app.open_markdown_popup("Goal: review code".into(), "**ID:** `216ae6be`".into());

        // One frame: the popup's rect is recorded during the render pass and is
        // what the overlay ladder reads.
        let _ = crate::render::test_harness::render_app_text(&mut app, 80, 24);
        let area = app.mouse.area(SurfaceId::SystemPromptPopup);
        assert!(!area.is_empty(), "the read-out popup must publish its rect");

        handle_mouse_event(&mut app, mouse_down(area.x + 2, area.y + 2));

        assert!(app.mouse.log_selection.is_none(), "no log selection");
        assert!(app.mouse.card_selection.is_none(), "no card selection");
        assert!(!app.mouse.dragging_log);
        assert!(
            app.system_prompt_popup.is_some(),
            "a press inside the popup keeps it open"
        );
    }

    #[test]
    fn drag_into_markdown_row_selects_the_card_text() {
        let mut app = app_with_clickable_log();
        app.add_system_message("select me".into());
        app.append_markdown("# Card\n");
        app.log_scroll.set_visual_starts(vec![0, 1, 2]);

        handle_mouse_event(&mut app, mouse_down(1, 1));
        handle_mouse_event(&mut app, mouse_drag(1, 2));

        let selection = app.mouse.card_selection.expect("card selection started");
        assert_eq!(selection.selected_text(), "# Card\n");
    }

    #[test]
    fn drag_across_markdown_cards_selects_the_full_range() {
        let mut app = app_with_clickable_log();
        app.append_markdown("# One\n");
        app.add_system_message("ordinary log line".into());
        app.append_markdown("# Two\n");
        app.append_markdown("# Three\n");
        app.log_scroll.set_visual_starts(vec![0, 1, 2, 3, 4]);

        handle_mouse_event(&mut app, mouse_down(1, 1));
        handle_mouse_event(&mut app, mouse_drag(1, 4));

        let selection = app.mouse.card_selection.as_ref().expect("card range");
        assert_eq!(selection.selected_phys_indices, vec![0, 1, 2, 3]);
        assert_eq!(
            app.extract_card_selection().as_deref(),
            Some("# One\n\nordinary log line\n# Two\n\n# Three\n")
        );
        app.log_scroll.visual_top = 0;
        let terminal = crate::render::test_harness::render_log_panel_terminal(&mut app, 40, 10);
        let buf = terminal.backend().buffer();
        let (x, y) = glyph_origin(buf, "ordinary");
        assert!(
            buf[(x, y)]
                .modifier
                .contains(ratatui::style::Modifier::REVERSED),
            "ordinary rows inside a card drag range should be highlighted"
        );
    }

    #[test]
    fn drag_across_markdown_cards_supports_reverse_direction() {
        let mut app = app_with_clickable_log();
        app.append_markdown("# One\n");
        app.append_markdown("# Two\n");
        app.append_markdown("# Three\n");
        app.log_scroll.set_visual_starts(vec![0, 1, 2, 3]);

        handle_mouse_event(&mut app, mouse_down(1, 3));
        handle_mouse_event(&mut app, mouse_drag(1, 1));

        let selection = app.mouse.card_selection.as_ref().expect("card range");
        assert_eq!(selection.selected_phys_indices, vec![0, 1, 2]);
        assert_eq!(
            app.extract_card_selection().as_deref(),
            Some("# One\n\n# Two\n\n# Three\n")
        );
    }

    #[test]
    fn click_outside_log_clears_selection() {
        let mut app = app_with_clickable_log();
        app.add_system_message("row".into());
        app.mouse.log_selection = Some(LogSelection::full_message(0, 3));

        handle_mouse_event(&mut app, mouse_down(1, 20));

        assert!(app.mouse.log_selection.is_none());
    }

    #[test]
    fn task_stats_copy_only_triggers_inside_button() {
        let mut app = app_with_clickable_log();
        app.add_system_message("first answer".into());
        app.add_system_message("second answer".into());
        app.last_prompt_elapsed_secs = Some(5);
        app.add_task_stats_block();
        app.log_scroll.set_visual_starts(vec![0, 1, 2, 3]);

        // Stats row is logical 2 (visual row 2 → mouse row 3). Raw row is
        // `⎘  Task stats:⏱ 00:05`, drawn with this kind's 3-column indent plus
        // the centering pad the row carries, so the icon glyph itself is mouse
        // column 4 + pad and the button's byte range is the icon alone
        // (bytes 0..3). A successful copy appends a notice row.
        let raw = app.log.items.last().expect("stats row").raw.clone();
        let pad = agent_tui_kit::render::stats_line::stats_row_pad(
            app.mouse.area(SurfaceId::Log).width as usize - 2,
            3,
            unicode_width::UnicodeWidthStr::width(raw.as_str()),
        );
        let icon_col = 4 + pad;
        let before = app.log.items.len();
        // One column past the glyph is the separator gap, outside the range.
        handle_mouse_event(&mut app, mouse_down(icon_col + 1, 3));
        assert_eq!(
            app.log.items.len(),
            before,
            "the gap after the icon is not the button"
        );
        handle_mouse_event(&mut app, mouse_down(icon_col, 3));
        assert!(
            app.log.items.len() > before,
            "clicking the copy icon should copy this turn"
        );
        let last = app.log.items.last().expect("copy notice");
        assert!(
            last.raw.contains("已复制") || last.raw.contains("Copied"),
            "expected a copy notice, got: {:?}",
            last
        );
    }

    /// The hint and `esc` are the same action, so the click has to land too.
    #[test]
    fn clicking_the_back_to_bottom_hint_returns_to_the_tail() {
        let mut app = app_with_clickable_log();
        app.add_system_message("row".into());
        app.scroll_log_to_top();
        assert!(!app.is_log_pinned_to_bottom(), "fixture: scrolled away");
        app.set_scroll_back_area(Rect::new(60, 0, 20, 1));

        handle_mouse_event(&mut app, mouse_down(65, 0));

        assert!(
            app.is_log_pinned_to_bottom(),
            "a click on the hint returns to the tail"
        );
    }

    /// …and a click anywhere else is not that action. The area is empty
    /// whenever the hint is not drawn, which is what keeps this honest.
    #[test]
    fn a_click_outside_the_hint_does_not_move_the_viewport() {
        let mut app = app_with_clickable_log();
        app.add_system_message("row".into());
        app.scroll_log_to_top();
        app.set_scroll_back_area(Rect::new(60, 0, 20, 1));

        handle_mouse_event(&mut app, mouse_down(30, 0));

        assert!(
            !app.is_log_pinned_to_bottom(),
            "only the hint returns to the tail"
        );
    }

    #[test]
    fn task_stats_body_click_does_not_copy() {
        let mut app = app_with_clickable_log();
        app.add_system_message("first answer".into());
        app.add_system_message("second answer".into());
        app.last_prompt_elapsed_secs = Some(5);
        app.add_task_stats_block();
        app.log_scroll.set_visual_starts(vec![0, 1, 2, 3]);

        // Column 15 maps into the "Task stats:" body — outside the button
        // range (bytes 0..3), so no copy notice may be appended.
        let before = app.log.items.len();
        handle_mouse_event(&mut app, mouse_down(15, 3));
        assert_eq!(
            app.log.items.len(),
            before,
            "clicking the stats body must not copy"
        );
    }
}
