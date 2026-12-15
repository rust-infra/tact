//! Log panel render coverage: P0 interaction, P1 content shapes, P2 chrome/edge cases.

use std::collections::HashMap;

use ratatui::{Terminal, backend::TestBackend, style::Modifier, text::Line};
use tact_protocol::{AgentUpdate, PlanStep, StepStatus, ThinkingChunk, ToolPresentationInfo};

use super::log::render_log_panel;
use super::test_harness::{
    buffer_has_bg, buffer_has_modifier, buffer_text, make_app, render_log_panel_terminal,
    render_log_panel_text,
};
use crate::test_fixtures::StepCall;
use crate::widgets::state::{App, LogItemKind, LogSelection, Status};
use crate::widgets::tool_widget::TOOL_HEADER_ROWS;
use agent_tui_kit::render::stats_line::{MASCOT_LEFT, MASCOT_RIGHT};
use agent_tui_kit::widgets::button::Button;

/// Is this a mascot glyph rather than row ink? The live stats row spends its
/// padding on a walking critter (`stats_line::mascot_cells`), so anything that
/// measures that row's *text* has to skip these.
fn is_mascot_glyph(cell: &ratatui::buffer::Cell) -> bool {
    matches!(
        cell.symbol().chars().next(),
        Some(MASCOT_LEFT | MASCOT_RIGHT)
    )
}

fn seed_many_numbered_lines(app: &mut App, count: usize) {
    for i in 0..count {
        app.add_system_message(format!("log-row-{i:02}"));
    }
}

/// A finished `spawn_subagent` with many lines: the one successful tool left
/// that keeps a tall content card (commands, reads, writes and edits collapse to
/// their two header rows).
fn seed_tall_subagent_tool(app: &mut App, line_count: usize) {
    let output: String = (1..=line_count)
        .map(|n| format!("child-out-{n:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
        "audit the repo",
        "spawn_subagent",
        "sub-tall",
        HashMap::from([("prompt".to_string(), "audit the repo".to_string())]),
    )));
    app.handle_agent_update(
        StepCall::new(0, "sub-tall", "spawn_subagent", "audit the repo").started(),
    );
    app.handle_agent_update(
        StepCall::new(0, "sub-tall", "spawn_subagent", "audit the repo")
            .detail(output)
            .duration_us(100)
            .finished(),
    );
}

fn line_column_of(rendered: &str, needle: &str) -> Option<usize> {
    rendered.lines().find_map(|line| line.find(needle))
}

fn line_index_of(rendered: &str, needle: &str) -> Option<usize> {
    rendered.lines().position(|line| line.contains(needle))
}

fn buffer_column_of(buffer: &ratatui::buffer::Buffer, needle: &str) -> Option<u16> {
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            let suffix: String = (x..buffer.area.width)
                .map(|col| buffer[(col, y)].symbol())
                .collect();
            if suffix.starts_with(needle) {
                return Some(x);
            }
        }
    }
    None
}

fn buffer_cell_of(buffer: &ratatui::buffer::Buffer, needle: &str) -> Option<(u16, u16)> {
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            let suffix: String = (x..buffer.area.width)
                .map(|col| buffer[(col, y)].symbol())
                .collect();
            if suffix.starts_with(needle) {
                return Some((x, y));
            }
        }
    }
    None
}

// ── P0: selection, scroll ───────────────────────────────────────────────────

#[test]
fn log_line_selection_applies_reversed_modifier() {
    let mut app = make_app();
    app.add_system_message("select this entire line".into());
    let raw = app.log.items[0].raw.clone();
    app.mouse.log_selection = Some(LogSelection::full_message(0, raw.len()));

    let terminal = render_log_panel_terminal(&mut app, 80, 16);
    assert!(
        buffer_has_modifier(terminal.backend().buffer(), Modifier::REVERSED),
        "line selection should apply REVERSED modifier in log buffer"
    );
}

#[test]
fn log_partial_selection_applies_reversed_modifier() {
    let mut app = make_app();
    app.add_system_message("alpha beta gamma".into());
    app.mouse.log_selection = Some(LogSelection::span(0, 6, 10));

    let terminal = render_log_panel_terminal(&mut app, 80, 16);
    assert!(
        buffer_has_modifier(terminal.backend().buffer(), Modifier::REVERSED),
        "word selection should apply REVERSED modifier in log buffer"
    );
}

#[test]
fn log_scroll_offset_hides_early_lines() {
    let mut app = make_app();
    seed_many_numbered_lines(&mut app, 40);

    app.log_scroll.visual_top = 0;
    let top = render_log_panel_text(&mut app, 60, 10);
    assert!(
        top.contains("log-row-00"),
        "at offset 0 the first row should be visible, got:\n{top}"
    );

    app.log_scroll.visual_top = usize::MAX;
    let bottom = render_log_panel_text(&mut app, 60, 10);
    assert!(
        !bottom.contains("log-row-00"),
        "scrolled to bottom should hide the first row, got:\n{bottom}"
    );
    assert!(
        bottom.contains("log-row-39") || bottom.contains("log-row-38"),
        "scrolled to bottom should show the last rows, got:\n{bottom}"
    );
}

/// A tall table is the one cell the log steps inside rather than over. It used
/// to step half a screen there, which moved the line under the reader's eye by
/// seven and crossed a 121-row table in 16 presses. One `j` is one line.
#[test]
fn a_press_moves_one_line_inside_a_tall_table() {
    let mut app = make_app();
    let mut md = String::from("| Name | Description |\n| --- | --- |\n");
    for i in 0..40 {
        md.push_str(&format!(
            "| row-{i:02} | a long description that must wrap inside the table cell |\n"
        ));
    }
    app.append_markdown(md);

    let (width, height) = (56u16, 16u16);
    let _ = render_log_panel_text(&mut app, width, height);
    app.scroll_log_to_top();
    let _ = render_log_panel_text(&mut app, width, height);

    // Fixture: the table must be taller than the viewport, or it is a short
    // row and this test would be about the wrong branch.
    let total = *app.log_scroll.visual_starts().last().expect("cache built");
    let viewport = app.log_scroll.height as usize;
    assert!(
        total > viewport,
        "fixture: the table must be a tall cell, got {total} rows in {viewport}"
    );

    // Drive the real key, not the step constant: the bug was what `j` did, and
    // a test that calls `scroll_log_down` cannot see the key handler change.
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    app.input_mode = crate::widgets::state::InputMode::Normal;
    let mut prev = app.log_viewport_top();
    let mut deltas = Vec::new();
    for _ in 0..20 {
        crate::handlers::handle_normal_mode(
            &mut app,
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char('j'),
                crossterm::event::KeyModifiers::empty(),
            ),
            &tx,
        );
        let _ = render_log_panel_text(&mut app, width, height);
        let v = app.log_viewport_top();
        if v == prev {
            break;
        }
        deltas.push(v - prev);
        prev = v;
    }
    assert!(
        deltas.iter().all(|&d| d == 1),
        "every press inside the table must move one line, got {deltas:?}"
    );
    assert!(
        deltas.len() >= 15,
        "a table of {total} rows needs many presses at one line each, got {}",
        deltas.len()
    );
}

/// Wrapped rows are stepped through, not taken whole.
///
/// A four-line paragraph is four presses, in either direction. The log used to
/// jump from row boundary to row boundary, so one press moved the viewport by
/// the height of the row it left, and going up it visibly skipped lines.
///
/// The assertion is on the rendered screen: the marker row slides up by exactly
/// one line per press, then back down by one, while the rows around it wrap.
#[test]
fn a_press_moves_one_line_through_wrapped_rows_both_ways() {
    let mut app = make_app();
    for i in 0..6 {
        app.add_system_message(format!(
            "above-{i:02} a body long enough to wrap into several visual lines here"
        ));
    }
    app.add_system_message("MARKER".into());
    for i in 0..6 {
        app.add_system_message(format!(
            "below-{i:02} a body long enough to wrap into several visual lines here"
        ));
    }

    let (width, height) = (40u16, 14u16);
    let _ = render_log_panel_text(&mut app, width, height);
    app.scroll_log_to_top();
    let rendered = render_log_panel_text(&mut app, width, height);

    // Fixture: a row is several visual lines, or this test is about nothing.
    let total = *app.log_scroll.visual_starts().last().expect("cache built");
    assert!(
        total > 2 * app.log_scroll.height as usize,
        "fixture: the log must overflow the viewport, got {total} lines"
    );

    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    app.input_mode = crate::widgets::state::InputMode::Normal;
    let press = |app: &mut App, ch: char| {
        crate::handlers::handle_normal_mode(
            app,
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char(ch),
                crossterm::event::KeyModifiers::empty(),
            ),
            &tx,
        );
        let _ = render_log_panel_text(app, width, height);
    };

    // Walk down until the marker is on screen, then record its row.
    let mut marker_row = line_index_of(&rendered, "MARKER");
    let mut down = Vec::new();
    for _ in 0..12 {
        press(&mut app, 'j');
        let text = render_log_panel_text(&mut app, width, height);
        let Some(row) = line_index_of(&text, "MARKER") else {
            break;
        };
        if let Some(prev) = marker_row {
            down.push(prev - row);
        }
        marker_row = Some(row);
    }
    let mut up = Vec::new();
    for _ in 0..12 {
        press(&mut app, 'k');
        let text = render_log_panel_text(&mut app, width, height);
        let Some(row) = line_index_of(&text, "MARKER") else {
            break;
        };
        if let Some(prev) = marker_row {
            up.push(row - prev);
        }
        marker_row = Some(row);
    }

    assert!(
        down.len() >= 4 && down.iter().all(|&d| d == 1),
        "the marker must slide up one line per press down, got {down:?}"
    );
    assert!(
        up.len() >= 4 && up.iter().all(|&d| d == 1),
        "the marker must slide down one line per press up, got {up:?}"
    );
}

#[test]
fn tall_markdown_cell_is_fully_traversable() {
    // Regression: a whole-Markdown message taller than the viewport (a long
    // `/skill list` table) used to be reachable only at its top/bottom; the
    // middle rows could never be scrolled into view.
    let mut app = make_app();
    let mut md = String::from("## Big table\n\n| Row | V |\n| --- | --- |\n");
    for i in 0..60 {
        if i > 0 {
            md.push_str("| --- | --- |\n");
        }
        md.push_str(&format!("| row-{i:02} | v |\n"));
    }
    app.append_markdown(md);

    // 60x10 terminal → 8 content lines for the bordered panel.
    let _ = render_log_panel_text(&mut app, 60, 10);
    app.scroll_log_to_top();

    let step = crate::widgets::state::app::scroll::LOG_LINE_STEP;
    let mut seen_top = false;
    let mut seen_mid = false;
    let mut seen_bottom = false;
    for _ in 0..200 {
        let text = render_log_panel_text(&mut app, 60, 10);
        seen_top |= text.contains("row-00");
        seen_mid |= text.contains("row-30");
        seen_bottom |= text.contains("row-59");
        if seen_top && seen_mid && seen_bottom {
            break;
        }
        app.scroll_log_down(step);
    }
    assert!(
        seen_top && seen_mid && seen_bottom,
        "tall cell rows unreachable: top={seen_top} mid={seen_mid} bottom={seen_bottom}"
    );

    // Traverse back up: the first row must be reachable again.
    let mut back_to_top = false;
    for _ in 0..200 {
        let text = render_log_panel_text(&mut app, 60, 10);
        if text.contains("row-00") {
            back_to_top = true;
            break;
        }
        app.scroll_log_up(step);
    }
    assert!(back_to_top, "scrolling up must return to the first row");
}

// ── P1: message shapes, separators, wrap, stream ─────────────────────────────

#[test]
fn log_user_message_shows_prefix() {
    let mut app = make_app();
    app.add_user_message("hello from user".into());

    let text = render_log_panel_text(&mut app, 80, 16);
    assert!(
        text.contains("💬") && text.contains("hello from user"),
        "user messages should render with 💬 prefix, got:\n{text}"
    );
}

#[test]
fn log_mixed_categories_render_user_and_assistant() {
    let mut app = make_app();
    app.add_user_message("user task".into());
    app.handle_agent_update(AgentUpdate::StreamChunk("assistant reply".into()));

    let text = render_log_panel_text(&mut app, 80, 20);
    assert!(
        text.contains("user task") && text.contains("assistant reply"),
        "log should render both user and assistant content after category gap, got:\n{text}"
    );
    let user_line = line_index_of(&text, "user task").expect("user line");
    let assistant_line = line_index_of(&text, "assistant reply").expect("assistant line");
    assert!(
        assistant_line >= user_line + 2,
        "assistant message should have a blank line after the user message (user={user_line}, assistant={assistant_line})"
    );
}

/// A reasoning line and the reply under it start on the same column.
///
/// The card is kept **live** here on purpose: a finished card draws only its
/// status row, so there would be no reasoning line left to measure. The live
/// body is the one that has to line up with prose.
#[test]
fn log_assistant_reply_aligns_with_thinking_indent() {
    let mut app = make_app();
    app.add_user_message("user task".into());
    app.handle_agent_update(AgentUpdate::ThinkingChunk(ThinkingChunk::Delta(
        "thinking reference".into(),
    )));
    app.add_system_message("final assistant reply".into());

    let terminal = render_log_panel_terminal(&mut app, 80, 20);
    let buffer = terminal.backend().buffer();
    let thinking_x = buffer_column_of(buffer, "thinking reference").expect("thinking line");
    let assistant_x = buffer_column_of(buffer, "final assistant reply").expect("assistant line");
    let user_x = buffer_column_of(buffer, "💬").expect("user line");

    assert_eq!(
        assistant_x, thinking_x,
        "normal assistant replies should align with Thinking body text"
    );
    assert!(
        user_x < assistant_x,
        "user messages should stay left of the indented assistant reply"
    );
}

#[test]
fn log_task_end_separator_renders_solid_rule() {
    let mut app = make_app();
    app.add_system_message("task body".into());
    app.task_start_time = Some(chrono::Local::now() - chrono::Duration::seconds(65));
    app.add_task_end_separator();

    let text = render_log_panel_text(&mut app, 60, 12);
    assert!(
        text.contains('─'),
        "task-end separator should render solid rule, got:\n{text}"
    );
    // The frozen seconds stay in the sentinel (and reach the task-stats row),
    // but the rule itself no longer draws them: the number is already on the
    // stats row below and in the bottom bar's turn segment.
    assert!(
        !text.contains("Elapsed"),
        "the rule must not draw an elapsed label, got:\n{text}"
    );
    assert_eq!(
        app.last_prompt_elapsed_secs,
        Some(65),
        "the turn's wall clock must still be frozen for the stats row"
    );
}

/// A finished card still states how much reasoning there was, even though it
/// draws none of it: the line count is the only thing left saying "there is
/// more behind this button".
#[test]
fn log_thinking_title_shows_the_reasoning_size_when_folded() {
    let mut app = make_app();
    for i in 1..=6 {
        app.handle_agent_update(AgentUpdate::ThinkingChunk(ThinkingChunk::Delta(format!(
            "reason line {i}\n"
        ))));
    }
    app.handle_agent_update(AgentUpdate::StreamChunk("final answer".into()));

    let text = render_log_panel_text(&mut app, 100, 24);
    assert!(
        text.contains("6 lines"),
        "a folded card with six reasoning lines must say so, got:\n{text}"
    );
    assert!(
        text.contains("Thought") && text.contains("Open"),
        "the folded card is its status row, got:\n{text}"
    );
}

#[test]
fn active_thinking_card_renders_a_three_line_tail_without_source_rows() {
    let mut app = make_app();
    app.handle_agent_update(AgentUpdate::ThinkingChunk(ThinkingChunk::Delta(
        "one\ntwo\nthree\nfour\n".into(),
    )));

    let text = render_log_panel_text(&mut app, 100, 24);
    assert!(text.contains("two") && text.contains("four"), "{text}");
    assert!(!text.contains("│ one"), "{text}");
    assert!(!text.contains("one\n"), "{text}");
}

#[test]
fn log_sys_tool_message_uses_extra_indent() {
    let mut app = make_app();
    app.append_msg(
        ratatui::text::Line::from("plain assistant"),
        "plain assistant".into(),
        LogItemKind::AssistantMarkdown,
    );
    app.append_msg(
        ratatui::text::Line::from("nested tool line"),
        "nested tool line".into(),
        LogItemKind::SystemTool,
    );

    let text = render_log_panel_text(&mut app, 80, 12);
    let plain_x = line_column_of(&text, "plain assistant").expect("plain line");
    let nested_x = line_column_of(&text, "nested tool line").expect("nested line");

    assert!(
        nested_x > plain_x,
        "SysTool rows should indent further than LLM rows (plain={plain_x}, nested={nested_x})"
    );
}

#[test]
fn log_full_width_nested_line_wraps_before_indentation_clip() {
    let mut app = make_app();
    let line = "abcdefghijklmnopqrstuvwxyz";
    app.append_msg(Line::from(line), line.into(), LogItemKind::SystemTool);

    let text = render_log_panel_text(&mut app, 30, 12);

    assert!(
        text.contains("yz"),
        "right edge must not lose characters: {text}"
    );
    assert_eq!(app.log_scroll.visual_lines().len(), 2);
}
#[test]
fn log_narrow_width_wraps_long_paragraph() {
    let mut app = make_app();
    app.add_system_message("word ".repeat(40));

    render_log_panel_text(&mut app, 100, 20);
    let wide_lines = app.log_scroll.visual_lines().len();

    render_log_panel_text(&mut app, 28, 20);
    let narrow_lines = app.log_scroll.visual_lines().len();

    assert!(
        narrow_lines > wide_lines,
        "narrow panel should produce more visual lines ({narrow_lines}) than wide ({wide_lines})"
    );
}

#[test]
fn log_stream_buffer_shows_in_progress_text() {
    let mut app = make_app();
    app.handle_agent_update(AgentUpdate::StreamChunk("streaming partial".into()));

    let text = render_log_panel_text(&mut app, 80, 16);
    assert!(
        text.contains("streaming partial"),
        "in-progress stream buffer should render in log, got:\n{text}"
    );
    assert!(
        !app.stream_mut().buffer.is_empty(),
        "stream buffer should remain until task completes"
    );
}

// ── P2: scrollbar, cache, tool viewport, spinner ────────────────────────────

#[test]
fn log_scrollbar_shows_when_content_overflows() {
    let mut app = make_app();
    seed_many_numbered_lines(&mut app, 50);

    let text = render_log_panel_text(&mut app, 60, 8);
    assert!(
        text.contains('▐')
            || text.contains('█')
            || text.contains('│')
            || text.contains('▲')
            || text.contains('▼'),
        "overflowing log should render vertical scrollbar glyphs, got:\n{text}"
    );
}

#[test]
fn log_visual_cache_rebuilds_on_width_change() {
    let mut app = make_app();
    app.add_system_message("wrap me ".repeat(30));

    render_log_panel_text(&mut app, 90, 16);
    let wide_cache_len = app.log_scroll.visual_lines().len();
    assert_eq!(app.log_scroll.visual_cache_key().unwrap().width, 88); // area.width - 2 borders

    render_log_panel_text(&mut app, 34, 16);
    assert_eq!(app.log_scroll.visual_cache_key().unwrap().width, 32);
    assert!(
        app.log_scroll.visual_lines().len() > wide_cache_len,
        "width shrink should rebuild wrap cache with more visual lines"
    );
}

/// A stored tool block repaints its title row when the theme changes: the title
/// *text* is a fact of the call, its color is not, so the cell styles it from the
/// frame's theme instead of a line built once at `StepFinished`.
#[test]
fn theme_change_repaints_existing_tool_title_rows() {
    let mut app = make_app();
    let mut themes = Vec::new();

    for i in 0..3 {
        app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
            "run",
            "bash",
            format!("theme-probe-{i}"),
            HashMap::from([("command".to_string(), "echo hi".to_string())]),
        )));
        app.handle_agent_update(
            StepCall::new(i, format!("theme-probe-{i}"), "bash", "echo hi").started(),
        );
        app.handle_agent_update(
            StepCall::new(i, format!("theme-probe-{i}"), "bash", "echo hi")
                .detail("hi\n")
                .finished(),
        );

        // `toggle_theme` only changes `app.theme`; the blocks above are already
        // built and must still follow it.
        app.toggle_theme();
        let expect_fg = app.theme.fg;
        let terminal = render_log_panel_terminal(&mut app, 100, 20);
        let buf = terminal.backend().buffer();
        let (x, y) = buffer_cell_of(buf, "echo hi").expect("title row is drawn");
        assert_eq!(
            buf[(x, y)].fg,
            expect_fg,
            "the title row must follow the current theme"
        );
        assert!(
            buf[(x, y)].modifier.contains(Modifier::BOLD),
            "the title stays bold"
        );
        themes.push(expect_fg);
    }

    themes.dedup();
    assert!(
        themes.len() > 1,
        "the probe must actually cycle through different fg colors"
    );
}

#[test]
fn log_visual_cache_rebuilds_on_theme_change() {
    let mut app = make_app();
    app.add_system_message("theme cache probe".into());
    render_log_panel_text(&mut app, 80, 16);
    let before = app.log_scroll.visual_cache_key().unwrap().theme;

    app.toggle_theme();
    render_log_panel_text(&mut app, 80, 16);

    assert_ne!(
        before,
        app.log_scroll.visual_cache_key().unwrap().theme,
        "theme toggle should invalidate visual cache theme tag"
    );
    assert_eq!(
        app.log_scroll.visual_cache_key().unwrap().theme,
        app.theme.name
    );
}

#[test]
fn log_tool_card_renders_when_scrolled_into_placeholder_rows() {
    let mut app = make_app();
    seed_tall_subagent_tool(&mut app, 25);
    let _ = render_log_panel_text(&mut app, 100, 14);
    let block = app.tools().blocks.last().expect("tool block");
    let summary_logical = app
        .log_scroll
        .logical_index_for_phys(block.phys_idx)
        .expect("summary row should map to logical index");
    let placeholder_phys = block.phys_idx + 1;
    let placeholder_logical = app
        .log_scroll
        .logical_index_for_phys(placeholder_phys)
        .expect("placeholder row should map to logical index");
    assert!(
        placeholder_logical > summary_logical,
        "placeholder row should be below summary row"
    );

    app.log_scroll.visual_top = app.log_scroll.visual_starts()[placeholder_logical];
    let mid = render_log_panel_text(&mut app, 100, 14);
    assert!(
        mid.contains("audit the repo"),
        "starting viewport inside placeholder rows should still render full tool card, got:\n{mid}"
    );

    app.log_scroll.visual_top = usize::MAX;
    let bottom = render_log_panel_text(&mut app, 100, 14);
    assert!(
        bottom.contains("Subagent") && bottom.contains("1/25"),
        "bottom scroll should keep tool card metadata visible, got:\n{bottom}"
    );
}

/// A `background_run` card shows the id of the task it started, right after
/// the phase word, for as long as the task runs (the invocation has already
/// returned by then, so this row is where the id is readable).
#[test]
fn running_background_card_shows_the_task_id() {
    let mut app = make_app();
    let mut presentation = ToolPresentationInfo::generic("background_run");
    presentation.keep_live = true;
    app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
        "run build in background",
        "background_run",
        "bg1",
        HashMap::from([("command".to_string(), "cargo build".to_string())]),
    )));
    app.handle_agent_update(
        StepCall::new(0, "bg1", "background_run", "cargo build")
            .presentation(presentation)
            .started(),
    );
    // What `background_run` sends once the task exists.
    app.handle_agent_update(AgentUpdate::ToolMeta {
        tool_id: "bg1".into(),
        model: None,
        token_usage: None,
        context_window: None,
        task_id: Some("018f3a2c".into()),
        subagent_id: None,
    });

    let text = render_log_panel_text(&mut app, 100, 20);
    assert!(
        text.contains("Background Run"),
        "card title missing:\n{text}"
    );
    assert!(
        text.contains("Running") && text.contains("018f3a2c"),
        "the task id must be on the running row:\n{text}"
    );
    // The id belongs between the phase and the elapsed time, not at the tail
    // where subagent metadata goes.
    let running_at = text.find("Running").expect("phase word");
    let id_at = text.find("018f3a2c").expect("task id");
    assert!(
        id_at > running_at,
        "the id must follow the phase word:\n{text}"
    );
}

#[test]
fn completed_command_renders_header_rows_only() {
    let mut app = make_app();
    app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
        "run shell",
        "bash",
        "bash-collapsed",
        HashMap::from([("command".to_string(), "cargo build".to_string())]),
    )));
    app.handle_agent_update(StepCall::new(0, "bash-collapsed", "bash", "cargo build").started());
    app.handle_agent_update(
        StepCall::new(0, "bash-collapsed", "bash", "cargo build")
            .detail("Compiling tact\ndone\n")
            .duration_us(100)
            .finished(),
    );

    let block = app.tools().blocks.last().expect("tool block");
    assert_eq!(block.output.visual_rows(false), TOOL_HEADER_ROWS);
    assert!(block.output.layout.detail_collapsed);

    let text = render_log_panel_text(&mut app, 100, 14);
    assert!(
        text.contains("cargo build"),
        "the command must stay visible in the title, got:\n{text}"
    );
    assert!(
        !text.contains("Command output") && !text.contains("Compiling tact"),
        "finished command output must not be drawn inline, got:\n{text}"
    );
    assert!(
        text.contains("4 lines · [󰜼 Open]"),
        "the meta row must report the hidden output, got:\n{text}"
    );

    // The click target is measured from the block indent, so pin it against the
    // real buffer: the hint's range must cover exactly the `[󰜼 Open]` glyphs one
    // column past the panel border, and no more.
    let terminal = render_log_panel_terminal(&mut app, 100, 14);
    let buf = terminal.backend().buffer();
    let content_x = 1; // left border
    let needle = "[󰜼 Open]";
    let meta_row = (0..buf.area.height)
        .find(|y| {
            let line: String = (0..buf.area.width)
                .map(|x| buf[(x, *y)].symbol().to_string())
                .collect();
            line.contains(needle)
        })
        .unwrap_or_else(|| panic!("row with {needle:?} not found in:\n{text}"));
    // Compare column by column (the row holds `✓`/`·`, so byte offsets would
    // drift): each buffer cell is one column.
    let cells: Vec<String> = (content_x..buf.area.width)
        .map(|x| buf[(x, meta_row)].symbol().to_string())
        .collect();
    let needle_cells: Vec<String> = needle.chars().map(|c| c.to_string()).collect();
    let glyph_start = cells
        .windows(needle_cells.len())
        .position(|w| w == needle_cells.as_slice())
        .expect("the hint is drawn");
    let expected_x = content_x as usize + glyph_start;
    let hit = app
        .mouse
        .open_action_at(expected_x as u16, meta_row)
        .expect("the rendered open button must publish a hit");
    let hit_rect = hit.rect;
    assert_eq!(hit_rect.x as usize, expected_x);
    assert_eq!(hit_rect.y, meta_row);
    assert_eq!(
        hit_rect.width as usize,
        unicode_width::UnicodeWidthStr::width(needle),
        "the hit range must cover exactly the button glyphs"
    );

    // The button patches its own `bg` onto the row, so pin the row's surface
    // over the columns it covers: no cell may keep another surface's colour.
    let surface_bg = app.theme.bg;
    for x in hit_rect.x..hit_rect.right() {
        assert_eq!(
            buf[(x, meta_row)].bg,
            surface_bg,
            "column {x} of the meta row must carry the panel background"
        );
    }
}

/// Card chrome (the border title and the bottom hint) is localized when the card
/// is *painted*, not when the block is built: `/lang` has to repaint cards that
/// already exist.
///
/// `App` is constructed in English regardless of the locale, so a tool that
/// finishes and *then* flips the language is the everyday `/lang` case — and it
/// is the case a build-time snapshot gets wrong.
#[test]
fn language_toggle_repaints_tool_card_chrome() {
    let mut app = make_app();
    app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
        "run shell",
        "bash",
        "bash-failed",
        HashMap::from([("command".to_string(), "false".to_string())]),
    )));
    app.handle_agent_update(StepCall::new(0, "bash-failed", "bash", "false").started());
    app.handle_agent_update(
        StepCall::new(0, "bash-failed", "bash", "false")
            .status(StepStatus::Failed)
            .message("exit 1")
            .detail("boom\n")
            .finished(),
    );

    // The card is built while the UI is still English; only then does the
    // language change.
    app.toggle_language();
    let msgs = app.msgs();
    let text = render_log_panel_text(&mut app, 100, 14);

    // Wide glyphs leave a filler cell behind them, so compare with whitespace
    // squeezed out instead of matching the rendered text literally.
    let squeezed = |s: &str| s.split_whitespace().collect::<String>();
    let drawn = squeezed(&text);
    for (label, localized, built_in) in [
        ("meta row", msgs.tool_phase_failed, "Failed"),
        ("card title", msgs.tool_error_card_title, "Error"),
        (
            "card bottom",
            msgs.tool_error_card_bottom,
            "Click for full error",
        ),
    ] {
        assert!(
            drawn.contains(&squeezed(localized)),
            "{label} must be drawn in the current language ({localized:?}), got:\n{text}"
        );
        assert!(
            !drawn.contains(&squeezed(built_in)),
            "{label} must not keep the language it was built in ({built_in:?}), got:\n{text}"
        );
    }
}

#[test]
fn log_loading_spinner_shows_braille_and_label() {
    let mut app = make_app();
    app.status = Status::Executing {
        current_step: 0,
        total: 1,
    };
    app.append_blank(LogItemKind::SystemTool);
    app.loading_idx = Some(app.log.items.len().saturating_sub(1));
    app.spinner_frame = 3;

    let text = render_log_panel_text(&mut app, 80, 16);
    assert!(
        text.contains('⠸') || text.contains('⠋') || text.contains("Thinking"),
        "loading placeholder should render braille spinner or Thinking label, got:\n{text}"
    );
}

#[test]
fn log_scroll_from_code_card_to_plain_text_restores_theme_background() {
    use crate::widgets::state::CodeBlock;

    let mut app = make_app();
    for i in 0..3 {
        app.add_system_message(format!("code-card-placeholder-{i}"));
    }
    app.add_system_message("plain-after-card".into());
    for i in 0..5 {
        app.add_system_message(format!("scroll-tail-{i}"));
    }
    app.code_blocks.push(CodeBlock {
        block_id: "test-code".into(),
        start_idx: 0,
        end_idx: 3,
        lang: "rust".into(),
        content: "let stale_background = true;".into(),
        styled: vec![Line::from("let stale_background = true;")],
    });

    let surface_bg = app.theme.bg;
    let card_bg = app.theme.code_card_bg();
    assert_ne!(
        card_bg, surface_bg,
        "fixture requires a contrasting overlay"
    );

    let backend = TestBackend::new(80, 6);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render_log_panel(frame, frame.area(), &mut app))
        .expect("first code-card frame");

    let plain_logical = app
        .log_scroll
        .logical_index_for_phys(3)
        .expect("plain row logical index");
    app.log_scroll.visual_top = app.log_scroll.visual_starts()[plain_logical];
    terminal
        .draw(|frame| render_log_panel(frame, frame.area(), &mut app))
        .expect("second plain-text frame");

    let buffer = terminal.backend().buffer();
    let (x, y) = buffer_cell_of(buffer, "plain-after-card").expect("plain row in viewport");
    assert_eq!(buffer[(x, y)].bg, surface_bg);
    assert_ne!(buffer[(x, y)].bg, card_bg);
}

#[test]
fn log_left_border_force_updates_and_stays_theme_border_color() {
    use ratatui::buffer::CellDiffOption;

    use crate::theme::ThemeName;

    let mut app = make_app();
    assert_eq!(app.theme.name, ThemeName::Ink);

    app.handle_agent_update(AgentUpdate::ThinkingChunk(ThinkingChunk::Delta(
        "Checking git status\nline2\nline3".into(),
    )));
    app.handle_agent_update(AgentUpdate::ThinkingChunk(ThinkingChunk::Finished));
    seed_tall_subagent_tool(&mut app, 10);

    let terminal = render_log_panel_terminal(&mut app, 100, 30);
    let buf = terminal.backend().buffer();
    let border = app.theme.border;
    let accent = app.theme.accent;

    let mut side_rows = 0usize;
    for y in 1..buf.area.height.saturating_sub(1) {
        let cell = &buf[(0, y)];
        assert_ne!(
            cell.fg,
            accent,
            "left chrome must not keep accent glyphs at y={y}: {:?}",
            cell.symbol()
        );
        if cell.symbol() == "│" {
            side_rows += 1;
            assert_eq!(cell.fg, border, "left border fg at y={y}");
            assert_eq!(
                cell.diff_option,
                CellDiffOption::AlwaysUpdate,
                "left border must force-emit each frame at y={y}"
            );
        }
    }
    assert!(
        side_rows >= 5,
        "expected multiple restamped left-border rows, got {side_rows}"
    );
}

#[test]
fn heading_rows_carry_no_highlight_band() {
    // Regression: the restyle pass used to paint H1 headings with the
    // theme.highlight background (a tui-markdown leftover). On wrapped
    // headings the band covered every wrapped row and read as a shadow
    // block behind the list heading; headings must render backgroundless
    // like the MarkdownCell path.
    let mut app = make_app();
    app.add_system_message(
        "# A very long heading that wraps at this panel width\n\n- item one\n- item two"
            .to_string(),
    );

    let terminal = render_log_panel_terminal(&mut app, 40, 12);
    let buf = terminal.backend().buffer();
    assert!(
        !buffer_has_bg(buf, app.theme.highlight),
        "heading must not paint the highlight band anywhere in the log"
    );
    // The heading text itself still renders.
    let text = super::test_harness::buffer_text(buf);
    assert!(text.contains("A very long heading"), "{text}");
    assert!(
        text.contains("item one") && text.contains("item two"),
        "{text}"
    );
}

#[test]
fn subagent_cancel_hit_matches_the_drawn_glyphs() {
    let mut app = make_app();
    app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
        "audit the repo",
        "spawn_subagent",
        "sub-live",
        HashMap::from([("prompt".to_string(), "audit the repo".to_string())]),
    )));
    let mut presentation = ToolPresentationInfo::generic("spawn_subagent");
    presentation.keep_live = true;
    app.handle_agent_update(
        StepCall::new(0, "sub-live", "spawn_subagent", "audit the repo")
            .presentation(presentation.clone())
            .started(),
    );
    // What `spawn_subagent` sends the moment the child id exists: the handle
    // the card's meta row and the sticky Subagent overview share.
    app.handle_agent_update(AgentUpdate::ToolMeta {
        tool_id: "sub-live".into(),
        model: None,
        token_usage: None,
        context_window: None,
        task_id: None,
        subagent_id: Some("child-123".into()),
    });
    // What the async branch sends back while the child keeps running.
    app.handle_agent_update(
        StepCall::new(0, "sub-live", "spawn_subagent", "audit the repo")
            .message("async_launched { child-123 }")
            .presentation(presentation)
            .finished(),
    );

    let terminal = render_log_panel_terminal(&mut app, 100, 20);
    let buffer = terminal.backend().buffer();
    let (col, row) =
        buffer_cell_of(buffer, "[Cancel]").expect("the live card must draw a [Cancel] button");
    let areas = app.mouse.cancel_buttons();
    assert_eq!(areas.len(), 1, "exactly one live subagent card");
    let button = &areas[0];
    let child_id = &button.child_id;
    let rect = &button.rect;
    assert_eq!(child_id, "child-123");
    assert_eq!(rect.y, row, "hit row must be the drawn row");
    assert_eq!(rect.x, col, "hit area must start at the drawn glyphs");
    assert_eq!(
        rect.width,
        "[Cancel]".chars().count() as u16,
        "hit area must be exactly the glyphs, not a column wider"
    );
    assert!(Button::hit_test(*rect, col, row));

    // The button is part of the *meta row*: the row that names the run, with
    // the short child id — not the title row it used to overlay (a long title
    // overwrote it there).
    let row_text = |y: u16| -> String {
        (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol().to_string())
            .collect()
    };
    let meta = row_text(row);
    assert!(meta.contains("Running"), "meta row: {meta:?}");
    assert!(
        meta.contains("#child-12"),
        "the short child id must be on the meta row: {meta:?}"
    );
    let title_row = row - 1;
    let title = row_text(title_row);
    assert!(title.contains("Subagent"), "title row above: {title:?}");
    assert!(
        !title.contains("[Cancel]"),
        "the button belongs to the meta row: {title:?}"
    );
}

/// Regression: the cancel button used to be overlaid onto the card's *title*
/// row before the cell was drawn, so a title long enough to reach the right
/// edge simply painted over its glyphs — and the recorded hit rect pointed at
/// nothing. The button now belongs to the meta row; a long title must leave
/// both the glyphs and the rect intact.
#[test]
fn a_long_subagent_title_cannot_overwrite_the_cancel_button() {
    let mut app = make_app();
    let prompt = "audit every crate in the workspace end to end";
    app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
        "audit the repo",
        "spawn_subagent",
        "sub-live-long",
        HashMap::from([("prompt".to_string(), prompt.to_string())]),
    )));
    let mut presentation = ToolPresentationInfo::generic("spawn_subagent");
    presentation.keep_live = true;
    app.handle_agent_update(
        StepCall::new(0, "sub-live-long", "spawn_subagent", prompt)
            .presentation(presentation.clone())
            .started(),
    );
    app.handle_agent_update(
        StepCall::new(0, "sub-live-long", "spawn_subagent", prompt)
            .message("async_launched { child-999 }")
            .presentation(presentation)
            .finished(),
    );

    // The prompt is the title: at this width it runs to the row's end, which is
    // exactly where the button used to be drawn.
    let terminal = render_log_panel_terminal(&mut app, 50, 20);
    let buffer = terminal.backend().buffer();
    let (col, row) =
        buffer_cell_of(buffer, "[Cancel]").expect("a long title must not overwrite the button");
    let areas = app.mouse.cancel_buttons();
    assert_eq!(areas.len(), 1);
    assert_eq!(
        (areas[0].rect.x, areas[0].rect.y),
        (col, row),
        "the hit rect must still be the drawn glyphs"
    );
    let title: String = (0..buffer.area.width)
        .map(|x| buffer[(x, row - 1)].symbol().to_string())
        .collect();
    assert!(title.contains("audit"), "title row above: {title:?}");
}

/// The live stats row is a *row of the panel*, not a log item: while a task is
/// in flight the last content row carries the line the task-end block will
/// freeze into the log, so the turn's numbers are readable without scrolling to
/// the end of the turn.
#[test]
fn live_stats_row_sits_on_the_last_content_row_while_a_task_runs() {
    let mut app = make_app();
    app.add_system_message("task body".into());
    app.task_start_time = Some(chrono::Local::now() - chrono::Duration::seconds(65));
    app.status_bar_mut().model_name = "deepseek-flash".into();
    app.status_bar_mut().token_prompt = 60_826;
    app.status_bar_mut().token_completion = 3_420;
    app.status_bar_mut().token_total = 64_246;

    let text = render_log_panel_text(&mut app, 120, 12);
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines[10].contains(
            "Task stats:⏱ 01:05 · deepseek-flash · 64246 tokens (prompt 60826 · completion 3420)"
        ),
        "the live line must be drawn on the last content row (10), got:\n{text}"
    );
    assert!(
        lines[11].contains('─'),
        "the box's bottom border stays below the live line, got:\n{text}"
    );
    assert!(
        text.contains("task body"),
        "the log keeps its own rows, got:\n{text}"
    );
}

#[test]
fn live_stats_row_is_absent_when_no_task_is_in_flight() {
    let mut app = make_app();
    app.add_system_message("task body".into());
    app.status_bar_mut().model_name = "deepseek-flash".into();
    app.status_bar_mut().token_total = 10;

    let text = render_log_panel_text(&mut app, 120, 12);
    assert!(
        !text.contains("Task stats:"),
        "idle must not spend a log row on live stats, got:\n{text}"
    );
}

/// The live row comes out of the viewport, not out of the log: the newest log
/// line must stay on screen above it.
#[test]
fn live_stats_row_takes_its_row_from_the_viewport_not_from_the_log() {
    let mut app = make_app();
    seed_many_numbered_lines(&mut app, 30);
    app.task_start_time = Some(chrono::Local::now());
    app.status_bar_mut().model_name = "mock-model".into();
    app.log_scroll.visual_top = usize::MAX;

    let text = render_log_panel_text(&mut app, 80, 12);
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines.iter().any(|line| line.contains("log-row-29")),
        "the newest log row must stay visible above the live row, got:\n{text}"
    );
    assert!(
        lines[10].contains("Task stats:"),
        "the live row is the last content row, got:\n{text}"
    );
}

/// Render invariant (AGENTS.md): the live row paints its own background across
/// the whole row, so a shorter line leaves no residue in the tail.
#[test]
fn live_stats_row_paints_the_theme_bg_across_its_tail() {
    let mut app = make_app();
    app.add_system_message("task body".into());
    app.task_start_time = Some(chrono::Local::now());
    app.status_bar_mut().model_name = "m".into();

    let terminal = render_log_panel_terminal(&mut app, 60, 12);
    let buffer = terminal.backend().buffer();
    let bg = app.theme.bg;
    for x in 1..59 {
        let cell = &buffer[(x, 10)];
        assert_eq!(cell.bg, bg, "live row cell at x={x} must carry theme.bg");
    }
}

/// The live row is a HUD on the turn boundary, not a log row: it is centered
/// in the panel (the full-width rule above it is the boundary, and the clock
/// that used to sit centered *in* that rule now sits centered under it).
#[test]
fn live_stats_row_is_centered_in_the_panel() {
    let mut app = make_app();
    app.add_system_message("task body".into());
    app.task_start_time = Some(chrono::Local::now());
    app.status_bar_mut().model_name = "mock-model".into();
    app.status_bar_mut().token_total = 100;

    let terminal = render_log_panel_terminal(&mut app, 120, 12);
    let buffer = terminal.backend().buffer();
    // Measure the padding between the two border columns, cell by cell (a wide
    // glyph's continuation cell is blank, so char counting would be off).
    let blank = |x: u16| buffer[(x, 10)].symbol().trim().is_empty();
    let left = (1..119).take_while(|&x| blank(x)).count();
    let right = (1..119).rev().take_while(|&x| blank(x)).count();

    assert!(left > 0, "a centered row is not flush left");
    assert!(
        left.abs_diff(right) <= 1,
        "the live row must be centered, got left={left} right={right}:\n{}",
        buffer_text(buffer)
    );
}

/// Padding `(left, right)` of the row carrying `Task stats:` in a buffer,
/// measured inside the panel's two border columns.
fn stats_row_padding(buffer: &ratatui::buffer::Buffer) -> (usize, usize) {
    let row = (0..buffer.area.height)
        .find(|&y| {
            (1..buffer.area.width - 1)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .contains("Task stats:")
        })
        .expect("a stats row in the buffer");
    // The mascot walks this row's padding, so it is decoration, not ink.
    // Counting it would make this measure where the critters stand instead of
    // whether the text is centered.
    let blank = |x: u16| {
        let cell = &buffer[(x, row)];
        cell.symbol().trim().is_empty() || is_mascot_glyph(cell)
    };
    let left = (1..buffer.area.width - 1).take_while(|&x| blank(x)).count();
    let right = (1..buffer.area.width - 1)
        .rev()
        .take_while(|&x| blank(x))
        .count();
    (left, right)
}

/// The mascot (decision 2026-10-10: both paddings, glyph swap at the turn)
/// walks the blank columns either side of the live line. It is drawn on the row
/// the band already painted, and never on a column the text uses.
#[test]
fn the_live_row_walks_a_mascot_on_both_paddings() {
    let mut app = make_app();
    app.add_system_message("task body".into());
    app.task_start_time = Some(chrono::Local::now());
    app.status_bar_mut().model_name = "mock-model".into();
    app.spinner_frame = 6;

    let terminal = render_log_panel_terminal(&mut app, 100, 12);
    let buffer = terminal.backend().buffer();
    let row = 10;

    let mascots: Vec<u16> = (1..99)
        .filter(|&x| is_mascot_glyph(&buffer[(x, row)]))
        .collect();
    assert_eq!(
        mascots.len(),
        2,
        "one mascot per padding, got {mascots:?} in:\n{}",
        buffer_text(buffer)
    );

    // Where the text actually is: the row's ink, mascots excluded.
    let ink: Vec<u16> = (1..99)
        .filter(|&x| {
            let cell = &buffer[(x, row)];
            !cell.symbol().trim().is_empty() && !is_mascot_glyph(cell)
        })
        .collect();
    let (first, last) = (ink[0], *ink.last().expect("row ink"));
    assert!(
        mascots[0] < first && mascots[1] > last,
        "the mascots must stand outside the text ({}..{last}), got {mascots:?}",
        first
    );

    assert_ne!(
        buffer[(mascots[0], row)].symbol(),
        buffer[(mascots[1], row)].symbol(),
        "mirror phase: the two face their own direction of travel"
    );

    let bg = app.theme.bg;
    for x in mascots {
        assert_eq!(
            buffer[(x, row)].bg,
            bg,
            "the mascot paints on the row's own background"
        );
    }
}

/// The frozen row — the task-end stats block written into the log — is centered
/// like the live band it replaces. Its pad is baked into the *line* (never into
/// `raw`, which the `⎘` byte mapping reads), so it re-centers whenever the
/// panel width changes.
#[test]
fn frozen_stats_row_is_centered_like_the_live_row() {
    let mut app = make_app();
    app.add_system_message("task body".into());
    app.last_prompt_elapsed_secs = Some(65);
    app.status_bar_mut().model_name = "deepseek-flash".into();
    app.status_bar_mut().token_total = 100;
    app.add_task_end_separator();
    app.add_task_stats_block();

    let terminal = render_log_panel_terminal(&mut app, 120, 12);
    let (left, right) = stats_row_padding(terminal.backend().buffer());
    assert!(left > 0, "a centered row is not flush left");
    assert!(
        left.abs_diff(right) <= 1,
        "the frozen row must be centered, got left={left} right={right}:\n{}",
        buffer_text(terminal.backend().buffer())
    );
}

/// The handoff: the frozen row written at task end says exactly what the live
/// row was saying, because both come from `stats_line::task_stats_body`.
#[test]
fn the_live_row_hands_off_to_the_frozen_row() {
    let mut app = make_app();
    app.add_system_message("task body".into());
    app.task_start_time = Some(chrono::Local::now() - chrono::Duration::seconds(65));
    app.status_bar_mut().model_name = "deepseek-flash".into();
    app.status_bar_mut().token_total = 100;

    let live = render_log_panel_text(&mut app, 120, 12);
    assert!(
        live.lines()
            .nth(10)
            .is_some_and(|l| l.contains("Task stats:⏱ 01:05 · deepseek-flash · 100 tokens")),
        "got:\n{live}"
    );

    app.last_prompt_elapsed_secs = Some(65);
    app.task_start_time = None;
    app.add_task_stats_block();

    let frozen = render_log_panel_text(&mut app, 120, 12);
    assert!(
        frozen.contains("Task stats:⏱ 01:05 · deepseek-flash · 100 tokens"),
        "the frozen row must repeat the live row's numbers, got:\n{frozen}"
    );
    assert!(
        !frozen
            .lines()
            .nth(10)
            .is_some_and(|l| l.contains("Task stats:")),
        "the live row must be gone once the task ends, got:\n{frozen}"
    );
}

/// Every state a subagent card can be in has to answer "open the transcript".
///
/// The card is the only thing that fronts a child run, and each of its shapes
/// puts the affordance somewhere else: the footer while it streams, the meta row
/// once it has no body. One shape was missed — the card just after spawn, before
/// the first output arrives — and that is not a brief window: a child can think
/// for a minute before its first line, so the card sat there for that whole
/// minute with nothing clickable. The double-click route does not cover it
/// either: double-clicking a subagent card selects its text, by design.
#[test]
fn a_subagent_card_is_openable_in_every_shape_it_can_take() {
    use agent_tui_kit::render::log::OpenTarget;
    use tact_protocol::{ToolDetailKind, ToolPopupKind, ToolVisualKind};

    /// The shapes a `spawn_subagent` card passes through, in the order a reader
    /// meets them.
    #[derive(Clone, Copy)]
    enum Shape {
        JustSpawned,
        Streaming,
        Finished,
        Folded,
    }

    fn subagent_presentation() -> ToolPresentationInfo {
        ToolPresentationInfo {
            visual_kind: ToolVisualKind::Subagent,
            display_name: "🤖 Subagent".into(),
            keep_full_live_output: true,
            detail: ToolDetailKind::Result,
            popup: ToolPopupKind::SubagentTranscript,
            compact_result_to_meta: false,
            keep_live: false,
        }
    }

    fn build(app: &mut App, shape: Shape) {
        let call = StepCall::new(0, "sa-1", "spawn_subagent", "research")
            .presentation(subagent_presentation());
        app.handle_agent_update(call.started());
        match shape {
            Shape::JustSpawned => {}
            Shape::Streaming => {
                app.handle_agent_update(AgentUpdate::ToolProgress {
                    run_id: None,
                    tool_id: "sa-1".into(),
                    chunks: vec![tact_protocol::ToolOutputChunk::other("line\n")],
                });
            }
            Shape::Finished | Shape::Folded => {
                let call = StepCall::new(0, "sa-1", "spawn_subagent", "research")
                    .presentation(subagent_presentation())
                    .detail("the summary")
                    .status(StepStatus::Success);
                app.handle_agent_update(call.started());
                app.handle_agent_update(call.finished());
                if matches!(shape, Shape::Folded)
                    && let Some(block) = app.tools_mut().blocks.first_mut()
                {
                    block.output.layout.detail_collapsed = true;
                    block.output.layout.has_detail_card = false;
                }
            }
        }
    }

    /// The subagent targets on screen after a frame.
    fn open_targets(app: &mut App) -> Vec<OpenTarget> {
        let _ = render_log_panel_text(app, 100, 24);
        app.mouse
            .open_actions()
            .iter()
            .map(|action| action.target.clone())
            .filter(|target| matches!(target, OpenTarget::Subagent { .. }))
            .collect()
    }

    for (shape, label) in [
        (Shape::JustSpawned, "just spawned, no output yet"),
        (Shape::Streaming, "streaming"),
        (Shape::Finished, "finished"),
        (Shape::Folded, "folded shut by the reader"),
    ] {
        let mut app = make_app();
        build(&mut app, shape);
        let targets = open_targets(&mut app);
        assert_eq!(
            targets.len(),
            1,
            "the {label} card must offer exactly one way in, got {targets:?}"
        );
        let OpenTarget::Subagent { tool_id } = &targets[0] else {
            panic!(
                "the {label} card must open the transcript, got {:?}",
                targets[0]
            );
        };
        assert_eq!(tool_id, "sa-1", "the {label} card must open its own child");
    }
}

/// A subagent card's footer is what it says it is: clicking anywhere on the
/// drawn label opens the transcript.
///
/// The rect is measured by the cell, so it has two ways to land somewhere other
/// than the glyphs: off by the block indent, or short by the progress prefix
/// (`5/20 lines | `) the drawn footer carries. Both left part of the label dead
/// while the label itself promised a click — and only the real renderer plus a
/// real click sees the disagreement, which is why this walks the drawn row
/// instead of trusting the rect.
#[test]
fn every_column_of_a_subagent_footer_opens_the_transcript() {
    use tact_protocol::{ToolDetailKind, ToolPopupKind, ToolVisualKind};

    fn presentation() -> ToolPresentationInfo {
        ToolPresentationInfo {
            visual_kind: ToolVisualKind::Subagent,
            display_name: "🤖 Subagent".into(),
            keep_full_live_output: true,
            detail: ToolDetailKind::Result,
            popup: ToolPopupKind::SubagentTranscript,
            compact_result_to_meta: false,
            keep_live: false,
        }
    }

    fn call(lines: usize) -> StepCall {
        let detail = (0..lines)
            .map(|i| format!("out-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        StepCall::new(0, "sa-1", "spawn_subagent", "research")
            .presentation(presentation())
            .detail(detail)
    }

    /// A card in `phase`: still streaming, or ended with `status`.
    fn card(lines: usize, status: Option<StepStatus>) -> App {
        let mut app = make_app();
        let started =
            StepCall::new(0, "sa-1", "spawn_subagent", "research").presentation(presentation());
        app.handle_agent_update(started.started());
        let payload: String = (0..lines).map(|i| format!("out-{i}\n")).collect();
        app.handle_agent_update(AgentUpdate::ToolProgress {
            run_id: None,
            tool_id: "sa-1".into(),
            chunks: vec![tact_protocol::ToolOutputChunk::other(payload)],
        });
        if let Some(status) = status {
            app.handle_agent_update(call(lines).status(status).finished());
        }
        app
    }

    /// The footer's label as drawn: `│  └ <label> ───…┘`, or its clipped tail
    /// `└ <label up to the right border>┘` on a narrow terminal. Returns the
    /// first screen column of a non-blank glyph and the words, so the test
    /// clicks what a reader sees rather than a rect that might be elsewhere.
    fn drawn_footer(line: &str) -> Option<(u16, Vec<char>)> {
        let chars: Vec<char> = line.chars().collect();
        let corner = chars.iter().position(|c| *c == '└')?;
        // The label runs until the border line resumes, or — when the terminal
        // clipped it — until the card's right corner.
        let end = (corner + 1..chars.len()).find(|i| matches!(chars[*i], '─' | '┘'))?;
        let label = &chars[corner + 1..end];
        let lead = label.iter().position(|c| *c != ' ')?;
        let tail = label.iter().rposition(|c| *c != ' ')? + 1;
        Some(((corner + 1 + lead) as u16, label[lead..tail].to_vec()))
    }

    // A narrow terminal clips the footer, and the hit rect has to clip with
    // it: `100` is the roomy case the bug was found in, `46` puts the card at
    // its narrowest still-drawable width.
    for (label, lines, status, width) in [
        ("live, no progress prefix", 1usize, None, 100u16),
        ("live, `5/20 lines | `", 20, None, 100),
        ("live, `5/20 lines | `, narrow", 20, None, 46),
        ("finished, `[Open]`", 20, Some(StepStatus::Success), 100),
        ("failed", 3, Some(StepStatus::Failed), 100),
    ] {
        let mut probe = card(lines, status);
        let text = render_log_panel_text(&mut probe, width, 30);
        let (row, line) = text
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains('└'))
            .map(|(row, line)| (row as u16, line.to_string()))
            .unwrap_or_else(|| panic!("{label}: the card draws a footer"));
        let (start, glyphs) = drawn_footer(&line).expect("a footer label");
        assert!(!glyphs.is_empty(), "{label}: the footer is not empty");

        for offset in 0..glyphs.len() as u16 {
            let mut app = card(lines, status);
            let _ = render_log_panel_text(&mut app, width, 30);
            crate::handle_mouse_event(
                &mut app,
                crossterm::event::MouseEvent {
                    kind: crossterm::event::MouseEventKind::Down(
                        crossterm::event::MouseButton::Left,
                    ),
                    column: start + offset,
                    row,
                    modifiers: crossterm::event::KeyModifiers::NONE,
                },
            );
            assert!(
                app.has_subagent_popup(),
                "{label}: clicking column {} of {:?} must open the transcript, row: {line:?}",
                offset + 1,
                glyphs.iter().collect::<String>(),
            );
        }
    }
}

/// A live subagent card draws two controls on one meta row: `[Cancel]` at the
/// row's end, and — when it has no body — the `[Open]` hint before it. Each has
/// to own exactly its own columns.
///
/// The hint's rect was measured against the *unclipped* row, so on a live card
/// it landed over `[Cancel]`: the click opened the transcript and cancelled
/// nothing. A hit rect for a glyph the clip removed is worse than no rect, so
/// the hint now disappears with its glyphs.
#[test]
fn a_live_subagent_cards_cancel_button_is_not_covered_by_the_open_hint() {
    use tact_protocol::{ToolDetailKind, ToolPopupKind, ToolVisualKind};

    fn presentation() -> ToolPresentationInfo {
        ToolPresentationInfo {
            visual_kind: ToolVisualKind::Subagent,
            display_name: "🤖 Subagent".into(),
            keep_full_live_output: true,
            detail: ToolDetailKind::Result,
            popup: ToolPopupKind::SubagentTranscript,
            compact_result_to_meta: false,
            keep_live: false,
        }
    }

    /// A live, cancellable card with no body yet — the shape that draws both
    /// controls. `permission` makes the meta row long enough to clip.
    fn card(permission: Option<&str>) -> App {
        let mut app = make_app();
        let call =
            StepCall::new(0, "sa-1", "spawn_subagent", "research").presentation(presentation());
        app.handle_agent_update(call.started());
        let active = &mut app.tools_mut().active[0];
        active.subagent_child_id = Some("child-1".into());
        active.output.permission_label = permission.map(str::to_string);
        app
    }

    for permission in [None, Some("Always allow this tool for the whole workspace")] {
        for width in [60u16, 70, 100] {
            let mut app = card(permission);
            let text = render_log_panel_text(&mut app, width, 20);
            let row_text = text.lines().nth(2).expect("the meta row").to_string();
            let cancel = app
                .mouse
                .cancel_buttons()
                .first()
                .map(|button| button.rect)
                .unwrap_or_else(|| panic!("width {width}: the live card draws [Cancel]"));
            // The drawn glyphs, one entry per screen column.
            let cells: Vec<char> = row_text.chars().collect();
            let drawn: String = cells[cancel.x as usize..(cancel.x + cancel.width) as usize]
                .iter()
                .collect();
            assert_eq!(
                drawn, "[Cancel]",
                "the cancel rect must be the glyphs it claims to be, row: {row_text:?}"
            );

            for action in app.mouse.open_actions() {
                assert!(
                    !action.rect.intersects(cancel),
                    "width {width}, permission {permission:?}: {:?} covers [Cancel], row: {row_text:?}",
                    action.rect,
                );
            }

            // And the click on `[Cancel]` is the cancel: it must not open the
            // view, which is what the covered rect made it do.
            crate::handle_mouse_event(
                &mut app,
                crossterm::event::MouseEvent {
                    kind: crossterm::event::MouseEventKind::Down(
                        crossterm::event::MouseButton::Left,
                    ),
                    column: cancel.x + 1,
                    row: cancel.y,
                    modifiers: crossterm::event::KeyModifiers::NONE,
                },
            );
            assert!(
                !app.has_subagent_popup(),
                "width {width}, permission {permission:?}: [Cancel] must cancel, not open the view"
            );
        }
    }
}

/// A card taller than the log body still has a clickable footer when that
/// footer is the part on screen.
///
/// A tall card is normal. The log follows the tail, so a card that does not fit
/// is clipped from its top, and the footer is precisely the row that survives
/// because it is at the bottom. The rect's guard used to require the *whole*
/// cell to fit the slice, so on a short viewport the label was drawn and
/// nothing responded to it.
#[test]
fn a_footer_visible_in_a_short_viewport_is_clickable() {
    use tact_protocol::{ToolDetailKind, ToolPopupKind, ToolVisualKind};

    fn presentation() -> ToolPresentationInfo {
        ToolPresentationInfo {
            visual_kind: ToolVisualKind::Subagent,
            display_name: "🤖 Subagent".into(),
            keep_full_live_output: true,
            detail: ToolDetailKind::Result,
            popup: ToolPopupKind::SubagentTranscript,
            compact_result_to_meta: false,
            keep_live: false,
        }
    }

    // The viewport heights at which the card (6 rows: two header rows plus a
    // four-row card) does not fit the log body, so its top is clipped.
    for height in [6u16, 7, 8] {
        let mut app = make_app();
        let call =
            StepCall::new(0, "sa-1", "spawn_subagent", "research").presentation(presentation());
        app.handle_agent_update(call.started());
        app.handle_agent_update(AgentUpdate::ToolProgress {
            run_id: None,
            tool_id: "sa-1".into(),
            chunks: vec![tact_protocol::ToolOutputChunk::other("a\nb\n")],
        });

        let text = render_log_panel_text(&mut app, 100, height);
        let (row, line) = text
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("Click for buffered output"))
            .map(|(row, line)| (row as u16, line.to_string()))
            .unwrap_or_else(|| panic!("height {height}: the footer is drawn:\n{text}"));
        let start = line
            .find("Click for buffered output")
            .map(|byte| line[..byte].chars().count() as u16)
            .expect("label");

        // The drawn footer must have a rect, and that rect must be on it.
        let rect = app
            .mouse
            .open_actions()
            .iter()
            .map(|action| action.rect)
            .find(|rect| rect.y == row)
            .unwrap_or_else(|| {
                panic!("height {height}: the drawn footer at row {row} has no hit rect:\n{text}")
            });
        // The drawn title carries its own pad spaces, so the rect starts one
        // column before `Click`. What matters is that the words are inside it.
        let label = "Click for buffered output";
        assert!(
            rect.x <= start && rect.right() >= start + label.len() as u16,
            "height {height}: the rect {rect:?} must cover the drawn label at {start}..{}",
            start + label.len() as u16
        );

        crate::handle_mouse_event(
            &mut app,
            crossterm::event::MouseEvent {
                kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
                column: start + 20,
                row,
                modifiers: crossterm::event::KeyModifiers::NONE,
            },
        );
        assert!(
            app.has_subagent_popup(),
            "height {height}: clicking the drawn footer must open the transcript"
        );
    }
}

/// The footer is clickable in both clip directions.
///
/// A card taller than the log body is normal. Scrolled to the tail the top is
/// cut, and the footer survives at the bottom. Scrolled to the top the bottom is
/// cut, and `Block` still paints the bottom border with its label at the clip
/// edge. In both cases the label is on screen, so in both cases a click on it
/// has to open the transcript.
#[test]
fn a_footer_on_a_clipped_card_is_clickable_in_both_directions() {
    use tact_protocol::{ToolDetailKind, ToolPopupKind, ToolVisualKind};

    fn presentation() -> ToolPresentationInfo {
        ToolPresentationInfo {
            visual_kind: ToolVisualKind::Subagent,
            display_name: "🤖 Subagent".into(),
            keep_full_live_output: true,
            detail: ToolDetailKind::Result,
            popup: ToolPopupKind::SubagentTranscript,
            compact_result_to_meta: false,
            keep_live: false,
        }
    }

    /// A live card with eight output lines: taller than the 7-row log body the
    /// test renders into, so it is always clipped somewhere.
    fn tall_card() -> App {
        let mut app = make_app();
        let call =
            StepCall::new(0, "sa-1", "spawn_subagent", "research").presentation(presentation());
        app.handle_agent_update(call.started());
        let payload: String = (0..8).map(|i| format!("line {i}\n")).collect();
        app.handle_agent_update(AgentUpdate::ToolProgress {
            run_id: None,
            tool_id: "sa-1".into(),
            chunks: vec![tact_protocol::ToolOutputChunk::other(payload)],
        });
        app
    }

    for to_top in [false, true] {
        let mut probe = tall_card();
        if to_top {
            // Render once so the log has a height to scroll within.
            let _ = render_log_panel_text(&mut probe, 100, 9);
            probe.scroll_log_to_top();
        }
        let text = render_log_panel_text(&mut probe, 100, 9);
        let (row, line) = text
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("Click for buffered output"))
            .map(|(row, line)| (row as u16, line.to_string()))
            .unwrap_or_else(|| panic!("scrolled to top: {to_top}: the footer is drawn:\n{text}"));
        let start = line
            .find("Click for buffered output")
            .map(|byte| line[..byte].chars().count() as u16)
            .expect("label");

        let mut app = tall_card();
        if to_top {
            let _ = render_log_panel_text(&mut app, 100, 9);
            app.scroll_log_to_top();
        }
        let _ = render_log_panel_text(&mut app, 100, 9);
        crate::handle_mouse_event(
            &mut app,
            crossterm::event::MouseEvent {
                kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
                column: start + 20,
                row,
                modifiers: crossterm::event::KeyModifiers::NONE,
            },
        );
        assert!(
            app.has_subagent_popup(),
            "scrolled to top: {to_top}: clicking the drawn footer at row {row} must open \
             the transcript, row: {line:?}"
        );
    }
}

/// Scrolled away from the tail, the current turn's prompt is pinned on the
/// panel's first content row so a long turn cannot bury it.
#[test]
fn a_scrolled_away_prompt_is_pinned_to_the_top() {
    let mut app = make_app();
    app.add_user_message("install mind-elixir please".into());
    for i in 0..40 {
        app.add_system_message(format!("noise line {i}"));
    }
    // A header only claims "this is what you are working on" while a turn is in
    // flight (`prompt_needs_pinning`); see
    // `a_finished_turn_does_not_keep_its_prompt_pinned` for the other half.
    app.task_start_time = Some(chrono::Local::now() - chrono::Duration::seconds(5));
    // Draw once so the caches exist, then scroll to the very top.
    let _ = render_log_panel_text(&mut app, 60, 14);
    app.log_scroll.follow = false;
    app.log_scroll.visual_top = 4;
    let text = render_log_panel_text(&mut app, 60, 14);

    let first = text.lines().nth(1).unwrap_or_default();
    assert!(
        first.contains("> install mind-elixir please"),
        "the pinned row must lead the panel: {text:?}"
    );
    assert_eq!(
        app.log_scroll.pinned_top_inset, 1,
        "the row it took is published for the pointer path"
    );
}

/// Following the tail is the normal way to watch a long turn: once the prompt
/// scrolls above the bottom-anchored viewport it must still be pinned.
#[test]
fn a_followed_long_turn_pins_the_prompt_too() {
    let mut app = make_app();
    app.add_user_message("install mind-elixir please".into());
    for i in 0..40 {
        app.add_system_message(format!("noise line {i}"));
    }
    app.task_start_time = Some(chrono::Local::now());
    assert!(app.log_scroll.follow, "the default view follows the tail");

    // First frame builds the caches; the second sees the prompt above the
    // bottom viewport and reserves the header row.
    let _ = render_log_panel_text(&mut app, 60, 14);
    let text = render_log_panel_text(&mut app, 60, 14);

    let first = text.lines().nth(1).unwrap_or_default();
    assert!(
        first.contains("> install mind-elixir please"),
        "the pinned row must lead the panel while following: {text:?}"
    );
    assert_eq!(app.log_scroll.pinned_top_inset, 1);
    assert!(
        text.contains("noise line 39"),
        "pinning must not hide the tail row: {text:?}"
    );
}

/// A prompt still inside the bottom viewport must not get a duplicate header.
#[test]
fn a_visible_prompt_is_not_pinned_while_following() {
    let mut app = make_app();
    app.add_user_message("short prompt".into());
    app.add_system_message("one line".into());
    app.task_start_time = Some(chrono::Local::now());

    let _ = render_log_panel_text(&mut app, 60, 14);
    let text = render_log_panel_text(&mut app, 60, 14);

    assert!(
        !text
            .lines()
            .nth(1)
            .unwrap_or_default()
            .contains("> short prompt"),
        "a visible prompt must not duplicate a header: {text:?}"
    );
    assert_eq!(app.log_scroll.pinned_top_inset, 0);
}

/// A header costs a body row, on top of whatever the live stats row already
/// took. A panel that can still afford both keeps the header; one that cannot
/// keeps its body instead.
///
/// The combined budget is the point. A turn in flight publishes **two**
/// turn-boundary affordances — the live stats row and the header — and both are
/// deducted from the same panel height, so this case measures the header
/// against what the stats row left behind.
#[test]
fn a_panel_that_cannot_afford_a_header_keeps_its_body() {
    let mut app = make_app();
    app.add_user_message("短提示".into());
    for i in 0..20 {
        app.add_system_message(format!("noise {i}"));
    }
    // Required for a header at all (`prompt_needs_pinning`).
    app.task_start_time = Some(chrono::Local::now());

    // 8 rows: 2 borders + 1 stats + 1 header + 4 body — everything fits.
    let _ = render_log_panel_text(&mut app, 40, 8);
    app.log_scroll.follow = false;
    app.log_scroll.visual_top = 2;
    let _ = render_log_panel_text(&mut app, 40, 8);
    assert_eq!(
        app.log_scroll.pinned_top_inset, 1,
        "8 rows still fund the stats row, a header and the 2-row floor"
    );

    // 5 rows: 2 borders + 1 stats leaves 2 — a header would starve the body.
    let _ = render_log_panel_text(&mut app, 40, 5);
    assert_eq!(
        app.log_scroll.pinned_top_inset, 0,
        "2 rows after the stats row cannot fund both a header and the body floor"
    );
}

/// A finished turn's prompt is history, not a header.
///
/// The header exists to answer "what am I working on"; after the turn ends it
/// would answer with the wrong turn. `task_start_time` is the same field the
/// live stats row reads, so the two turn-boundary affordances agree.
#[test]
fn a_finished_turn_does_not_keep_its_prompt_pinned() {
    let mut app = make_app();
    app.add_user_message("an old finished prompt".into());
    for i in 0..40 {
        app.add_system_message(format!("noise line {i}"));
    }
    app.task_start_time = None; // the turn is over
    let _ = render_log_panel_text(&mut app, 60, 14);
    app.log_scroll.follow = false;
    app.log_scroll.visual_top = 4;
    let text = render_log_panel_text(&mut app, 60, 14);

    assert!(
        !text.contains("> an old finished prompt"),
        "a finished turn must not pin its prompt, got:\n{text}"
    );
    assert_eq!(
        app.log_scroll.pinned_top_inset, 0,
        "no row may be taken for a header that is not drawn"
    );
}

/// A multi-line prompt is flattened to the one row it is given, and a long one
/// is elided rather than wrapped over the body.
#[test]
fn a_long_multi_line_prompt_is_elided_to_one_row() {
    let mut app = make_app();
    app.add_user_message(format!(
        "first line {}\nsecond line cannot be shown",
        "x".repeat(200)
    ));
    for i in 0..40 {
        app.add_system_message(format!("noise line {i}"));
    }
    // Pinning requires a turn in flight (`prompt_needs_pinning`).
    app.task_start_time = Some(chrono::Local::now());
    let _ = render_log_panel_text(&mut app, 50, 14);
    app.log_scroll.follow = false;
    app.log_scroll.visual_top = 4;
    let text = render_log_panel_text(&mut app, 50, 14);

    let pinned = text.lines().nth(1).unwrap_or_default();
    // The row begins with the panel's left border, so look inside it.
    assert!(pinned.contains("> first line x"), "{pinned:?}");
    assert!(
        pinned.contains('…'),
        "an over-long prompt is elided: {pinned:?}"
    );
    assert!(
        !pinned.contains("cannot be shown"),
        "only the first line survives: {pinned:?}"
    );
}

/// The header and the live stats line can be on screen together, and both come
/// out of the same height. Neither may starve the other.
#[test]
fn the_pinned_header_and_the_live_stats_row_coexist() {
    let mut app = make_app();
    app.add_user_message("a prompt that will scroll away".into());
    for i in 0..40 {
        app.add_system_message(format!("noise line {i}"));
    }
    // A task in flight is what reserves the stats row.
    app.task_start_time = Some(chrono::Local::now());
    let _ = render_log_panel_text(&mut app, 60, 16);
    app.log_scroll.follow = false;
    app.log_scroll.visual_top = 4;
    let _ = render_log_panel_text(&mut app, 60, 16);

    assert_eq!(app.log_scroll.pinned_top_inset, 1, "header drawn");
    // 16 rows: 2 borders + 1 stats row + 1 header => 12 body rows. Asserting
    // the exact arithmetic is what proves both deductions happened; a `>= 2`
    // would pass even if the reserve were silently zero.
    assert_eq!(
        app.log_scroll.height, 12,
        "the stats row and the header both come out of the panel height"
    );
}

/// The reported bug, asserted through the renderer: a failed tool used to
/// clear `task_start_time`, so the live stats row vanished while the turn was
/// still running. Real update sequence, then look at the panel.
#[test]
fn the_live_stats_row_survives_a_failed_tool() {
    use crate::test_fixtures::StepCall;
    use tact_protocol::AgentUpdate;

    let mut app = make_app();
    app.add_user_message("run the thing".into());
    app.task_start_time = Some(chrono::Local::now() - chrono::Duration::seconds(65));
    app.status = crate::widgets::state::Status::Executing {
        current_step: 0,
        total: 2,
    };

    app.handle_agent_update(
        StepCall::new(0, "t1", "bash", "cargo test")
            .presentation(tact_protocol::ToolPresentationInfo::generic("bash"))
            .started(),
    );
    app.handle_agent_update(AgentUpdate::StepFailed {
        idx: 0,
        run_id: None,
        tool_id: "t1".into(),
        arg_summary: "cargo test".into(),
        error: "exit 101".into(),
    });

    let text = render_log_panel_text(&mut app, 120, 12);
    assert!(
        text.contains("Task stats:"),
        "the turn is still running, so the live stats row must still be there, got:\n{text}"
    );
}

/// Deciding whether to pin must not depend on the height that pinning itself
/// changes: the same scroll position must give the same answer on two
/// consecutive frames.
#[test]
fn the_pin_decision_is_stable_across_frames() {
    let mut app = make_app();
    app.add_user_message("stable prompt".into());
    for i in 0..40 {
        app.add_system_message(format!("noise line {i}"));
    }
    let _ = render_log_panel_text(&mut app, 60, 14);
    app.log_scroll.follow = false;
    app.log_scroll.visual_top = 4;

    let _ = render_log_panel_text(&mut app, 60, 14);
    let first = app.log_scroll.pinned_top_inset;
    let _ = render_log_panel_text(&mut app, 60, 14);
    let second = app.log_scroll.pinned_top_inset;
    assert_eq!(
        first, second,
        "a pin decision that feeds on its own height would flip between frames"
    );
}
