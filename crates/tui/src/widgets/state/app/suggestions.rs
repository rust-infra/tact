//! The agent's predicted next prompts, shown above the input box.
//!
//! The desktop renders these as chips; a terminal has no room for that, so it
//! gets one dim line and `Tab` accepts the first. Suggestions are session
//! state, not a function of the draft: the line only appears while the
//! composer is in Insert mode, empty, and the run has settled.

use crate::widgets::state::{App, InputMode, Status};

impl App {
    /// Whether the next-prompt line should be drawn.
    ///
    /// Insert mode is part of the condition, not decoration: the line says
    /// `(Tab)`, and only Insert binds Tab to accept. Normal mode's Tab cycles
    /// the trajectory tab, and Palette/overlay modes do not render the input
    /// box at all.
    pub(crate) fn prompt_suggestion_visible(&self) -> bool {
        !self.prompt_suggestions.is_empty()
            && self.input.trim().is_empty()
            && matches!(self.status, Status::Idle | Status::Done)
            && matches!(self.input_mode, InputMode::Insert)
            && !self.slash_command.active
    }

    /// Rows the next-prompt line needs in the input area.
    pub(crate) fn prompt_suggestion_lines(&self) -> u16 {
        u16::from(self.prompt_suggestion_visible())
    }

    /// Put the first suggestion in the composer, leaving the caret at the end.
    ///
    /// This only fills the draft: it never submits. Returns whether something
    /// was inserted, so the caller can fall through to the normal `Tab` path
    /// when there is nothing to accept.
    pub(crate) fn accept_first_prompt_suggestion(&mut self) -> bool {
        if !self.prompt_suggestion_visible() {
            return false;
        }
        let Some(suggestion) = self.prompt_suggestions.first().cloned() else {
            return false;
        };
        self.input_history.index = None;
        self.input_history.saved.clear();
        self.save_undo();
        self.input = suggestion;
        self.input_cursor = self.input.len();
        self.input_scroll = 0;
        self.prompt_suggestions.clear();
        self.dirty = true;
        true
    }
}
