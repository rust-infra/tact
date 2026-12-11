//! Frame-scoped hit rectangles for chrome controls.
//!
//! [`SurfaceId`](crate::state::SurfaceId) covers areas that own a region of the
//! screen. A chrome control is smaller than that: a title-bar button, the
//! scroll-back pill on a border, one sticky tab, one block-toggle row. Those
//! rects used to live in four different places (`VoiceState`, `App`, and two
//! `MouseState` vectors), each with its own clear path, so "who resets this
//! rect when the thing it points at stops being drawn" had four answers — and
//! one of them was "nobody": the log's back-to-bottom pill stayed clickable
//! after the main area switched to Help, History or Trajectory, because those
//! renderers never reached the line that would have cleared it.
//!
//! One table, one lifetime: a renderer writes its rects while it draws,
//! [`ChromeHits::clear_log`] / [`ChromeHits::clear_subagent`] drop the ones
//! whose surface is no longer on screen, and the mouse handler asks for a point
//! through [`ChromeHits::action_at`] instead of testing rectangles in a ladder.

use ratatui::layout::Rect;

use crate::state::StickyTab;

/// A clickable chrome control that is smaller than a surface.
///
/// The variants are disjoint: at most one can own a point, which is what lets
/// the handler replace a three-`if` ladder with one [`match`](ChromeAction).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromeAction {
    /// The microphone button in the input box's title bar.
    VoiceButton,
    /// `[Cancel]` in the pending-messages block (drops the queue only).
    PendingCancel,
    /// The back-to-bottom pill on the Log's closing border.
    LogScrollBack,
}

/// A clickable control inside the subagent transcript.
///
/// Kept apart from [`ChromeAction`] because these only exist while the subagent
/// view owns the main area: a left press is routed to the text-popup handler
/// there, not to the log's chrome ladder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentChromeAction {
    /// The breadcrumb row: returns to the Log.
    Back,
    /// The follow-the-tail pill: jumps to the newest child step.
    ScrollBack,
    /// One capped block's overflow row: expands *that* step.
    ToggleBlock(String),
}

/// Every chrome hit rectangle recorded for the current frame.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChromeHits {
    voice_button: Rect,
    pending_cancel: Rect,
    log_scroll_back: Rect,
    sticky_tabs: Vec<(StickyTab, Rect)>,
    subagent_back: Rect,
    subagent_scroll_back: Rect,
    subagent_block_toggles: Vec<(String, Rect)>,
}

impl ChromeHits {
    pub fn set_voice_button(&mut self, rect: Rect) {
        self.voice_button = rect;
    }

    pub fn voice_button(&self) -> Rect {
        self.voice_button
    }

    pub fn set_pending_cancel(&mut self, rect: Rect) {
        self.pending_cancel = rect;
    }

    pub fn pending_cancel(&self) -> Rect {
        self.pending_cancel
    }

    pub fn set_log_scroll_back(&mut self, rect: Rect) {
        self.log_scroll_back = rect;
    }

    pub fn log_scroll_back(&self) -> Rect {
        self.log_scroll_back
    }

    pub fn set_sticky_tabs(&mut self, tabs: Vec<(StickyTab, Rect)>) {
        self.sticky_tabs = tabs;
    }

    pub fn sticky_tabs(&self) -> &[(StickyTab, Rect)] {
        &self.sticky_tabs
    }

    pub fn set_subagent_back(&mut self, rect: Rect) {
        self.subagent_back = rect;
    }

    pub fn subagent_back(&self) -> Rect {
        self.subagent_back
    }

    pub fn set_subagent_scroll_back(&mut self, rect: Rect) {
        self.subagent_scroll_back = rect;
    }

    pub fn subagent_scroll_back(&self) -> Rect {
        self.subagent_scroll_back
    }

    pub fn set_subagent_block_toggles(&mut self, toggles: Vec<(String, Rect)>) {
        self.subagent_block_toggles = toggles;
    }

    pub fn subagent_block_toggles(&self) -> &[(String, Rect)] {
        &self.subagent_block_toggles
    }

    /// The button under `(column, row)`, if any.
    ///
    /// Priority is the order the handler used to apply them by hand: the voice
    /// button, then the log's pill, then the pending `[Cancel]`. The rects are
    /// written by three different renderers and never overlap while each is
    /// drawn; the order only decides which one wins a *stale* overlap, and the
    /// answer is the most specific control.
    pub fn action_at(&self, column: u16, row: u16) -> Option<ChromeAction> {
        if contains(self.voice_button, column, row) {
            return Some(ChromeAction::VoiceButton);
        }
        if contains(self.log_scroll_back, column, row) {
            return Some(ChromeAction::LogScrollBack);
        }
        if contains(self.pending_cancel, column, row) {
            return Some(ChromeAction::PendingCancel);
        }
        None
    }

    /// The visible sticky tab under `(column, row)`.
    ///
    /// `None` also means "the strip, but not on a tab" — the caller decides
    /// what a press there does (it toggles the active domain), because that
    /// needs the strip's own surface, not a tab identity.
    pub fn sticky_tab_at(&self, column: u16, row: u16) -> Option<StickyTab> {
        self.sticky_tabs
            .iter()
            .find(|(_, rect)| contains(*rect, column, row))
            .map(|(tab, _)| *tab)
    }

    /// The subagent control under `(column, row)`, if any.
    ///
    /// The pill is tested first: it sits on the border above the breadcrumb,
    /// and a mis-sized rect there must not swallow the back click.
    pub fn subagent_action_at(&self, column: u16, row: u16) -> Option<SubagentChromeAction> {
        if contains(self.subagent_scroll_back, column, row) {
            return Some(SubagentChromeAction::ScrollBack);
        }
        if contains(self.subagent_back, column, row) {
            return Some(SubagentChromeAction::Back);
        }
        self.subagent_block_toggles
            .iter()
            .find(|(_, rect)| contains(*rect, column, row))
            .map(|(key, _)| SubagentChromeAction::ToggleBlock(key.clone()))
    }

    /// Drop the rects owned by the Log layout (the pill and the sticky tabs).
    ///
    /// Called when the Log is not drawn this frame: its renderer is the only
    /// writer, so without this the last frame's rects outlive the pixels they
    /// describe and steal the first click on whatever replaced the Log.
    pub fn clear_log(&mut self) {
        self.log_scroll_back = Rect::default();
        self.sticky_tabs.clear();
    }

    /// Drop the subagent view's rects (breadcrumb, pill, block toggles).
    pub fn clear_subagent(&mut self) {
        self.subagent_back = Rect::default();
        self.subagent_scroll_back = Rect::default();
        self.subagent_block_toggles.clear();
    }
}

/// Whether `(column, row)` is inside `rect`.
///
/// A default (zero-size) rect contains nothing, which is what makes a cleared
/// control inert without a separate "is it visible" flag.
fn contains(rect: Rect, column: u16, row: u16) -> bool {
    column >= rect.x
        && column < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cleared_rect_never_wins_a_point() {
        let mut hits = ChromeHits::default();
        hits.set_voice_button(Rect::new(4, 2, 3, 1));

        assert_eq!(hits.action_at(4, 2), Some(ChromeAction::VoiceButton));
        hits.set_voice_button(Rect::default());
        assert_eq!(hits.action_at(4, 2), None);
    }

    #[test]
    fn clearing_the_log_drops_the_pill_and_the_tabs() {
        let mut hits = ChromeHits::default();
        hits.set_log_scroll_back(Rect::new(0, 9, 10, 1));
        hits.set_sticky_tabs(vec![(StickyTab::Tasks, Rect::new(0, 9, 4, 1))]);
        hits.set_pending_cancel(Rect::new(20, 1, 8, 1));

        hits.clear_log();

        assert_eq!(hits.action_at(0, 9), None);
        assert!(hits.sticky_tabs().is_empty());
        assert!(
            hits.pending_cancel().width > 0,
            "clear_log must not touch controls the input box owns"
        );
    }

    #[test]
    fn the_subagent_pill_wins_the_border_row() {
        let mut hits = ChromeHits::default();
        hits.set_subagent_scroll_back(Rect::new(0, 5, 20, 1));
        hits.set_subagent_back(Rect::new(0, 5, 20, 2));

        assert_eq!(
            hits.subagent_action_at(3, 5),
            Some(SubagentChromeAction::ScrollBack)
        );
        assert_eq!(
            hits.subagent_action_at(3, 6),
            Some(SubagentChromeAction::Back)
        );
    }

    #[test]
    fn a_block_toggle_reports_its_own_step() {
        let mut hits = ChromeHits::default();
        hits.set_subagent_block_toggles(vec![("step-7".into(), Rect::new(2, 3, 9, 1))]);

        assert_eq!(
            hits.subagent_action_at(4, 3),
            Some(SubagentChromeAction::ToggleBlock("step-7".into()))
        );
        assert_eq!(hits.subagent_action_at(40, 3), None);
    }
}
