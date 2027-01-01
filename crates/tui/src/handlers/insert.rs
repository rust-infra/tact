use crossterm::event::{KeyCode, KeyEvent};
use tact_protocol::UserCommand;
use tokio::sync::mpsc::UnboundedSender;

use super::{
    cursor_line_col, end_of_line, execute_palette_command, exit_history, line_col_to_cursor,
    line_length, next_char_boundary, next_word_boundary, prev_char_boundary, prev_word_boundary,
    skills::submit_user_task, start_of_line, submit_while_busy,
};
use crate::widgets::state::{App, InputMode, Status};

/// Insert transcribed voice text at the UTF-8-safe cursor with optional spacing.
pub(crate) fn insert_transcript(input: &mut String, cursor: &mut usize, transcript: &str) {
    let transcript = transcript.trim();
    if transcript.is_empty() {
        return;
    }
    let safe_cursor = input.floor_char_boundary((*cursor).min(input.len()));
    *cursor = safe_cursor;
    let needs_sep = if safe_cursor == 0 {
        false
    } else {
        let prev = input[..safe_cursor].chars().last();
        let first = transcript.chars().next();
        matches!((prev, first), (Some(p), Some(t)) if !p.is_whitespace() && !t.is_whitespace())
    };
    let insertion = if needs_sep {
        format!(" {transcript}")
    } else {
        transcript.to_string()
    };
    input.insert_str(safe_cursor, &insertion);
    *cursor = safe_cursor + insertion.len();
}

fn apply_selected_slash_command(app: &mut App) -> bool {
    let candidates = app.slash_candidates();
    let sel = app
        .slash_command
        .selected
        .min(candidates.len().saturating_sub(1));
    let Some(candidate) = candidates.get(sel) else {
        return false;
    };
    let start = app.slash_command.start_pos;
    let end = app.input_cursor;
    let replacement = format!("/{} ", candidate.path);
    app.input.replace_range(start..end, &replacement);
    app.input_cursor = start + replacement.len();
    // Stay open while there is still something to complete — that is what lets
    // Tab walk down `/plugin marketplace list` — and close once the command is
    // finished, so an argument is typed against a quiet box.
    app.slash_command.selected = 0;
    app.slash_command.active = !app.slash_candidates().is_empty();
    true
}

/// Enter on an open slash popup runs the highlighted item.
///
/// - **Tab** only fills `/{path} ` (see [`apply_selected_slash_command`]).
/// - **Enter** runs a finished candidate now; one that expects more input (a
///   subcommand with children, or a value like `/mcp auth <server>`) is
///   completed instead, so Enter never fires an incomplete command.
fn execute_selected_slash_command(app: &mut App) -> bool {
    let candidates = app.slash_candidates();
    let sel = app
        .slash_command
        .selected
        .min(candidates.len().saturating_sub(1));
    let Some(candidate) = candidates.get(sel) else {
        return false;
    };
    if candidate.incomplete {
        return apply_selected_slash_command(app);
    }
    let command = candidate.command().to_string();
    let path = candidate.path.clone();
    // Normalize the token under the cursor so the handler sees exactly `/{path}`.
    let start = app.slash_command.start_pos;
    let end = app.input_cursor.min(app.input.len());
    if start <= end {
        let replacement = format!("/{path}");
        app.input.replace_range(start..end, &replacement);
        app.input_cursor = start + replacement.len();
    }
    app.slash_command.active = false;
    let outcome = execute_palette_command(app, &command);
    if outcome.clear_input {
        app.input.clear();
        app.input_cursor = 0;
        // The reader is sending the next prompt, so the previous turn's
        // prediction is stale before the host acknowledges the submit.
        app.prompt_suggestions.clear();
    }
    true
}

fn handle_enter_submit(app: &mut App, key: &KeyEvent, _user_cmd_tx: &UnboundedSender<UserCommand>) {
    // Deactivate slash command on submit.
    app.slash_command.active = false;

    if key
        .modifiers
        .contains(crossterm::event::KeyModifiers::SHIFT)
        || key.modifiers.contains(crossterm::event::KeyModifiers::ALT)
    {
        // insert blank character for writing next line
        app.save_undo();
        app.input.insert(app.input_cursor, '\n');
        app.input_cursor += 1;
    } else if !app.input.is_empty() {
        let trimmed = app.input.trim();
        if let Some(rest) = trimmed.strip_prefix('/') {
            let cmd = rest
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string();
            let outcome = execute_palette_command(app, &cmd);
            if outcome.handled {
                if outcome.clear_input {
                    app.input.clear();
                    app.input_cursor = 0;
                }
                return;
            }
        }

        let display = app.input.clone();
        if tact::consts::exceeds_input_char_limit(display.chars().count()) {
            let msg = app
                .msgs()
                .input_too_long_tmpl
                .replace("{}", &tact::consts::MAX_INPUT_CHARS.to_string());
            app.add_system_message(msg);
            return;
        }

        app.input.clear();
        app.input_cursor = 0;

        if matches!(app.status, Status::Planning | Status::Executing { .. }) {
            // While the agent is busy, Enter follows `[ui] prompt_queue`:
            // follow queues for after the task (Codex-style), steer injects
            // the message into the active run.
            submit_while_busy(app, display.clone(), display);
            return;
        }
        let _ = submit_user_task(app, display.clone(), display);
    }
}

pub(crate) fn handle_insert_mode(
    app: &mut App,
    key: KeyEvent,
    user_cmd_tx: &UnboundedSender<UserCommand>,
) {
    match key.code {
        // --- Slash command popup shortcuts (only when active) ---
        KeyCode::Up if app.slash_command.active => {
            app.step_slash_selection(-1);
        }
        KeyCode::Down if app.slash_command.active => {
            app.step_slash_selection(1);
        }
        KeyCode::Tab if app.slash_command.active => {
            apply_selected_slash_command(app);
        }
        // The agent's predicted next prompt: Tab fills the draft, never sends.
        // It only applies while the input is empty and the run is settled, so
        // it cannot steal Tab from a slash popup or an editing action.
        KeyCode::Tab if app.prompt_suggestion_visible() => {
            app.accept_first_prompt_suggestion();
        }
        KeyCode::Enter if app.slash_command.active => {
            // Enter runs the highlighted slash command; Tab only autocompletes.
            if execute_selected_slash_command(app) {
                return;
            }
            // If no command matches, fallback to the normal Enter behavior.
            handle_enter_submit(app, &key, user_cmd_tx);
        }
        KeyCode::Esc if app.slash_command.active => {
            app.slash_command.active = false;
        }
        KeyCode::Char(' ') if app.slash_command.active => {
            app.input_history.index = None;
            app.input_history.saved.clear();
            app.save_undo();
            app.input.insert(app.input_cursor, ' ');
            app.input_cursor += 1;
            // A space ends the command unless what follows is completable:
            // `/skill ` offers `list`/`reload`, `/code-reviewer ` offers
            // nothing and closes the popup.
            app.slash_command.selected = 0;
            app.slash_command.active = !app.slash_candidates().is_empty();
        }
        KeyCode::Backspace if app.slash_command.active && key.modifiers.is_empty() => {
            app.input_history.index = None;
            app.input_history.saved.clear();
            if app.input_cursor > 0 {
                let prev = app.input.floor_char_boundary(app.input_cursor - 1);
                app.save_undo();
                app.input.replace_range(prev..app.input_cursor, "");
                app.input_cursor = prev;
                if app.input_cursor <= app.slash_command.start_pos {
                    app.slash_command.active = false;
                }
            }
        }
        // --- End slash command shortcuts ---
        KeyCode::Enter => {
            handle_enter_submit(app, &key, user_cmd_tx);
        }
        // Quick word delete
        KeyCode::Char('w')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            // Editing a history entry exits history navigation
            app.input_history.index = None;
            app.input_history.saved.clear();
            if app.input_cursor > 0 {
                app.save_undo();
                let pos = prev_word_boundary(&app.input, app.input_cursor);
                app.input.drain(pos..app.input_cursor);
                app.input_cursor = pos;
            }
        }
        KeyCode::Backspace if key.modifiers.contains(crossterm::event::KeyModifiers::ALT) => {
            // Editing a history entry exits history navigation
            app.input_history.index = None;
            app.input_history.saved.clear();
            if app.input_cursor > 0 {
                app.save_undo();
                let pos = prev_word_boundary(&app.input, app.input_cursor);
                app.input.drain(pos..app.input_cursor);
                app.input_cursor = pos;
            }
        }
        // Ctrl+A: jump to input start
        KeyCode::Char('a')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            app.input_cursor = 0;
        }
        // Ctrl+E: jump to input end
        KeyCode::Char('e')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            app.input_cursor = app.input.len();
        }
        // Ctrl+K: kill to end of line; if cursor is at end of line, delete newline to merge with next line
        KeyCode::Char('k')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            exit_history(app);
            let end = end_of_line(&app.input, app.input_cursor);
            let delete_end = if end < app.input.len() { end + 1 } else { end };
            if app.input_cursor < delete_end {
                app.save_undo();
            }
            app.input.drain(app.input_cursor..delete_end);
        }
        KeyCode::Char('d') if key.modifiers.contains(crossterm::event::KeyModifiers::ALT) => {
            // Editing a history entry exits history navigation
            app.input_history.index = None;
            app.input_history.saved.clear();
            if app.input_cursor < app.input.len() {
                app.save_undo();
                let pos = next_word_boundary(&app.input, app.input_cursor);
                app.input.drain(app.input_cursor..pos);
            }
        }
        // Ctrl+U: kill to beginning of line
        KeyCode::Char('u')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            exit_history(app);
            let start = start_of_line(&app.input, app.input_cursor);
            if start < app.input_cursor {
                app.save_undo();
            }
            app.input.drain(start..app.input_cursor);
            app.input_cursor = start;
        }
        // Ctrl+D: delete character after cursor (only when input is non-empty)
        KeyCode::Char('d')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            exit_history(app);
            if app.input_cursor < app.input.len() {
                app.save_undo();
                let next = next_char_boundary(&app.input, app.input_cursor);
                app.input.drain(app.input_cursor..next);
            }
        }
        // Ctrl+Home: jump to input start
        KeyCode::Home
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            app.input_cursor = 0;
        }
        // Ctrl+End: jump to input end
        KeyCode::End
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            app.input_cursor = app.input.len();
        }
        // Ctrl+Backspace: delete previous word (consistent with Ctrl+W / Alt+Backspace)
        KeyCode::Backspace
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            exit_history(app);
            if app.input_cursor > 0 {
                app.save_undo();
                let pos = prev_word_boundary(&app.input, app.input_cursor);
                app.input.drain(pos..app.input_cursor);
                app.input_cursor = pos;
            }
        }
        // Ctrl+P: history back (unrestricted by cursor line position)
        KeyCode::Char('p')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            if !app.input_history.entries.is_empty() {
                if app.input_history.index.is_none() {
                    app.input_history.saved = app.input.clone();
                    app.input_history.index = Some(app.input_history.entries.len() - 1);
                } else if let Some(idx) = app.input_history.index
                    && idx > 0
                {
                    app.input_history.index = Some(idx - 1);
                }
                if let Some(idx) = app.input_history.index {
                    app.input = app.input_history.entries[idx].clone();
                    app.input_cursor = app.input.len();
                }
            }
        }
        // Ctrl+N: history forward (unrestricted by cursor line position)
        KeyCode::Char('n')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            if let Some(idx) = app.input_history.index {
                if idx + 1 < app.input_history.entries.len() {
                    app.input_history.index = Some(idx + 1);
                    app.input = app.input_history.entries[idx + 1].clone();
                    app.input_cursor = app.input.len();
                } else {
                    app.input_history.index = None;
                    app.input = std::mem::take(&mut app.input_history.saved);
                    app.input_cursor = app.input.len();
                }
            }
        }
        // Ctrl+V: paste from the system clipboard.
        //
        // A terminal with bracketed paste (the TUI enables it) normally turns
        // `Ctrl+V` into an `Event::Paste` of the text itself — handled in the
        // event loop. This branch covers what that path cannot carry: a
        // screenshot or a copied file, which has no text form. When the
        // pasteboard has nothing worth referencing, the keystroke is left
        // unhandled on purpose so the terminal's own paste still applies.
        KeyCode::Char('v')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL)
                || key
                    .modifiers
                    .contains(crossterm::event::KeyModifiers::SUPER) =>
        {
            if app.paste_from_clipboard() {
                app.dirty = true;
            }
        }
        // Ctrl+Z: undo
        KeyCode::Char('z')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            if let Some((prev_input, prev_cursor)) = app.undo_stack.pop() {
                app.redo_stack.push((app.input.clone(), app.input_cursor));
                app.input = prev_input;
                app.input_cursor = prev_cursor;
            }
        }
        // Ctrl+Y: redo
        KeyCode::Char('y')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            if let Some((next_input, next_cursor)) = app.redo_stack.pop() {
                app.undo_stack.push((app.input.clone(), app.input_cursor));
                app.input = next_input;
                app.input_cursor = next_cursor;
            }
        }
        KeyCode::Char('/')
            if {
                let cursor = app
                    .input
                    .floor_char_boundary(app.input_cursor.min(app.input.len()));
                cursor == 0
                    || app.input[..cursor]
                        .chars()
                        .next_back()
                        .is_none_or(|c| c.is_whitespace())
            } =>
        {
            // Activate slash command popup when '/' is typed at input start or after whitespace.
            app.input_history.index = None;
            app.input_history.saved.clear();
            app.save_undo();
            app.slash_command.start_pos = app.input_cursor;
            app.slash_command.active = true;
            app.slash_command.selected = 0;
            app.input.insert(app.input_cursor, '/');
            app.input_cursor += '/'.len_utf8();
        }
        KeyCode::Char('/') => {
            // Literal '/' (not at start / after whitespace).
            app.input_history.index = None;
            app.input_history.saved.clear();
            app.save_undo();
            app.input.insert(app.input_cursor, '/');
            app.input_cursor += '/'.len_utf8();
        }

        KeyCode::Char('@')
            if {
                let cursor = app
                    .input
                    .floor_char_boundary(app.input_cursor.min(app.input.len()));
                cursor == 0
                    || app.input[..cursor]
                        .chars()
                        .next_back()
                        .is_none_or(|c| c.is_whitespace())
            } =>
        {
            // Open the file picker when '@' is typed at the start of the input
            // or after whitespace.
            app.open_file_picker();
        }
        KeyCode::Char('@') => {
            // Literal '@' (e.g. inside an email address).
            app.input_history.index = None;
            app.input_history.saved.clear();
            app.save_undo();
            app.input.insert(app.input_cursor, '@');
            app.input_cursor += '@'.len_utf8();
        }
        // A plain character types itself. `CONTROL` is excluded on purpose:
        // every `Ctrl+<letter>` is either handled above or consumed globally,
        // and an unbound one must not silently fall back to typing its letter.
        KeyCode::Char(c)
            if !key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            app.input_history.index = None;
            app.input_history.saved.clear();
            app.save_undo();
            // Deactivate slash command popup if the character is not valid for
            // a command name (letters, digits, '-', '_', '/', ':' are allowed).
            // Also reset selection when typing updates the query.
            if app.slash_command.active {
                app.slash_command.selected = 0;
                if !c.is_alphanumeric() && c != '-' && c != '_' && c != '/' && c != ':' {
                    app.slash_command.active = false;
                }
            }
            app.input.insert(app.input_cursor, c);
            app.input_cursor += c.len_utf8();
        }
        KeyCode::Backspace => {
            // Editing a history entry exits history navigation
            app.input_history.index = None;
            app.input_history.saved.clear();
            if app.input_cursor > 0 {
                app.save_undo();
                let prev = prev_char_boundary(&app.input, app.input_cursor);
                app.input.remove(prev);
                app.input_cursor = prev;
            }
        }
        KeyCode::Delete => {
            // Editing a history entry exits history navigation
            app.input_history.index = None;
            app.input_history.saved.clear();
            if app.input_cursor < app.input.len() {
                app.save_undo();
                app.input.remove(app.input_cursor);
            }
        }
        // Quick cursor movement (by word)
        KeyCode::Left
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL)
                || key.modifiers.contains(crossterm::event::KeyModifiers::ALT) =>
        {
            app.input_cursor = prev_word_boundary(&app.input, app.input_cursor);
        }
        KeyCode::Right
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL)
                || key.modifiers.contains(crossterm::event::KeyModifiers::ALT) =>
        {
            app.input_cursor = next_word_boundary(&app.input, app.input_cursor);
        }
        KeyCode::Left => {
            app.input_cursor = prev_char_boundary(&app.input, app.input_cursor);
        }
        KeyCode::Right => {
            app.input_cursor = next_char_boundary(&app.input, app.input_cursor);
        }
        KeyCode::Up => {
            let (line, _col) = cursor_line_col(&app.input, app.input_cursor);
            if line > 0 {
                // Multi-line: move cursor up within current input
                let new_col = _col.min(line_length(&app.input, line - 1));
                app.input_cursor = line_col_to_cursor(&app.input, line - 1, new_col);
            } else if !app.input_history.entries.is_empty() {
                // Cursor at first line → navigate history backward
                if app.input_history.index.is_none() {
                    // Enter history mode: save current input and start from the end
                    app.input_history.saved = app.input.clone();
                    app.input_history.index = Some(app.input_history.entries.len() - 1);
                } else if let Some(idx) = app.input_history.index
                    && idx > 0
                {
                    app.input_history.index = Some(idx - 1);
                }
                if let Some(idx) = app.input_history.index {
                    app.input = app.input_history.entries[idx].clone();
                    app.input_cursor = app.input.len();
                }
            }
        }
        KeyCode::Down => {
            let (line, _col) = cursor_line_col(&app.input, app.input_cursor);
            let next_len = line_length(&app.input, line + 1);
            if next_len > 0 || line_col_to_cursor(&app.input, line + 1, 0) < app.input.len() {
                // Multi-line: move cursor down within current input
                let new_col = _col.min(next_len);
                app.input_cursor = line_col_to_cursor(&app.input, line + 1, new_col);
            } else if app.input_history.index.is_some() {
                // Cursor at last line and in history mode → navigate forward
                if let Some(idx) = app.input_history.index {
                    if idx + 1 < app.input_history.entries.len() {
                        app.input_history.index = Some(idx + 1);
                        app.input = app.input_history.entries[idx + 1].clone();
                        app.input_cursor = app.input.len();
                    } else {
                        // Past the newest entry → restore saved input
                        app.input_history.index = None;
                        app.input = std::mem::take(&mut app.input_history.saved);
                        app.input_cursor = app.input.len();
                    }
                }
            }
        }
        KeyCode::Home => {
            let (line, _) = cursor_line_col(&app.input, app.input_cursor);
            app.input_cursor = line_col_to_cursor(&app.input, line, 0);
        }
        KeyCode::End => {
            let (line, _) = cursor_line_col(&app.input, app.input_cursor);
            app.input_cursor = line_col_to_cursor(&app.input, line, line_length(&app.input, line));
        }
        KeyCode::Esc if app.voice.is_active() => {
            app.voice.cancel();
            app.dirty = true;
        }
        // "Back out of the current view state" is a ladder: the slash popup and
        // voice come first (above), and a log scrolled away from its tail is a
        // view state too — so it sits *above* leaving Insert mode. The hint on
        // the input box's border advertises `esc` for exactly this, which is
        // what makes the extra rung discoverable rather than surprising.
        KeyCode::Esc if !app.is_log_pinned_to_bottom() => {
            app.scroll_log_to_bottom();
            app.dirty = true;
        }
        KeyCode::Esc => app.input_mode = InputMode::Normal,
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::{handle_insert_mode, insert_transcript};
    use crate::test_fixtures::TestApp;
    use crate::widgets::state::{App, InputMode, Status};
    use tact_protocol::UserCommand;

    #[test]
    fn an_unbound_ctrl_key_types_nothing() {
        // The reported bug: `Ctrl+T` toggled the theme *and* typed a `t`, because
        // the global handler did not consume the event and this handler's
        // catch-all matched on `KeyCode` alone. `Ctrl+G` is bound nowhere — both
        // must type nothing.
        for c in ['t', 'g'] {
            let (mut app, _user_cmd_rx) = TestApp::new().into_commands();
            let user_cmd_tx = app.user_cmd_tx.clone();
            app.input = "abc".to_string();
            app.input_cursor = app.input.len();

            handle_insert_mode(
                &mut app,
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL),
                &user_cmd_tx,
            );

            assert_eq!(app.input, "abc", "Ctrl+{c} must not type its letter");
            assert_eq!(app.input_cursor, 3);
        }
    }

    #[test]
    fn a_plain_letter_still_types_itself() {
        let (mut app, _user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.input = "ab".to_string();
        app.input_cursor = app.input.len();

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert_eq!(app.input, "abc");
        assert_eq!(app.input_cursor, 3);
    }

    #[test]
    fn slash_quit_exits_without_submitting_task() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.input = "/quit".to_string();
        app.input_cursor = app.input.len();

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(app.should_quit, "expected /quit to set should_quit");
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "expected /quit not to dispatch SubmitTask"
        );
    }

    #[test]
    fn slash_cancel_sends_cancel_without_touching_queue() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.status = Status::Planning;
        // Queue a message while busy, then /cancel.
        app.input = "queued message".to_string();
        app.input_cursor = app.input.len();
        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );
        assert_eq!(app.pending_messages.len(), 1);

        app.input = "/cancel".to_string();
        app.input_cursor = app.input.len();

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert_eq!(
            app.pending_messages.len(),
            1,
            "/cancel must NOT drop queued (pending) messages — that is the [Cancel] button's job"
        );
        let cmd = user_cmd_rx
            .try_recv()
            .expect("expected /cancel to dispatch UserCommand::Cancel");
        assert!(matches!(cmd, UserCommand::Cancel));
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "expected /cancel not to dispatch SubmitTask"
        );
    }

    #[test]
    fn slash_popup_enter_runs_selected_command() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.input = "/qu".to_string();
        app.input_cursor = app.input.len();
        app.slash_command.active = true;
        app.slash_command.start_pos = 0;
        app.slash_command.selected = 0;

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(app.should_quit, "expected Enter to execute /quit");
        assert!(app.input.is_empty(), "expected input cleared after /quit");
        assert!(!app.slash_command.active);
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "expected popup Enter not to submit a task"
        );
    }

    #[test]
    fn slash_popup_enter_cancel_dispatches_while_executing() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.status = Status::Executing {
            current_step: 0,
            total: 1,
        };
        app.input = "/cancel".to_string();
        app.input_cursor = app.input.len();
        app.slash_command.active = true;
        app.slash_command.start_pos = 0;
        app.slash_command.selected = 0;

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(matches!(
            user_cmd_rx.try_recv().expect("expected Cancel"),
            UserCommand::Cancel
        ));
        assert!(app.input.is_empty());
        assert!(!app.slash_command.active);
    }

    #[test]
    fn slash_popup_enter_with_no_match_falls_back_to_submit() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.input = "/zzzzzz".to_string();
        app.input_cursor = app.input.len();
        app.slash_command.active = true;
        app.slash_command.start_pos = 0;
        app.slash_command.selected = 0;

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        let cmd = user_cmd_rx
            .try_recv()
            .expect("expected no-match slash Enter to submit task");
        match cmd {
            UserCommand::SubmitTask(task) => assert_eq!(task, "/zzzzzz"),
            other => panic!("expected SubmitTask, got {:?}", other),
        }
        assert!(!app.slash_command.active);
    }

    #[test]
    fn slash_cancel_idle_clears_input_and_does_not_dispatch() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.status = Status::Idle;
        app.input = "/cancel".to_string();
        app.input_cursor = app.input.len();

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(app.input.is_empty());
        assert!(app.flash_msg.is_some());
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "expected idle /cancel not to dispatch UserCommand"
        );
    }

    #[test]
    fn slash_cancel_done_clears_input_and_does_not_dispatch() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.status = Status::Done;
        app.input = "/cancel".to_string();
        app.input_cursor = app.input.len();

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(app.input.is_empty());
        assert!(app.flash_msg.is_some());
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "expected Done /cancel not to dispatch UserCommand::Cancel"
        );
    }

    #[test]
    fn submit_not_rejected_when_model_context_window_is_tiny() {
        // Input length guard must not use model_context_window as a char limit.
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.model_context_window = Some(5);
        app.input = "hello world".to_string();
        app.input_cursor = app.input.chars().count();

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        let cmd = user_cmd_rx
            .try_recv()
            .expect("expected short input to submit even when model_context_window is tiny");
        match cmd {
            UserCommand::SubmitTask(task) => assert_eq!(task, "hello world"),
            other => panic!("expected SubmitTask, got {:?}", other),
        }
    }

    #[test]
    fn submit_rejected_when_input_exceeds_char_limit() {
        // model_context_window must NOT control the insert-path char limit.
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.model_context_window = Some(200_000);
        app.input = "x".repeat(tact::consts::MAX_INPUT_CHARS + 1);
        app.input_cursor = app.input.chars().count();

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(
            user_cmd_rx.try_recv().is_err(),
            "expected oversize input not to dispatch UserCommand"
        );
        assert!(
            app.log
                .items
                .iter()
                .any(|item| item.raw.contains("too long")
                    || item
                        .raw
                        .contains(&tact::consts::MAX_INPUT_CHARS.to_string())),
            "expected a system message indicating input is too long"
        );
        assert_eq!(
            app.input.chars().count(),
            tact::consts::MAX_INPUT_CHARS + 1,
            "expected oversize input to remain uncleared"
        );
    }

    #[test]
    fn submit_queued_while_agent_busy() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.status = Status::Planning;
        app.input = "do something".to_string();
        app.input_cursor = app.input.chars().count();

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(
            user_cmd_rx.try_recv().is_err(),
            "busy input must not dispatch SubmitTask immediately"
        );
        assert_eq!(app.pending_messages.len(), 1, "busy input should be queued");
        assert_eq!(app.pending_messages[0].display, "do something");
        assert!(app.input.is_empty(), "queued input should be cleared");
        assert!(
            app.flash_msg.is_none(),
            "queuing must not flash the old busy message"
        );
    }

    #[test]
    fn submit_steers_while_agent_busy_when_prompt_queue_is_steer() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.prompt_queue = tact::config::PromptQueueMode::Steer;
        app.status = Status::Executing {
            current_step: 1,
            total: 2,
        };
        app.input = "change direction".to_string();
        app.input_cursor = app.input.len();
        let turns_before = app.status_bar_mut().turn_user;

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        match user_cmd_rx
            .try_recv()
            .expect("steer mode must dispatch SteerTask immediately")
        {
            UserCommand::SteerTask(text) => assert_eq!(text, "change direction"),
            other => panic!("expected SteerTask, got {other:?}"),
        }
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "steer mode must not also submit a queued task"
        );
        assert!(app.pending_messages.is_empty(), "steer never queues");
        assert!(app.input.is_empty(), "steered input is cleared");
        assert!(
            matches!(app.status, Status::Executing { .. }),
            "steer joins the active run without changing busy state"
        );
        assert_eq!(
            app.status_bar_mut().turn_user,
            turns_before,
            "steer is not a new user turn"
        );
        assert_eq!(
            app.prompt_suggestions.len(),
            0,
            "a steer withdraws the previous turn's stale suggestions"
        );
        assert!(
            app.log
                .items
                .iter()
                .any(|item| item.raw.contains("change direction")),
            "the steer must still be echoed in the log: {:?}",
            app.log.items
        );
    }

    #[test]
    fn submit_still_queues_while_busy_in_follow_mode() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.prompt_queue = tact::config::PromptQueueMode::Follow;
        app.status = Status::Planning;
        app.input = "later".to_string();
        app.input_cursor = app.input.len();

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(user_cmd_rx.try_recv().is_err(), "follow must not send yet");
        assert_eq!(app.pending_messages.len(), 1);
        assert_eq!(app.pending_messages[0].display, "later");
    }

    /// `esc` is a ladder of "back out of the current view state", and a log
    /// scrolled away from its tail is one — so it takes the first press and
    /// Insert mode takes the second. The hint on the input box's border
    /// advertises exactly this.
    #[test]
    fn esc_returns_to_the_log_tail_before_leaving_insert_mode() {
        let (mut app, _rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.append_markdown("row");
        app.scroll_log_to_top();
        assert!(!app.is_log_pinned_to_bottom(), "fixture: scrolled away");

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(
            app.is_log_pinned_to_bottom(),
            "first esc returns to the tail"
        );
        assert!(
            matches!(app.input_mode, InputMode::Insert),
            "and the reader is still typing"
        );

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(
            matches!(app.input_mode, InputMode::Normal),
            "second esc leaves Insert mode"
        );
    }

    #[test]
    fn esc_with_pending_exits_insert_mode_and_keeps_queue() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.status = Status::Executing {
            current_step: 0,
            total: 1,
        };
        app.input = "do something".to_string();
        app.input_cursor = app.input.chars().count();

        // Queue a message while the agent is busy.
        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );
        assert_eq!(app.pending_messages.len(), 1);

        // Esc stays a plain "exit insert mode" key — it must never interrupt
        // the running task or touch the queue (Send-now is the button / `s`).
        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(
            matches!(app.input_mode, InputMode::Normal),
            "Esc must exit insert mode even with queued messages"
        );
        assert_eq!(app.pending_messages.len(), 1, "queue untouched by Esc");
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "Esc must not dispatch Cancel/SubmitTask"
        );
    }

    #[test]
    fn esc_without_pending_still_exits_insert_mode() {
        let (mut app, _user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.status = Status::Executing {
            current_step: 0,
            total: 1,
        };
        app.input_mode = InputMode::Insert;

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(
            matches!(app.input_mode, InputMode::Normal),
            "Esc with no pending messages must exit insert mode"
        );
        assert!(app.pending_messages.is_empty());
    }

    #[test]
    fn slash_popup_tab_only_autocompletes_a_skill() {
        use crate::widgets::state::SkillEntry;

        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.skills_data = vec![SkillEntry {
            name: "demo".into(),
            description: "Demo skill".into(),
            body: "Follow the checklist.".into(),

            dir: String::new(),
            disabled: false,
        }];
        app.input = "/skill dem".to_string();
        app.input_cursor = app.input.len();
        app.slash_command.active = true;
        app.slash_command.start_pos = 0;
        app.slash_command.selected = 0;

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert_eq!(app.input, "/skill demo ");
        assert!(!app.slash_command.active);
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "Tab must only autocomplete, not SubmitTask"
        );
    }

    #[test]
    fn tab_accepts_the_first_next_prompt() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        app.status = Status::Done;
        app.input_mode = InputMode::Insert;
        app.prompt_suggestions = vec!["Review the diff".into(), "Run the tests".into()];

        press(&mut app, KeyCode::Tab);

        assert_eq!(app.input, "Review the diff");
        assert_eq!(app.input_cursor, app.input.len());
        assert!(app.prompt_suggestions.is_empty());
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "Tab must fill the draft, not submit it"
        );
        assert!(
            matches!(app.input_mode, InputMode::Insert),
            "accepting a suggestion keeps the composer active"
        );
    }

    #[test]
    fn slash_popup_enter_on_skill_runs_immediately() {
        use crate::widgets::state::SkillEntry;
        use tact_protocol::UserCommand;

        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.skills_data = vec![SkillEntry {
            name: "demo".into(),
            description: "Demo skill".into(),
            body: "Follow the checklist.".into(),

            dir: String::new(),
            disabled: false,
        }];
        app.input = "/skill dem".to_string();
        app.input_cursor = app.input.len();
        app.slash_command.active = true;
        app.slash_command.start_pos = 0;
        app.slash_command.selected = 0;

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(app.input.is_empty(), "skill invoke should clear input");
        assert!(!app.slash_command.active);
        let cmd = user_cmd_rx
            .try_recv()
            .expect("popup Enter on skill should SubmitTask");
        match cmd {
            UserCommand::SubmitTask(task) => {
                assert!(
                    task.contains("<skill name=\"demo\""),
                    "expected skill wrapper, got: {task}"
                );
                assert!(task.contains("Follow the checklist."));
            }
            other => panic!("expected SubmitTask, got {other:?}"),
        }
    }

    /// `/skill disable ` keeps the popup open across the separating space and
    /// offers the skills the verb can act on — and Enter runs it on the
    /// highlighted one instead of only completing the path.
    #[test]
    fn slash_popup_offers_the_skills_a_verb_can_act_on() {
        use crate::widgets::state::SkillEntry;

        let (mut app, _rx) = TestApp::new().into_commands();
        app.skills_data = vec![SkillEntry {
            name: "demo".into(),
            description: "Demo skill".into(),
            body: String::new(),
            dir: String::new(),
            disabled: false,
        }];
        app.input = "/skill disable ".to_string();
        app.input_cursor = app.input.len();
        app.slash_command.active = true;
        app.slash_command.start_pos = 0;
        app.slash_command.selected = 0;

        let paths: Vec<String> = app
            .slash_candidates()
            .into_iter()
            .map(|candidate| candidate.path)
            .collect();
        assert_eq!(paths, ["skill disable demo"]);

        press(&mut app, KeyCode::Enter);

        assert!(
            !app.slash_command.active,
            "Enter ran it, not just completed"
        );
        assert!(app.input.is_empty(), "the command was consumed");
    }

    /// Types `input` one key at a time, exactly as the input box would.
    fn type_keys(app: &mut App, input: &str) {
        let user_cmd_tx = app.user_cmd_tx.clone();
        for c in input.chars() {
            handle_insert_mode(
                app,
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                &user_cmd_tx,
            );
        }
    }

    fn press(app: &mut App, code: KeyCode) {
        let user_cmd_tx = app.user_cmd_tx.clone();
        handle_insert_mode(app, KeyEvent::new(code, KeyModifiers::NONE), &user_cmd_tx);
    }

    #[test]
    fn typing_a_space_keeps_the_popup_while_subcommands_remain() {
        let (mut app, _rx) = TestApp::new().into_commands();

        type_keys(&mut app, "/skill ");

        assert_eq!(app.input, "/skill ");
        assert!(
            app.slash_command.active,
            "`/skill ` still has subcommands to complete"
        );
        let paths: Vec<String> = app
            .slash_candidates()
            .into_iter()
            .map(|candidate| candidate.path)
            .collect();
        assert_eq!(
            paths,
            [
                "skill list",
                "skill reload",
                "skill disable",
                "skill enable"
            ]
        );

        // The next space ends it: `list` is a leaf.
        type_keys(&mut app, "list ");
        assert!(!app.slash_command.active, "the command is finished");
    }

    #[test]
    fn tab_walks_down_nested_subcommands() {
        let (mut app, _rx) = TestApp::new().into_commands();

        type_keys(&mut app, "/plugin ma");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input, "/plugin marketplace ");
        assert!(app.slash_command.active, "one level deeper to go");

        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input, "/plugin marketplace list ");
        assert!(
            !app.slash_command.active,
            "a leaf leaves nothing to complete"
        );
    }

    #[test]
    fn enter_on_a_subcommand_that_needs_a_value_only_completes() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();

        type_keys(&mut app, "/mcp au");
        press(&mut app, KeyCode::Enter);

        assert_eq!(
            app.input, "/mcp auth ",
            "Enter completes `/mcp auth` so the server name can be typed"
        );
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "completing must not run the command"
        );
    }

    #[test]
    fn enter_on_a_complete_subcommand_runs_it() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        app.skills_data = vec![crate::widgets::state::SkillEntry {
            name: "code-reviewer".into(),
            description: "代码审查专家".into(),
            body: String::new(),

            dir: String::new(),
            disabled: false,
        }];

        type_keys(&mut app, "/skill li");
        press(&mut app, KeyCode::Enter);

        assert!(
            app.log
                .items
                .iter()
                .any(|item| item.raw.contains("code-reviewer")),
            "expected the skill table, got: {:?}",
            app.log.items
        );
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "/skill list is local: it must not submit a task"
        );
    }

    /// One running Goal in the panel — the live snapshot the id completion
    /// reads. The panel row shows the title and hides the id, so this is the
    /// only surface that has both.
    fn seed_goal_panel(app: &mut App) {
        use tact_protocol::{GoalCriterionSnapshot, GoalSnapshot, GoalStatusSnapshot};

        app.goal_panel_mut().apply_snapshot(vec![GoalSnapshot {
            id: "216ae6be".into(),
            title: "review code".into(),
            status: GoalStatusSnapshot::Running,
            criteria: vec![GoalCriterionSnapshot {
                id: "c1".into(),
                description: "User accepts the result".into(),
                required: true,
                human: true,
                ..Default::default()
            }],
            ..Default::default()
        }]);
    }

    /// The id is picked from the popup instead of copied out of the log — the
    /// announcement line is the only other place the id is written down.
    #[test]
    fn tab_completes_a_goal_id_and_enter_runs_it() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        seed_goal_panel(&mut app);

        type_keys(&mut app, "/goal show 216");
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.input, "/goal show 216ae6be ");

        press(&mut app, KeyCode::Enter);
        assert!(
            matches!(
                user_cmd_rx.try_recv(),
                Ok(UserCommand::ShowGoal { goal_id }) if goal_id == "216ae6be"
            ),
            "the completed id must be what the command carries"
        );
    }

    /// Enter on the highlighted row runs it directly: `/goal show` takes the id
    /// alone, so the row is complete, not a step.
    #[test]
    fn enter_on_a_goal_row_runs_it_without_a_tab() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        seed_goal_panel(&mut app);

        type_keys(&mut app, "/goal show 216");
        press(&mut app, KeyCode::Enter);

        assert!(
            matches!(
                user_cmd_rx.try_recv(),
                Ok(UserCommand::ShowGoal { goal_id }) if goal_id == "216ae6be"
            ),
            "Enter on a complete row runs it"
        );
    }

    /// `steer` takes the instruction after the id, so Enter stops at the id
    /// rather than sending the verb with no text.
    #[test]
    fn enter_on_a_goal_id_that_still_needs_text_only_completes() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        seed_goal_panel(&mut app);

        type_keys(&mut app, "/goal steer 216");
        press(&mut app, KeyCode::Enter);

        assert_eq!(app.input, "/goal steer 216ae6be ");
        assert!(
            user_cmd_rx.try_recv().is_err(),
            "the instruction is still to be typed"
        );
    }

    #[test]
    fn slash_popup_enter_on_plugin_autocompletes_for_subcommand() {
        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        // Partial query as when picking from the slash palette.
        app.input = "/pl".to_string();
        app.input_cursor = app.input.len();
        app.slash_command.active = true;
        app.slash_command.start_pos = 0;
        app.slash_command.selected = 0;

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert_eq!(
            app.input, "/plugin ",
            "Enter on /plugin should leave `/plugin ` so the user can type list/reload"
        );
        assert_eq!(app.input_cursor, "/plugin ".len());
        // The popup stays open, now offering the subcommands: completing a
        // command that has them is the start of the next step, not the end.
        assert!(app.slash_command.active);
        let candidates: Vec<String> = app
            .slash_candidates()
            .into_iter()
            .map(|candidate| candidate.path)
            .collect();
        assert!(
            candidates.iter().any(|c| c == "plugin list")
                && candidates.iter().any(|c| c == "plugin marketplace"),
            "expected the plugin subcommands, got {candidates:?}"
        );
        assert!(
            !app.log
                .items
                .iter()
                .any(|item| item.raw.starts_with("Usage: /plugin")),
            "must not run bare /plugin yet: {:?}",
            app.log.items
        );
        assert!(user_cmd_rx.try_recv().is_err());
    }

    #[test]
    fn plugin_skill_autocomplete_accepts_namespace_colon() {
        use crate::widgets::state::SkillEntry;

        let (mut app, _user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.skills_data = vec![SkillEntry {
            name: "demo:review".into(),
            description: "Demo review skill".into(),
            body: "Review it.".into(),

            dir: String::new(),
            disabled: false,
        }];

        // Plugin skills keep their `plugin:name` namespace; it is just another
        // token under `/skill`, now that skills are not first-level entries.
        for c in "/skill demo:".chars() {
            handle_insert_mode(
                &mut app,
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                &user_cmd_tx,
            );
        }

        let matches = app.slash_candidates();
        assert!(app.slash_command.active);
        assert!(
            matches
                .iter()
                .any(|candidate| candidate.path == "skill demo:review"),
            "expected the namespaced skill, got {matches:?}"
        );
    }

    #[test]
    fn slash_skill_without_args_invokes() {
        use crate::widgets::state::SkillEntry;

        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.skills_data = vec![SkillEntry {
            name: "demo".into(),
            description: "Demo skill".into(),
            body: "Follow the checklist.".into(),

            dir: String::new(),
            disabled: false,
        }];
        app.input = "/demo".to_string();
        app.input_cursor = app.input.len();

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(matches!(app.status, Status::Planning));
        assert!(app.input.is_empty());
        match user_cmd_rx.try_recv().expect("SubmitTask") {
            UserCommand::SubmitTask(task) => {
                assert!(task.contains("<skill name=\"demo\""));
                assert!(task.contains("Follow the checklist."));
                assert!(!task.contains("ARGUMENTS:"));
            }
            other => panic!("expected SubmitTask, got {other:?}"),
        }
        assert!(
            app.log.items.iter().any(|item| item.raw.contains("/demo")),
            "user bubble should show slash command"
        );
    }

    #[test]
    fn slash_skill_with_args_appends_arguments() {
        use crate::widgets::state::SkillEntry;

        let (mut app, mut user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.skills_data = vec![SkillEntry {
            name: "demo".into(),
            description: "Demo skill".into(),
            body: "Follow the checklist.".into(),

            dir: String::new(),
            disabled: false,
        }];
        app.input = "/demo fix auth".to_string();
        app.input_cursor = app.input.len();

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(matches!(app.status, Status::Planning));
        match user_cmd_rx.try_recv().expect("SubmitTask") {
            UserCommand::SubmitTask(task) => {
                assert!(task.contains("ARGUMENTS: fix auth"));
            }
            other => panic!("expected SubmitTask, got {other:?}"),
        }
        assert!(
            app.log
                .items
                .iter()
                .any(|item| item.raw.contains("/demo fix auth")),
            "user bubble should show slash + args"
        );
    }

    #[test]
    fn slash_popup_esc_closes_without_clearing_input() {
        let (mut app, _user_cmd_rx) = TestApp::new().into_commands();
        let user_cmd_tx = app.user_cmd_tx.clone();
        app.input = "/he".to_string();
        app.input_cursor = app.input.len();
        app.slash_command.active = true;
        app.slash_command.start_pos = 0;

        handle_insert_mode(
            &mut app,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &user_cmd_tx,
        );

        assert!(!app.slash_command.active, "Esc should dismiss slash popup");
        assert_eq!(app.input, "/he", "Esc should keep typed input");
    }

    #[test]
    fn insert_transcript_at_unicode_cursor_with_separator() {
        let mut input = "你好世界".to_string();
        let mut cursor = "你好".len();
        insert_transcript(&mut input, &mut cursor, "请检查代码");
        assert_eq!(input, "你好 请检查代码世界");
        assert_eq!(cursor, "你好 请检查代码".len());
    }

    #[test]
    fn insert_transcript_preserves_newlines_and_does_not_execute_slash_text() {
        let mut input = "prefix\n".to_string();
        let mut cursor = input.len();
        insert_transcript(&mut input, &mut cursor, "/help\n下一行");
        assert_eq!(input, "prefix\n/help\n下一行");
    }

    #[test]
    fn blank_transcript_is_noop_and_invalid_cursor_is_clamped_to_boundary() {
        let mut input = "ab".to_string();
        let mut cursor = 1;
        insert_transcript(&mut input, &mut cursor, "   ");
        assert_eq!(input, "ab");
        assert_eq!(cursor, 1);

        let mut input = "你好".to_string();
        let mut cursor = 3;
        insert_transcript(&mut input, &mut cursor, "X");
        assert_eq!(input, "你 X好");
        assert_eq!(cursor, 5);
    }
}
