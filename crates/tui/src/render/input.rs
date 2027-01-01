//! Input box / command line — app-layer wrappers.
//!
//! The rendering moved verbatim into `agent_tui_kit::render::input` (pure
//! `&RenderCtx`). This module keeps the `&mut App` prepare phase (caret-scroll
//! adjustment, `[Cancel]` hit area, voice button hit area) plus the
//! App-integration tests that render through the wrapper.

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use agent_tui_kit::render::input as kit_input;

use super::slash_style::skill_name_set;
use crate::widgets::state::{App, InputMode, VoicePhase};

/// Render the input box (insert mode) or command line (palette mode).
pub(crate) fn render_input_box(frame: &mut Frame, area: Rect, app: &mut App) {
    if app.input_mode == InputMode::Palette {
        render_command_line(frame, area, app);
        return;
    }

    // The agent's next-prompt line owns the top row; the kit owns the rest.
    let content_area = if app.prompt_suggestion_lines() == 0 {
        area
    } else {
        render_prompt_suggestions(frame, Rect::new(area.x, area.y, area.width, 1), app);
        Rect::new(
            area.x,
            area.y + 1,
            area.width,
            area.height.saturating_sub(1),
        )
    };

    // Codex-style queued messages: the hint + "↳ message" rows sit above the
    // bordered input box, which shrinks to the remaining height.
    let pending_lines = if app.pending_messages.is_empty() {
        0
    } else {
        (1 + app.pending_messages.len()).min(4) as u16
    };
    let input_area = if pending_lines == 0 {
        content_area
    } else {
        Rect::new(
            content_area.x,
            content_area.y + pending_lines,
            content_area.width,
            content_area.height.saturating_sub(pending_lines),
        )
    };

    // Prepare: keep the caret visible (mutable — the kit render pass is pure).
    let inner_width = input_area.width.saturating_sub(2).max(1) as usize;
    let (cursor_display_line, _) =
        kit_input::caret_display_line(&app.input, app.input_cursor, inner_width);
    let visible_lines = input_area.height.saturating_sub(2) as usize;
    if cursor_display_line < app.input_scroll as usize {
        app.input_scroll = cursor_display_line as u16;
    } else if cursor_display_line >= app.input_scroll as usize + visible_lines {
        app.input_scroll = (cursor_display_line - visible_lines + 1) as u16;
    }

    // Prepare: voice button hit area (app-layer extension).
    update_voice_button_area(app, input_area);

    let ctx = app.render_ctx();
    let skill_names = skill_name_set(&app.skills_data);
    let cancel_area = kit_input::render_input_box(frame, content_area, &ctx, &skill_names);
    app.set_cancel_button_area(cancel_area);
    // Deliberately **not** `set_scroll_back_area` here: this runs after the Log
    // panel, and the pill on its bottom border owns that hit area. Writing it
    // from here would clobber the pill with an empty rect every frame.
}

/// Render command-line input (Palette mode).
pub(crate) fn render_command_line(frame: &mut Frame, area: Rect, app: &App) {
    let ctx = app.render_ctx();
    kit_input::render_command_line(frame, area, &ctx);
}

/// Draw the agent's next-prompt hint above the input box.
///
/// One dim line, at most two candidates: a terminal cannot offer the desktop's
/// chips, and the full list would push the input off screen. `Tab` accepts the
/// first; the hint says so.
fn render_prompt_suggestions(frame: &mut Frame, area: Rect, app: &App) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let width = area.width.saturating_sub(2) as usize;
    if width == 0 {
        return;
    }
    let suggestions = app
        .prompt_suggestions
        .iter()
        .take(2)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("  ·  ");
    let text = super::util::truncate_to_width(&format!("↳ {suggestions}  (Tab)"), width);
    let theme = app.theme;
    let line = Line::from(Span::styled(
        text,
        Style::default()
            .fg(theme.muted)
            .bg(theme.input_box_bg)
            .add_modifier(Modifier::DIM),
    ));
    frame.render_widget(
        Paragraph::new(line).style(Style::default().bg(theme.input_box_bg)),
        area,
    );
}

fn update_voice_button_area(app: &mut App, area: Rect) {
    if matches!(app.voice.phase, VoicePhase::Disabled) {
        app.mouse.chrome.set_voice_button(Rect::default());
        return;
    }
    let label = app.voice_button_label();
    let width = unicode_width::UnicodeWidthStr::width(label.as_str()) as u16;
    if width == 0 {
        app.mouse.chrome.set_voice_button(Rect::default());
        return;
    }
    // Centered Block title: starts at left_border + (inner_width - label_w) / 2.
    let inner_width = area.width.saturating_sub(2);
    let x = area
        .x
        .saturating_add(1)
        .saturating_add(inner_width.saturating_sub(width) / 2);
    app.mouse
        .chrome
        .set_voice_button(Rect::new(x, area.y, width, 1));
}

#[cfg(test)]
mod render_tests {
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};

    use super::{
        super::test_harness::{buffer_text, make_app},
        render_input_box,
    };
    use crate::widgets::state::{App, InputMode, SkillEntry, Status, VoicePhase, VoiceState};

    /// Draw the input box and return its text plus the buffer, so a test can
    /// assert on styling as well as content.
    fn draw_input(app: &mut App, width: u16) -> (String, ratatui::buffer::Buffer) {
        let backend = TestBackend::new(width, 5);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| render_input_box(frame, Rect::new(0, 0, width, 5), app))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        (buffer_text(&buffer), buffer)
    }

    // Scroll-back tests moved to `layout.rs` — the pill is drawn on the Log
    // panel's bottom border row (C-tier overlay), not on the input box border.

    /// Narrow input boxes keep their own title: the hint yields.
    #[test]
    fn a_narrow_input_box_does_not_show_the_hint() {
        let mut app = make_app();
        app.log_scroll.follow = false;

        let (text, _) = draw_input(&mut app, 60);

        assert!(
            !text.contains("Back to bottom"),
            "below the minimum width the hint would overwrite the title:\n{text}"
        );
        assert!(text.contains("Input"), "the title is still there:\n{text}");
    }

    #[test]
    fn next_prompt_hint_renders_above_the_input() {
        let mut app = make_app();
        app.status = Status::Done;
        app.prompt_suggestions = vec!["Review the diff".into(), "Run the tests".into()];

        let (text, _) = draw_input(&mut app, 80);

        assert!(text.contains("Review the diff"), "{text}");
        assert!(text.contains("Run the tests"), "{text}");
        assert!(text.contains("(Tab)"), "{text}");
    }

    #[test]
    fn next_prompt_hint_yields_to_typing() {
        let mut app = make_app();
        app.status = Status::Done;
        app.prompt_suggestions = vec!["Review the diff".into()];
        app.input = "typing".into();
        app.input_cursor = app.input.len();

        let (text, _) = draw_input(&mut app, 80);

        assert!(
            !text.contains("Review the diff"),
            "a non-empty draft owns the input area:\n{text}"
        );
    }

    /// The hint advertises `Tab`, and only Insert binds Tab to accept. Normal
    /// mode's Tab cycles the trajectory tab, and Palette renders the command
    /// line instead of the input box, so neither may draw the hint.
    #[test]
    fn next_prompt_hint_requires_insert_mode() {
        let mut app = make_app();
        app.status = Status::Done;
        app.prompt_suggestions = vec!["Review the diff".into()];

        app.input_mode = InputMode::Normal;
        let (text, _) = draw_input(&mut app, 80);
        assert!(!text.contains("Review the diff"), "normal mode:\n{text}");

        app.input_mode = InputMode::Palette;
        let (text, _) = draw_input(&mut app, 80);
        assert!(!text.contains("Review the diff"), "palette mode:\n{text}");

        app.input_mode = InputMode::Insert;
        let (text, _) = draw_input(&mut app, 80);
        assert!(text.contains("Review the diff"), "insert mode:\n{text}");
    }

    /// Only a settled, non-slash composer shows the hint.
    #[test]
    fn next_prompt_hint_waits_for_a_settled_composer() {
        let mut app = make_app();
        app.prompt_suggestions = vec!["Review the diff".into()];

        app.status = Status::Planning;
        let (text, _) = draw_input(&mut app, 80);
        assert!(!text.contains("Review the diff"), "planning:\n{text}");

        app.status = Status::Executing {
            current_step: 0,
            total: 1,
        };
        let (text, _) = draw_input(&mut app, 80);
        assert!(!text.contains("Review the diff"), "executing:\n{text}");

        app.status = Status::Idle;
        app.slash_command.active = true;
        let (text, _) = draw_input(&mut app, 80);
        assert!(!text.contains("Review the diff"), "slash popup:\n{text}");

        app.slash_command.active = false;
        let (text, _) = draw_input(&mut app, 80);
        assert!(text.contains("Review the diff"), "idle insert:\n{text}");
    }

    #[test]
    fn input_box_renders_multiline_content() {
        let mut app = make_app();
        app.input = "line one\nline two".into();
        app.input_cursor = app.input.len();

        let backend = TestBackend::new(80, 5);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| render_input_box(frame, Rect::new(0, 0, 80, 5), &mut app))
            .expect("draw");

        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains("line one"), "multiline input visible: {text}");
    }

    #[test]
    fn input_box_soft_wraps_overlong_line() {
        let mut app = make_app();
        app.input = "x".repeat(100);
        app.input_cursor = app.input.len();

        // Inner width = 38; 100 chars wrap into 38+38+24 = 3 display rows.
        let backend = TestBackend::new(40, 5);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| render_input_box(frame, Rect::new(0, 0, 40, 5), &mut app))
            .expect("draw");

        let buf = terminal.backend().buffer();
        // Content rows sit between the left/right border cells (row 0/39),
        // so count the 'x' glyphs rather than trimming.
        let row1: String = (0..40).map(|x| buf[(x, 1)].symbol().to_string()).collect();
        let row2: String = (0..40).map(|x| buf[(x, 2)].symbol().to_string()).collect();
        let row3: String = (0..40).map(|x| buf[(x, 3)].symbol().to_string()).collect();
        assert_eq!(row1.matches('x').count(), 38, "first wrap row full");
        assert_eq!(row2.matches('x').count(), 38, "second wrap row full");
        assert_eq!(row3.matches('x').count(), 24, "tail wrap row");
    }

    #[test]
    fn input_box_scrolls_to_caret_on_wrapped_line() {
        let mut app = make_app();
        app.input = "y".repeat(200); // inner width 38 → 6 display rows
        app.input_cursor = app.input.len();

        // Height 3 → only 1 visible content row; caret on the last row forces
        // scroll to the bottom.
        let backend = TestBackend::new(40, 3);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| render_input_box(frame, Rect::new(0, 0, 40, 3), &mut app))
            .expect("draw");

        assert_eq!(app.input_scroll, 5, "scrolled so caret row is visible");
        let buf = terminal.backend().buffer();
        let row: String = (0..40).map(|x| buf[(x, 1)].symbol().to_string()).collect();
        assert_eq!(row.matches('y').count(), 10, "tail row 200-5*38=10");
    }

    #[test]
    fn input_box_renders_skill_and_args() {
        let mut app = make_app();
        app.skills_data = vec![SkillEntry {
            name: "demo-test".into(),
            description: "d".into(),
            body: "body".into(),

            dir: String::new(),
            disabled: false,
        }];
        app.input = "/demo-test hi".into();
        app.input_cursor = app.input.len();

        let backend = TestBackend::new(80, 5);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| render_input_box(frame, Rect::new(0, 0, 80, 5), &mut app))
            .expect("draw");

        let buf = terminal.backend().buffer();
        let text = buffer_text(buf);
        assert!(text.contains("/demo-test"), "skill visible: {text}");
        assert!(text.contains("hi"), "args visible: {text}");

        // Find cells for skill vs arg and assert different fg.
        let mut skill_fg = None;
        let mut arg_fg = None;
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let cell = &buf[(x, y)];
                if cell.symbol() == "/" && skill_fg.is_none() {
                    // start of /demo-test
                    skill_fg = cell.style().fg;
                }
            }
        }
        // Scan the content row for 'h' of "hi" after skill
        'outer: for y in 0..buf.area.height {
            let mut row = String::new();
            for x in 0..buf.area.width {
                row.push_str(buf[(x, y)].symbol());
            }
            if let Some(pos) = row.find("/demo-test hi") {
                let skill_x = pos as u16;
                let arg_x = (pos + "/demo-test ".len()) as u16;
                skill_fg = buf[(skill_x, y)].style().fg;
                arg_fg = buf[(arg_x, y)].style().fg;
                break 'outer;
            }
        }
        assert!(skill_fg.is_some() && arg_fg.is_some());
        assert_ne!(
            skill_fg, arg_fg,
            "skill and args should use different fg colors"
        );
    }

    #[test]
    fn input_box_renders_recording_elapsed_time() {
        let mut app = make_app();
        app.voice.phase = VoicePhase::Recording {
            started_at: std::time::Instant::now() - std::time::Duration::from_secs(8),
        };

        let backend = TestBackend::new(100, 5);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| render_input_box(frame, Rect::new(0, 0, 100, 5), &mut app))
            .expect("draw");

        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains("00:08"), "recording elapsed label: {text}");
    }

    #[test]
    fn input_box_renders_pending_block_above_input() {
        let mut app = make_app();
        app.status = crate::widgets::state::Status::Executing {
            current_step: 0,
            total: 1,
        };
        app.queue_pending_message("fix the auth bug".into(), "fix the auth bug".into());

        // Height = hint row + 1 message row + input box (2 border + 1 content).
        let backend = TestBackend::new(80, 5);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| render_input_box(frame, Rect::new(0, 0, 80, 5), &mut app))
            .expect("draw");

        let text = buffer_text(terminal.backend().buffer());
        assert!(
            text.contains("Message will be submitted after the current task"),
            "pending hint visible: {text}"
        );
        let hint_line = text
            .lines()
            .find(|line| line.contains(app.msgs().pending_submit_hint))
            .expect("pending hint must be rendered on one line");
        let expected_hint_with_cancel = format!("{} [Cancel]", app.msgs().pending_submit_hint);
        assert!(
            hint_line.contains(&expected_hint_with_cancel),
            "Cancel must immediately follow the hint text: {hint_line:?}"
        );
        assert!(
            text.contains("↳ fix the auth bug"),
            "pending message row visible: {text}"
        );
        assert!(
            text.contains("[Cancel]"),
            "cancel button visible on wide enough terminal: {text}"
        );
        assert!(
            !app.mouse.chrome.pending_cancel().is_empty(),
            "render must record the cancel button hit area"
        );
        assert!(text.contains("Type a task"), "input box still rendered");
        // Pending block rows must carry the input-box background (no shadow).
        let buf = terminal.backend().buffer();
        for x in 0..buf.area.width {
            for y in 0..2 {
                assert_eq!(
                    buf[(x, y)].style().bg,
                    Some(app.theme.input_box_bg),
                    "pending row {y} col {x} must paint its own background"
                );
            }
        }
    }

    #[test]
    fn steer_mode_busy_submit_renders_no_pending_block() {
        let mut app = make_app();
        app.prompt_queue = tact::config::PromptQueueMode::Steer;
        app.status = crate::widgets::state::Status::Planning;
        app.queue_pending_message("should not be here".into(), "should not be here".into());
        // Simulate a steer-mode submit dropping the legacy queue.
        app.clear_pending_messages();
        crate::handlers::submit_while_busy(&mut app, "steer now".into(), "steer now".into());

        let backend = TestBackend::new(80, 5);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| render_input_box(frame, Rect::new(0, 0, 80, 5), &mut app))
            .expect("draw");

        let text = buffer_text(terminal.backend().buffer());
        assert!(
            !text.contains(app.msgs().pending_submit_hint),
            "steer mode must not show a queue hint: {text}"
        );
        assert!(
            text.contains("Type a task"),
            "input box still rendered: {text}"
        );
    }

    #[test]
    fn input_box_pending_button_hidden_on_narrow_terminal() {
        let mut app = make_app();
        app.status = crate::widgets::state::Status::Planning;
        app.queue_pending_message("narrow".into(), "narrow".into());

        // Too narrow for the hint + button: button must be hidden and the hit
        // area cleared.
        let backend = TestBackend::new(30, 5);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| render_input_box(frame, Rect::new(0, 0, 30, 5), &mut app))
            .expect("draw");

        let text = buffer_text(terminal.backend().buffer());
        assert!(
            !text.contains("[Cancel]"),
            "button must be hidden on narrow terminals: {text}"
        );
        assert!(
            app.mouse.chrome.pending_cancel().is_empty(),
            "cancel hit area must be cleared when the button is hidden"
        );
    }

    #[test]
    fn input_box_pending_block_truncates_long_messages() {
        let mut app = make_app();
        app.status = crate::widgets::state::Status::Planning;
        app.queue_pending_message("x".repeat(200), "x".repeat(200));

        let backend = TestBackend::new(40, 5);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| render_input_box(frame, Rect::new(0, 0, 40, 5), &mut app))
            .expect("draw");

        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains('…'), "overlong pending message ellipsized");
        assert!(
            !text.contains("xxxxx".repeat(20).as_str()),
            "pending message must not overflow the width"
        );
    }
    #[test]
    fn input_box_keeps_top_border_between_title_and_voice() {
        let mut app = make_app();
        app.voice = VoiceState::idle_visible_for_tests();

        // Wide enough that the centered Voice title does not collide with the left title.
        let backend = TestBackend::new(120, 5);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| render_input_box(frame, Rect::new(0, 0, 120, 5), &mut app))
            .expect("draw");

        let buf = terminal.backend().buffer();
        let y = 0u16;
        let mut row = String::new();
        for x in 0..buf.area.width {
            row.push_str(buf[(x, y)].symbol());
        }
        // Border glyphs must remain between left title and Voice. Space-padded
        // titles with a background used to overwrite this segment.
        let title = app.msgs().input_box_title;
        let voice = if row.contains("Voice") {
            "Voice"
        } else {
            "语音"
        };
        let after_title = row.find(title.trim()).expect("input title") + title.trim().len();
        let voice_at = row.find(voice).expect("voice label");
        assert!(
            voice_at > after_title,
            "voice should sit after title:\n{row}"
        );
        let between = &row[after_title..voice_at];
        assert!(
            between.chars().any(|c| c == '─' || c == '━' || c == '-'),
            "top border between title and voice must not be eaten:\n{row}"
        );
    }

    #[test]
    fn input_box_renders_voice_button_when_enabled() {
        let mut app = make_app();
        app.voice = VoiceState::idle_visible_for_tests();

        let backend = TestBackend::new(80, 5);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| render_input_box(frame, Rect::new(0, 0, 80, 5), &mut app))
            .expect("draw");

        let text = buffer_text(terminal.backend().buffer());
        assert!(
            text.contains("Voice") || text.contains("语音"),
            "voice label: {text}"
        );
        assert!(!app.mouse.chrome.voice_button().is_empty());
        assert!(matches!(app.voice.phase, VoicePhase::Idle));
    }
}
