//! Which surface owns the main area, and which overlay sits on top of it.
//!
//! Two closed sets, one authority each, because both used to be decided by
//! *ordering* rather than by a value:
//!
//! - the main area had four independent booleans (`show_history`, `show_help`,
//!   `show_subagent_view`, `show_trajectory`), and `render_main_area` answered
//!   "which one" with a chain of early returns. Every opener had to remember to
//!   clear the other three, and one did not: `open_subagent_popup_by_id` left
//!   `show_trajectory` set, so the trajectory page kept the area and the child's
//!   transcript never appeared.
//! - the overlay layer had six `Option<_>` fields spread across three structs,
//!   and five dispatch chains (`has_overlay_popup`, `overlay_scroll_mut`,
//!   `close_overlay_popup`, `close_overlay_on_outside_click`,
//!   `copy_overlay_popup`) each re-derived "which one is on top" with its own
//!   `if/else`. Adding a seventh overlay meant editing all five, and the close
//!   path had already drifted: it skipped the surface's hit area and the text
//!   selection cleanup for two of the six.
//!
//! The storage stays where the renderers read it (a popup's state belongs with
//! its panel, and `RenderCtx` borrows each one separately). What is centralized
//! is the *identity*: [`OverlayPopup`] is a value naming which overlay is
//! showing, and every shared operation matches on it once.

use crate::widgets::state::{App, InputMode, SurfaceId};

/// The one surface that owns the main area.
///
/// A value, not four flags: opening one is an assignment, so it cannot leave
/// another set. `Log` is the conversation; the rest replace it entirely.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum MainSurface {
    /// The scrolling conversation (with the sticky host under it).
    #[default]
    Log,
    /// Task-input history (`Ctrl+H`, `/history`).
    History,
    /// The key map (`Ctrl+?`, `/help`).
    Help,
    /// A subagent's full transcript (`active_subagent_popup` names the child).
    Subagent,
    /// The run's ledger (`/trajectory`).
    Trajectory,
}

impl MainSurface {
    /// Whether this surface is a reading surface whose keys belong to it alone.
    ///
    /// `History` and `Help` scroll through the log's own keymap; the other two
    /// take the keyboard, so `handle_normal_mode` must not fall through to the
    /// log's bindings.
    pub(crate) fn owns_keyboard(self) -> bool {
        matches!(self, Self::Subagent | Self::Trajectory)
    }
}

/// Which overlay owns the popup layer.
///
/// The identity is stored on `App`; the typed payload stays with the domain
/// state that produces it. This enum is the router every shared operation uses,
/// so multiple stale payloads cannot compete by field ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverlayPopup {
    Thinking,
    Diff,
    Code,
    Mermaid,
    TaskDag,
    /// The generic Markdown read-out (`/stats`, `/goal show`, the system prompt).
    ReadOut,
}

impl OverlayPopup {
    /// The mouse surface this overlay occupies, if the render pass recorded one.
    fn surface(self) -> SurfaceId {
        match self {
            Self::Thinking => SurfaceId::ThinkingPopup,
            Self::Diff => SurfaceId::DiffPopup,
            Self::Code => SurfaceId::CodePopup,
            Self::Mermaid => SurfaceId::MermaidPopup,
            Self::TaskDag => SurfaceId::TaskDagPopup,
            Self::ReadOut => SurfaceId::SystemPromptPopup,
        }
    }
}

impl App {
    /// The surface that owns the main area right now.
    pub(crate) fn main_surface(&self) -> MainSurface {
        self.surface
    }

    /// Switch surfaces, doing everything a switch has to do.
    ///
    /// The one place: the old flags each had their own opener, and the ones
    /// that forgot a counterpart either left two surfaces "open" or left a
    /// reading surface's keyboard mode behind.
    pub(crate) fn set_main_surface(&mut self, surface: MainSurface) {
        if self.surface == surface {
            return;
        }
        let leaving = std::mem::replace(&mut self.surface, surface);
        // Every reading surface records a hit rect; a closed one must not keep
        // it, or the wheel routes to a surface that is no longer drawn.
        match leaving {
            MainSurface::Trajectory => {
                self.trajectory_page.filter_editing = false;
                self.mouse.clear_area(SurfaceId::TrajectoryPage);
            }
            MainSurface::Subagent => self.close_subagent_view(),
            MainSurface::History | MainSurface::Help | MainSurface::Log => {}
        }
        if surface.owns_keyboard() {
            // A reading surface dispatches `j`/`k`/`g`/`G` from the Normal
            // handler; a session starts in Insert, where those letters type into
            // the input box and `Esc` is consumed by the surface itself. Taking
            // the keyboard on open is what makes its keymap reachable at all.
            self.input_mode = InputMode::Normal;
        } else if leaving.owns_keyboard() {
            self.input_mode = InputMode::Insert;
        }
        self.dirty = true;
    }

    /// Used by `test_support` to answer "which page is showing" for the
    /// integration tests; production code matches on [`Self::main_surface`].
    #[cfg(any(test, feature = "test-support"))]
    pub fn on_help(&self) -> bool {
        self.surface == MainSurface::Help
    }

    /// Used by `test_support` to answer "which page is showing" for the
    /// integration tests; production code matches on [`Self::main_surface`].
    #[cfg(any(test, feature = "test-support"))]
    pub fn on_history(&self) -> bool {
        self.surface == MainSurface::History
    }

    pub(crate) fn on_subagent_view(&self) -> bool {
        self.surface == MainSurface::Subagent
    }

    pub(crate) fn on_trajectory_page(&self) -> bool {
        self.surface == MainSurface::Trajectory
    }

    /// Toggle a non-reading page (`History` / `Help`), closing the other.
    pub(crate) fn toggle_page(&mut self, page: MainSurface) {
        let next = if self.surface == page {
            MainSurface::Log
        } else {
            page
        };
        self.set_main_surface(next);
    }

    /// Which overlay owns the popup layer. The active value is stored, not
    /// re-derived from the payload Options, so a stale popup cannot silently
    /// become visible again after another overlay closes.
    pub(crate) fn overlay_popup(&self) -> Option<OverlayPopup> {
        self.overlay_owner
    }

    /// Activate one overlay and clear every other payload and pointer surface.
    ///
    /// The popup data remains beside the domain that produces it, but only this
    /// router decides which one may be shown or receive overlay input.
    pub(crate) fn activate_overlay(&mut self, overlay: OverlayPopup) {
        for candidate in [
            OverlayPopup::Thinking,
            OverlayPopup::Diff,
            OverlayPopup::Code,
            OverlayPopup::Mermaid,
            OverlayPopup::TaskDag,
            OverlayPopup::ReadOut,
        ] {
            if candidate != overlay {
                self.clear_overlay_payload(candidate);
                self.clear_overlay_pointer_state(candidate);
            }
        }
        // A reopened overlay may have a different size/content, so its old
        // frame rectangles and text-selection rows are not reusable either.
        self.clear_overlay_pointer_state(overlay);
        self.overlay_owner = Some(overlay);
    }

    fn clear_overlay_payload(&mut self, overlay: OverlayPopup) {
        match overlay {
            OverlayPopup::Thinking => self.thinking_mut().popup = None,
            OverlayPopup::Diff => self.tools_mut().popup = None,
            OverlayPopup::Code => self.code_popup = None,
            OverlayPopup::Mermaid => self.mermaid_popup = None,
            OverlayPopup::TaskDag => self.task_dag_popup = None,
            OverlayPopup::ReadOut => self.system_prompt_popup = None,
        }
    }

    pub(crate) fn has_overlay_popup(&self) -> bool {
        self.overlay_popup().is_some()
    }

    /// Reset the pointer state every overlay shares, so closing one cannot
    /// leave another's hit rows or drag origin behind.
    ///
    /// This is the cleanup [`Self::close_overlay_popup`] used to skip for two of
    /// the six fields.
    fn clear_overlay_pointer_state(&mut self, overlay: OverlayPopup) {
        self.mouse.clear_area(overlay.surface());
        self.mouse.popup_text_body_area = ratatui::layout::Rect::default();
        self.mouse.popup_text_hit_rows.clear();
        self.mouse.popup_text_drag_origin = None;
    }

    /// Close whichever overlay is on top.
    pub(crate) fn close_overlay_popup(&mut self) {
        let Some(overlay) = self.overlay_owner.take() else {
            return;
        };
        self.clear_overlay_payload(overlay);
        self.clear_overlay_pointer_state(overlay);
        self.dirty = true;
    }

    /// Scroll the top overlay by one row.
    pub(crate) fn overlay_popup_scroll_up(&mut self) {
        if let Some(scroll) = self.overlay_scroll_mut() {
            *scroll = scroll.saturating_sub(1);
        }
    }

    pub(crate) fn overlay_popup_scroll_down(&mut self) {
        if let Some(scroll) = self.overlay_scroll_mut() {
            *scroll = scroll.saturating_add(1);
        }
    }

    /// The scroll offset of the top overlay.
    ///
    /// `TaskDag` is the one overlay with no offset of its own: it renders from
    /// pre-built lines and scrolls by index, so the wheel has nothing to move.
    fn overlay_scroll_mut(&mut self) -> Option<&mut u16> {
        match self.overlay_popup()? {
            OverlayPopup::Thinking => self
                .thinking_mut()
                .popup
                .as_mut()
                .map(|popup| &mut popup.scroll),
            OverlayPopup::Diff => self
                .tools_mut()
                .popup
                .as_mut()
                .map(|popup| &mut popup.scroll),
            OverlayPopup::Code => self.code_popup.as_mut().map(|popup| &mut popup.scroll),
            OverlayPopup::Mermaid => self.mermaid_popup.as_mut().map(|popup| &mut popup.scroll),
            OverlayPopup::ReadOut => self
                .system_prompt_popup
                .as_mut()
                .map(|popup| &mut popup.scroll),
            OverlayPopup::TaskDag => None,
        }
    }

    /// Copy the top overlay's `y` payload.
    pub(crate) fn copy_overlay_popup(&mut self) {
        match self.overlay_popup() {
            Some(OverlayPopup::Thinking) => self.copy_thinking_popup(),
            Some(OverlayPopup::Diff) => self.copy_diff_popup(),
            Some(OverlayPopup::Code) => self.copy_code_popup(),
            Some(OverlayPopup::Mermaid) => self.copy_mermaid_popup(),
            Some(OverlayPopup::ReadOut) => self.copy_system_prompt_popup(),
            Some(OverlayPopup::TaskDag) => {
                let source = self
                    .task_dag_popup
                    .as_ref()
                    .map(|popup| popup.mermaid_source.clone())
                    .unwrap_or_default();
                self.copy_text(&source);
            }
            None => {}
        }
    }

    /// Close the active overlay if the click is outside its area.
    /// Returns `true` if an overlay was active (click is consumed).
    ///
    /// The click is swallowed **inside** the overlay too: the read-out popup is
    /// opaque on screen, so a press inside it must not reach the log underneath
    /// — that is what a click on `/goal show` used to do, and the text it
    /// selected was never what the reader pointed at.
    pub(crate) fn close_overlay_on_outside_click(&mut self, column: u16, row: u16) -> bool {
        let Some(overlay) = self.overlay_popup() else {
            return false;
        };
        let area = self.mouse.area(overlay.surface());
        if !point_in_rect(column, row, area) {
            self.close_overlay_popup();
        }
        true
    }
}

/// Whether `(column, row)` is inside `area`.
fn point_in_rect(column: u16, row: u16, area: ratatui::layout::Rect) -> bool {
    column >= area.x && column < area.x + area.width && row >= area.y && row < area.y + area.height
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_route_without_payload_is_safe_to_scroll() {
        let mut app = crate::render::test_harness::make_app();
        app.activate_overlay(OverlayPopup::Thinking);

        app.overlay_popup_scroll_up();
        app.overlay_popup_scroll_down();

        assert_eq!(app.overlay_popup(), Some(OverlayPopup::Thinking));
        assert!(app.thinking_mut().popup.is_none());
    }
}
