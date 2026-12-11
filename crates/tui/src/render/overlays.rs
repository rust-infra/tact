//! The overlay layer: one dispatch, one hit-area contract.
//!
//! Six overlays used to be six wrapper modules of 10–34 lines each, every one of
//! them repeating the same three steps — build a `RenderCtx`, call the kit
//! renderer, record the returned surface on `MouseState` — with the small
//! differences (a prepare phase, a selection write-back) buried in the
//! repetition. The differences are the only real content, so they are stated
//! once each below, and the repetition is gone.
//!
//! [`OverlayHost`] is the one place that knows:
//!
//! - **what** is drawn on top (`OverlayPopup`, from `surface.rs`),
//! - **where** its hit rects go (the `SurfaceId` it maps to), and
//! - **what has to run before it paints** (a lazy diff load, a width-keyed
//!   re-render).
//!
//! The main-area surfaces (`History`, `Help`, `Trajectory`) are here too: they
//! are not overlays, but they are the other half of the same "which surface
//! owns the main area" question, and splitting them across three more wrapper
//! files is what produced the four-flag bug `MainSurface` fixed.

use ratatui::{Frame, layout::Rect};

use agent_tui_kit::render::ctx::RenderCtx;
use agent_tui_kit::render::popups::PopupMouseSurface;

use crate::widgets::state::{App, MainSurface, OverlayPopup, SurfaceId, render_task_dag_lines};

/// Render whichever surface owns the main area.
///
/// `Log` returns without drawing: the caller owns the conversation's layout
/// (the sticky-host split), and the overlays below paint on top of it.
pub(crate) fn render_main_surface(frame: &mut Frame, area: Rect, app: &mut App) {
    match app.main_surface() {
        MainSurface::History => render_history(frame, area, app),
        MainSurface::Help => render_help(frame, area, app),
        MainSurface::Trajectory => render_trajectory(frame, area, app),
        MainSurface::Subagent => {
            super::popups::subagent_popup::render_subagent_view(frame, area, app);
        }
        MainSurface::Log => {}
    }
}

/// Render the overlay layer on top of the main area.
pub(crate) fn render_overlays(frame: &mut Frame, area: Rect, app: &mut App) {
    let Some(overlay) = app.overlay_popup() else {
        return;
    };
    match overlay {
        OverlayPopup::Thinking => {
            let mut surface = with_ctx(app, frame, area, |frame, area, ctx| {
                agent_tui_kit::render::popups::thinking_popup::render_thinking_popup(
                    frame, area, ctx,
                )
            });
            // Render-time write-back: the layout decides where the rendered
            // lines end, so the copy buffer can only be built here. Taken before
            // the surface is consumed so the hit rows move, not clone.
            let selection_text = surface.thinking_selection_text.take();
            record_text_surface(app, SurfaceId::ThinkingPopup, surface);
            if let Some(text) = selection_text
                && let Some(popup) = app.thinking_mut().popup.as_mut()
            {
                popup.selection_text = text;
            }
        }
        OverlayPopup::Diff => {
            // The lazy content load (git diff / file read, a side effect) runs
            // here; the pure render reads the cache it filled.
            let theme = app.theme;
            if let Some(popup) = app.tools_mut().popup.as_mut() {
                agent_tui_kit::render::popups::diff_popup::prepare_diff_popup(popup, &theme);
            }
            let surface = with_ctx(app, frame, area, |frame, area, ctx| {
                agent_tui_kit::render::popups::diff_popup::render_diff_popup(frame, area, ctx)
            });
            record_text_surface(app, SurfaceId::DiffPopup, surface);
        }
        OverlayPopup::ReadOut => {
            let mut surface = with_ctx(app, frame, area, |frame, area, ctx| {
                agent_tui_kit::render::popups::system_prompt_popup::render_system_prompt_popup(
                    frame, area, ctx,
                )
            });
            let selection_text = surface.system_prompt_selection_text.take();
            record_text_surface(app, SurfaceId::SystemPromptPopup, surface);
            if let Some(text) = selection_text
                && let Some(popup) = app.system_prompt_popup.as_mut()
            {
                popup.selection_text = text;
            }
        }
        OverlayPopup::Code => {
            let surface = with_ctx(app, frame, area, |frame, area, ctx| {
                agent_tui_kit::render::popups::code_popup::render_code_popup(frame, area, ctx)
            });
            record_area(app, SurfaceId::CodePopup, &surface);
        }
        OverlayPopup::Mermaid => {
            let surface = with_ctx(app, frame, area, |frame, area, ctx| {
                agent_tui_kit::render::popups::mermaid_popup::render_mermaid_popup(frame, area, ctx)
            });
            record_area(app, SurfaceId::MermaidPopup, &surface);
        }
        OverlayPopup::TaskDag => {
            prepare_task_dag(area, app);
            let surface = with_ctx(app, frame, area, |frame, area, ctx| {
                agent_tui_kit::render::popups::task_dag_popup::render_task_dag_popup(
                    frame, area, ctx,
                )
            });
            record_area(app, SurfaceId::TaskDagPopup, &surface);
        }
    }
}

// ---- main-area surfaces ------------------------------------------------

/// Task-input history (`Ctrl+H`, `/history`).
fn render_history(frame: &mut Frame, area: Rect, app: &mut App) {
    let ctx = app.render_ctx();
    agent_tui_kit::render::popups::history::render_history_panel(frame, area, &ctx);
}

/// The key map (`Ctrl+?`, `/help`).
///
/// The voice keybind is the one thing the widget cannot know: it is parsed from
/// the user's config, so the label is built here and passed in.
fn render_help(frame: &mut Frame, area: Rect, app: &mut App) {
    let msgs = app.msgs();
    let theme = app.theme;
    let voice_label: Option<String> =
        app.voice_parsed_keybind
            .as_ref()
            .map(|(_, code)| match code {
                crossterm::event::KeyCode::Char(c) => format!("Ctrl+{}", c.to_uppercase()),
                other => format!("{other:?}"),
            });
    let widget =
        agent_tui_kit::widgets::help_widget::HelpWidget::new(&msgs, &theme, voice_label.as_deref());
    frame.render_widget(widget, area);
}

/// The run's ledger (`/trajectory`).
///
/// The page takes the whole main area (three rows of overview plus a ledger need
/// the height, and a popup's `Clear` would hide the log the reader may want to
/// cross-reference), so it records its own rect: the wheel is routed by it and
/// the page reads its own height from it — one rect, not two.
fn render_trajectory(frame: &mut Frame, area: Rect, app: &mut App) {
    app.mouse.set_area(SurfaceId::TrajectoryPage, area);
    let log = app.trajectory_log();
    let state = app.trajectory_page_state();
    let theme = app.theme;
    agent_tui_kit::render::trajectory::render_trajectory_page(
        area,
        frame.buffer_mut(),
        log,
        state,
        &theme,
    );
}

// ---- prepare + record --------------------------------------------------

/// Re-render the task DAG when the popup's body width changed.
///
/// The Mermaid layout depends on the width, so a cache built for another width
/// is stale. Done in the prepare phase because only the app knows the width the
/// chrome will leave.
fn prepare_task_dag(area: Rect, app: &mut App) {
    let body =
        agent_tui_kit::render::popups::scrollable_popup::ScrollableTextPopup::body_area(area);
    let width = body.width as usize;
    if app
        .task_dag_popup
        .as_ref()
        .is_some_and(|popup| popup.render_width != width)
    {
        let (source, lines) = render_task_dag_lines(&app.task_panel().snapshot, &app.theme, width);
        if let Some(popup) = app.task_dag_popup.as_mut() {
            popup.lines = lines;
            popup.mermaid_source = source;
            popup.render_width = width;
        }
    }
}

/// Build the frame's `RenderCtx` and hand it to a kit renderer.
fn with_ctx(
    app: &App,
    frame: &mut Frame,
    area: Rect,
    render: impl FnOnce(&mut Frame, Rect, &RenderCtx<'_>) -> PopupMouseSurface,
) -> PopupMouseSurface {
    let ctx = app.render_ctx();
    render(frame, area, &ctx)
}

/// Record a popup's own rect.
///
/// The emptiness guard is not decoration: a kit renderer that drew nothing (its
/// popup is closed, or its content is not ready) returns a default surface, and
/// recording that would leave a zero-size surface — harmless for the hit test,
/// but it would silently clobber a rect another renderer recorded this frame.
fn record_area(app: &mut App, id: SurfaceId, surface: &PopupMouseSurface) {
    if !surface.popup_area.is_empty() {
        app.mouse.set_area(id, surface.popup_area);
    }
}

/// Record a text popup's rect *and* its selectable body.
///
/// Thinking / diff / read-out share one text-selection slot in `MouseState`
/// because only one of them is ever open — so all three must write the same two
/// fields, and writing them here is what keeps the trio in step.
fn record_text_surface(app: &mut App, id: SurfaceId, surface: PopupMouseSurface) {
    if !surface.popup_area.is_empty() {
        app.mouse.set_area(id, surface.popup_area);
        app.mouse.popup_text_body_area = surface.body_area;
        app.mouse.popup_text_hit_rows = surface.hit_rows;
    }
}

/// Language label for a diff popup, from the path it is showing.
pub(crate) fn popup_lang_for_path(path: &str) -> String {
    agent_tui_kit::render::popups::diff_popup::lang_from_path(path)
}
