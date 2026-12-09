//! Render tests for overlay popups (palette, slash, diff, code, thinking, file picker).

use std::time::Duration;

use ratatui::{Terminal, backend::TestBackend, buffer::CellWidth, style::Modifier, text::Line};

use super::test_harness::{buffer_text, make_app, render_app_text, render_main_area_text};
use crate::handle_mouse_event;
use crate::test_fixtures::StepCall;
use crate::widgets::state::{
    App, CodeBlock, CodePopup, DiffPopup, InputMode, LogItemKind, OverlayPopup, PopupTextSelection,
    SurfaceId, ThinkingBlock, ThinkingPopup,
};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use tact_protocol::{
    AgentUpdate, StepStatus, SubagentStep, SubagentStepStatus, SubagentTranscriptEntry,
    ToolDetailKind, ToolPopupKind, ToolPresentationInfo, ToolVisualKind,
};

fn seed_diff_popup(app: &mut App) {
    app.activate_overlay(OverlayPopup::Diff);
    app.tools_mut().popup = Some(DiffPopup {
        title: "read_file".into(),
        tool_name: Some("read_image".into()),
        file_path: None,
        git_diff_path: None,
        workspace_dir: None,
        inline_content: Some("fn render_test() {\n    assert!(true);\n}".into()),
        lang: "rust".into(),
        use_diff_gutter: false,
        is_diff: false,
        scroll: 0,
        selection: None,
        cached_content: None,
        highlighted_lines: Vec::new(),
    });
}

fn render_main_area_terminal(app: &mut App, width: u16, height: u16) -> Terminal<TestBackend> {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| super::render_main_area(frame, frame.area(), app))
        .expect("draw");
    terminal
}

fn render_thinking_popup_text(app: &mut App, width: u16, height: u16) -> String {
    let terminal = render_thinking_popup_terminal(app, width, height);
    buffer_text(terminal.backend().buffer())
}

fn render_thinking_popup_terminal(app: &mut App, width: u16, height: u16) -> Terminal<TestBackend> {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| super::overlays::render_overlays(frame, frame.area(), app))
        .expect("draw");
    terminal
}

fn seed_code_popup(app: &mut App) {
    app.code_blocks.push(CodeBlock {
        block_id: "test-code".into(),
        start_idx: 0,
        end_idx: 3,
        lang: "rust".into(),
        content: "fn main() {}".into(),
        styled: vec![Line::from("fn main() {}")],
    });
    app.activate_overlay(OverlayPopup::Code);
    app.code_popup = Some(CodePopup {
        block_id: "test-code".into(),
        lang: "rust".into(),
        scroll: 0,
    });
}

fn seed_thinking_popup(app: &mut App) {
    app.append_msg(
        Line::from("Thinking title"),
        "Thinking title".into(),
        LogItemKind::Thinking,
    );
    app.thinking_mut().blocks.push(ThinkingBlock {
        block_id: "test-thinking".into(),
        phys_idx: 0,
        content: "Deep reasoning line".into(),
        summary: "Deep reasoning line".into(),
        cached_markdown: vec![Line::from("Deep reasoning line")],
        elapsed: Duration::from_millis(10),
        span: None,
    });
    app.activate_overlay(OverlayPopup::Thinking);
    app.thinking_mut().popup = Some(ThinkingPopup {
        block_id: "test-thinking".into(),
        phys_idx: 0,
        title: "Thinking title".into(),
        scroll: 0,
        selection: None,
        selection_text: String::new(),
    });
}

#[test]
fn full_frame_command_palette_filters_commands() {
    let mut app = make_app();
    app.input_mode = InputMode::Palette;
    app.cmd_line = "quit".into();

    let text = render_app_text(&mut app, 100, 30);

    assert!(
        text.contains("Palette") && text.contains("quit"),
        "palette should show filtered quit command, got:\n{text}"
    );
}

#[test]
fn full_frame_palette_popup_stays_inside_main_area() {
    // Regression: the palette popup was centered on the full frame and its
    // height cap was `frame.height - 4`, so with the full command list on a
    // short terminal it overlapped the command-line input box and the bottom
    // bar — palette rows interleaved with the input border glyphs and read
    // as a shadow/mess. The popup must stay within the main area (below the
    // status bar, above the input box).
    let mut app = make_app();
    app.input_mode = InputMode::Palette; // unfiltered: full command list

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| super::test_harness::draw_full_ui(frame, frame.area(), &mut app))
        .expect("draw");
    let buf = terminal.backend().buffer();

    // Input box top border (row 25 on this layout) must be intact and the
    // rows below it must carry no palette list rows.
    let input_row: String = (0..buf.area.width)
        .map(|x| buf[(x, 25)].symbol().to_string())
        .collect();
    assert!(
        input_row.starts_with("┌ ⌘ Command"),
        "input box top border must be visible, got: {input_row}"
    );
    for y in 24..30 {
        let row: String = (0..buf.area.width)
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect();
        assert!(
            !row.contains("background") && !row.contains("Tools") && !row.contains("theme"),
            "palette rows leaked onto y={y}: {row}"
        );
    }
    // The palette itself is still rendered (bottom border visible above the
    // log panel bottom border at y=22).
    let popup_bottom: String = (0..buf.area.width)
        .map(|x| buf[(x, 22)].symbol().to_string())
        .collect();
    assert!(
        popup_bottom.contains('└'),
        "palette popup bottom border missing at y=22: {popup_bottom}"
    );
}

#[test]
fn full_frame_slash_command_popup_lists_help() {
    let mut app = make_app();
    app.input_mode = InputMode::Insert;
    app.input = "/help".into();
    app.input_cursor = app.input.len();
    app.slash_command.active = true;
    app.slash_command.start_pos = 0;

    let text = render_app_text(&mut app, 100, 30);

    assert!(
        text.contains("help"),
        "slash popup should list help command, got:\n{text}"
    );
    assert!(
        text.contains("[Esc]") || text.contains("Close") || text.contains("关闭"),
        "slash popup title should hint Esc closes, got:\n{text}"
    );
}

#[test]
fn full_frame_slash_command_no_match_shows_hint() {
    let mut app = make_app();
    app.input_mode = InputMode::Insert;
    app.input = "/zzzznotfound".into();
    app.input_cursor = app.input.len();
    app.slash_command.active = true;
    app.slash_command.start_pos = 0;

    let text = render_app_text(&mut app, 100, 30);

    assert!(
        text.contains("No matching command"),
        "unknown slash query should show empty hint, got:\n{text}"
    );
}

/// The popup must show the syntax that follows a subcommand, not just its name:
/// `/mcp auth` is useless advice without `<server>`.
#[test]
fn full_frame_slash_popup_completes_subcommands_with_their_syntax() {
    let mut app = make_app();
    app.input_mode = InputMode::Insert;
    app.input = "/mcp ".into();
    app.input_cursor = app.input.len();
    app.slash_command.active = true;
    app.slash_command.start_pos = 0;

    let text = render_app_text(&mut app, 100, 30);

    for expected in ["/mcp auth", "/mcp login", "/mcp list", "<server>"] {
        assert!(text.contains(expected), "missing {expected} in:\n{text}");
    }
}

/// The read-out popup's body is laid out by the *selection* path (one
/// `selectable_text` row per display row), so pin the shape it must keep: the
/// rendered Markdown is all there, and the footer now advertises the copy key
/// that works on it.
#[test]
fn readout_popup_renders_its_markdown_body_and_copy_hint() {
    let mut app = make_app();
    app.open_markdown_popup(
        "Goal: review code".into(),
        "**ID:** `216ae6be`\n\n**Status:** `Paused` / `Execution`\n\nreview code\n".into(),
    );

    let text = render_main_area_text(&mut app, 100, 30);

    for expected in [
        "Goal: review code",
        "ID: 216ae6be",
        "Status: Paused / Execution",
        "review code",
        "y copy",
    ] {
        assert!(text.contains(expected), "missing {expected} in:\n{text}");
    }
}

/// A Goal id row is picked, not typed: the popup shows the id the command
/// takes *and* the panel's own title, so the row is self-explanatory.
#[test]
fn full_frame_slash_popup_offers_goal_ids_with_their_titles() {
    use tact_protocol::{GoalSnapshot, GoalStatusSnapshot};

    let mut app = make_app();
    app.goal_panel_mut().apply_snapshot(vec![GoalSnapshot {
        id: "216ae6be".into(),
        title: "review code".into(),
        status: GoalStatusSnapshot::Running,
        ..Default::default()
    }]);
    app.input_mode = InputMode::Insert;
    app.input = "/goal show ".into();
    app.input_cursor = app.input.len();
    app.slash_command.active = true;
    app.slash_command.start_pos = 0;

    let text = render_app_text(&mut app, 100, 30);

    for expected in ["/goal show 216ae6be", "▶ review code"] {
        assert!(text.contains(expected), "missing {expected} in:\n{text}");
    }
}

/// Index of the `skill-<n>` candidate in the `/skill ` popup.
///
/// Derived from the live candidate list rather than hardcoded: the built-in
/// subcommands come first, so a new one shifts every skill down and a magic
/// index silently starts asserting about the wrong row.
fn skill_row(app: &App, n: usize) -> usize {
    app.slash_candidates()
        .iter()
        .position(|candidate| candidate.path == format!("skill skill-{n:02}"))
        .expect("seeded skill is offered under /skill")
}

/// Seed a long slash list: the two built-in skill subcommands plus `count`
/// skill entries — which is where a long list lives now that skills are not
/// first-level entries.
fn seed_slash_skills(app: &mut App, count: usize) {
    use crate::widgets::state::SkillEntry;
    app.skills_data = (0..count)
        .map(|i| SkillEntry {
            name: format!("skill-{i:02}"),
            description: format!("Skill number {i} description"),
            body: String::new(),

            dir: String::new(),
            disabled: false,
        })
        .collect();
}

/// Open the popup on `/skill `, the level that carries the many entries.
fn open_slash_popup(app: &mut App) {
    app.input_mode = InputMode::Insert;
    app.input = "/skill ".into();
    app.input_cursor = app.input.len();
    app.slash_command.active = true;
    app.slash_command.start_pos = 0;
    app.slash_command.selected = 0;
}

#[test]
fn slash_popup_long_list_scrolls_selected_into_view() {
    let mut app = make_app();
    open_slash_popup(&mut app);
    seed_slash_skills(&mut app, 40);

    app.slash_command.selected = skill_row(&app, 30);
    let text = render_app_text(&mut app, 100, 30);

    assert!(
        text.contains("skill-30"),
        "deep selection must be visible after scrolling, got:\n{text}"
    );
    assert!(
        !text.contains("/skill list"),
        "the top of the list must have scrolled out of view, got:\n{text}"
    );
}

#[test]
fn slash_popup_long_list_keeps_selected_visible_on_short_terminal() {
    let mut app = make_app();
    open_slash_popup(&mut app);
    seed_slash_skills(&mut app, 40);

    // Main area is only 7 rows tall on a 13-row terminal; the popup window is
    // clamped to what actually fits, so the selected row must never land
    // below the popup border (previously the anchor was off-screen and the
    // list appeared frozen / "did not scroll").
    app.slash_command.selected = skill_row(&app, 30);
    let text = render_app_text(&mut app, 100, 13);

    assert!(
        text.contains("skill-30"),
        "selected row must stay visible on a short terminal, got:\n{text}"
    );

    // The very last item must also be reachable on a short terminal.
    app.slash_command.selected = skill_row(&app, 39);
    let text = render_app_text(&mut app, 100, 13);
    assert!(
        text.contains("skill-39"),
        "last item must be reachable on a short terminal, got:\n{text}"
    );
}

#[test]
fn slash_popup_scroll_window_moves_with_selection() {
    let mut app = make_app();
    open_slash_popup(&mut app);
    seed_slash_skills(&mut app, 40);

    let top = render_app_text(&mut app, 100, 30);
    assert!(
        top.contains("/skill list"),
        "top of list shows the first entry, got:\n{top}"
    );

    app.slash_command.selected = skill_row(&app, 30);
    let deep = render_app_text(&mut app, 100, 30);
    assert!(
        deep.contains("skill-30") && !deep.contains("/skill list"),
        "moving the selection deep into the list must scroll the window, got:\n{deep}"
    );
}

#[test]
fn slash_popup_records_and_clears_mouse_area() {
    let mut app = make_app();
    open_slash_popup(&mut app);
    seed_slash_skills(&mut app, 5);

    let _ = render_app_text(&mut app, 100, 30);
    assert!(
        !app.mouse.area(SurfaceId::SlashPopup).is_empty(),
        "active slash popup must record its area for mouse-wheel routing"
    );

    app.slash_command.active = false;
    let _ = render_app_text(&mut app, 100, 30);
    assert!(
        app.mouse.area(SurfaceId::SlashPopup).is_empty(),
        "closed slash popup must clear its mouse area"
    );
}

/// Seed the select popup (model picker) with `count` options.
fn open_select_popup(app: &mut App, count: usize) {
    use crate::widgets::state::{ModelTarget, SelectKind};
    app.input_mode = InputMode::Select;
    app.select_kind = SelectKind::ModelPick(ModelTarget::Main);
    app.select.set_local(
        "Select model".into(),
        (0..count).map(|i| format!("model-{i:02}")).collect(),
        0,
        false,
    );
}

#[test]
fn select_popup_long_list_scrolls_selected_into_view() {
    let mut app = make_app();
    open_select_popup(&mut app, 30);
    app.select.selected = 25;

    let text = render_app_text(&mut app, 100, 30);

    assert!(
        text.contains("▶ model-25"),
        "deep selection must be visible after scrolling, got:\n{text}"
    );
    assert!(
        !text.contains("model-00"),
        "the top of the list must have scrolled out of view, got:\n{text}"
    );
}

#[test]
fn select_popup_long_list_keeps_selected_visible_on_short_terminal() {
    let mut app = make_app();
    open_select_popup(&mut app, 30);
    app.select.selected = 25;

    let text = render_app_text(&mut app, 100, 13);

    assert!(
        text.contains("▶ model-25"),
        "selected row must stay visible on a short terminal, got:\n{text}"
    );

    // The very last item must also be reachable on a short terminal.
    app.select.selected = 29;
    let text = render_app_text(&mut app, 100, 13);
    assert!(
        text.contains("▶ model-29"),
        "last item must be reachable on a short terminal, got:\n{text}"
    );
}

#[test]
fn select_popup_window_moves_with_selection() {
    let mut app = make_app();
    open_select_popup(&mut app, 30);

    let top = render_app_text(&mut app, 100, 30);
    assert!(
        top.contains("▶ model-00"),
        "top of list shows the first option, got:\n{top}"
    );

    app.select.selected = 25;
    let deep = render_app_text(&mut app, 100, 30);
    assert!(
        deep.contains("▶ model-25") && !deep.contains("model-00"),
        "moving the selection deep into the list must scroll the window, got:\n{deep}"
    );
}

#[test]
fn select_popup_records_and_clears_mouse_area() {
    let mut app = make_app();
    open_select_popup(&mut app, 5);

    let _ = render_app_text(&mut app, 100, 30);
    assert!(
        !app.mouse.area(SurfaceId::SelectPopup).is_empty(),
        "active select popup must record its area for mouse-wheel routing"
    );

    app.input_mode = InputMode::Normal;
    let _ = render_app_text(&mut app, 100, 30);
    assert!(
        app.mouse.area(SurfaceId::SelectPopup).is_empty(),
        "closed select popup must clear its mouse area"
    );
}

#[test]
fn select_popup_shows_navigation_footer_hint() {
    let mut app = make_app();
    open_select_popup(&mut app, 5);

    let text = render_app_text(&mut app, 100, 30);

    assert!(
        text.contains("↑↓"),
        "select popup must show the arrow navigation hint in its footer, got:\n{text}"
    );
    // A local pick is filterable, so `j`/`k` are filter characters here and
    // must not be advertised as navigation.
    assert!(
        !text.contains("↑↓/j/k"),
        "a filterable select must not advertise j/k as navigation, got:\n{text}"
    );
    assert!(
        text.contains("a-z") && (text.contains("Filter") || text.contains("筛选")),
        "select popup footer must offer the filter, got:\n{text}"
    );
    assert!(
        text.contains("Enter") && text.contains("Esc"),
        "select popup footer must list Enter/Esc, got:\n{text}"
    );
    assert!(
        text.contains("Confirm") || text.contains("确认"),
        "select popup footer must label the confirm action, got:\n{text}"
    );
}

/// A permission popup raised by a `spawn_subagent` child must not read as the
/// main agent's own ask: the border title names the origin.
#[test]
fn select_popup_titles_a_subagent_prompt_as_such() {
    let mut app = make_app();
    app.input_mode = InputMode::Select;
    app.select.set(
        "Allow write_file on task-5a-report.md?".into(),
        vec!["Allow once".into(), "Deny".into()],
        9,
        false,
        true,
    );

    let text = render_app_text(&mut app, 100, 30);
    assert!(
        text.contains("Select from subagent"),
        "the popup must name its origin, got:\n{text}"
    );
}

#[test]
fn select_popup_keeps_the_plain_title_for_the_main_agent() {
    let mut app = make_app();
    app.input_mode = InputMode::Select;
    app.select.set(
        "Allow write_file on a.rs?".into(),
        vec!["Allow once".into(), "Deny".into()],
        9,
        false,
        false,
    );

    let text = render_app_text(&mut app, 100, 30);
    assert!(text.contains("Select"), "got:\n{text}");
    assert!(
        !text.contains("from subagent"),
        "the main agent's prompt must not claim a subagent, got:\n{text}"
    );
}

#[test]
fn select_popup_multi_shows_toggle_footer_hint() {
    let mut app = make_app();
    app.input_mode = InputMode::Select;
    app.select.set_multi(
        "Pick options".into(),
        (0..3).map(|i| format!("opt-{i}")).collect(),
        1,
        false,
        false,
    );

    let text = render_app_text(&mut app, 100, 30);

    assert!(
        text.contains("Space") && (text.contains("Toggle") || text.contains("勾选")),
        "multi select footer must list the Space toggle, got:\n{text}"
    );
    assert!(
        text.contains("↑↓/j/k"),
        "multi select footer must still show navigation, got:\n{text}"
    );
}

/// The `/model` list is not a renderer of its own: `start_model_picker` builds
/// a `SelectPopup` and `SelectPopupWidget` renders it through the shared
/// `ListPopup`. This pins that path, marker and band included.
#[test]
fn model_picker_renders_through_the_shared_list_popup() {
    use crate::widgets::state::{ModelTarget, SelectKind};

    let mut app = make_app();
    app.input_mode = InputMode::Select;
    app.select_kind = SelectKind::ModelPick(ModelTarget::Main);
    // Exactly what `start_model_picker` builds: the current model carries `*`.
    app.select.set_local(
        "Select model".into(),
        vec!["model-a".into(), "model-b *".into(), "model-c".into()],
        1,
        false,
    );

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| super::test_harness::draw_full_ui(frame, frame.area(), &mut app))
        .expect("draw");
    let buf = terminal.backend().buffer();

    // The current-model marker survives the migration.
    let focused = cell_at(buf, "model-b *");
    assert_eq!(focused.fg, app.theme.fg, "the focused row is theme.fg");
    assert_eq!(focused.bg, app.theme.highlight, "on theme.highlight");

    // And the band is the component's row-wide one, not a per-glyph patch.
    let area = app.mouse.area(SurfaceId::SelectPopup);
    assert!(
        !area.is_empty(),
        "the model picker must record its mouse area"
    );
    let y = row_y(buf, "model-b *");
    for x in (area.x + 1)..area.right() - 1 {
        assert_eq!(
            buf[(x, y)].bg,
            app.theme.highlight,
            "the focused model row's band must span the popup (x={x})"
        );
    }
}

/// Typing narrows the model list: the rows the filter hides must be gone, and
/// the filter itself must be on screen.
#[test]
fn model_picker_filter_hides_the_rows_that_do_not_match() {
    use crate::widgets::state::{ModelTarget, SelectKind};

    let mut app = make_app();
    app.input_mode = InputMode::Select;
    app.select_kind = SelectKind::ModelPick(ModelTarget::Main);
    app.select.set_local(
        "Select model".into(),
        vec![
            "kimi-k2.5".into(),
            "kimi-for-coding".into(),
            "claude-sonnet".into(),
        ],
        0,
        false,
    );

    let unfiltered = render_popup_only(&mut app, 100, 30, |f, area, app| {
        super::render_select_popup(f, area, app)
    });
    for model in ["kimi-k2.5", "kimi-for-coding", "claude-sonnet"] {
        assert!(unfiltered.contains(model), "unfiltered list misses {model}");
    }
    // An empty filter line says what it is: a magnifier and a grey placeholder,
    // not a bare `>` that reads as another row of the list.
    assert!(
        unfiltered.contains('\u{1f50d}'),
        "the filter line needs a search icon:\n{unfiltered}"
    );
    assert!(
        unfiltered.contains(app.msgs().select_filter_placeholder),
        "an empty filter line needs its placeholder:\n{unfiltered}"
    );

    for c in "cod".chars() {
        app.select.push_query(c);
    }
    let filtered = render_popup_only(&mut app, 100, 30, |f, area, app| {
        super::render_select_popup(f, area, app)
    });

    assert!(
        filtered.contains('\u{1f50d}') && filtered.contains("cod"),
        "the filter line must show what is being filtered on:\n{filtered}"
    );
    assert!(
        !filtered.contains(app.msgs().select_filter_placeholder),
        "the placeholder must give way to the query:\n{filtered}"
    );
    assert!(
        filtered.contains("kimi-for-coding"),
        "the match must stay:\n{filtered}"
    );
    for hidden in ["kimi-k2.5", "claude-sonnet"] {
        assert!(
            !filtered.contains(hidden),
            "the filter must hide {hidden}:\n{filtered}"
        );
    }

    // A filter that matches nothing says so, instead of claiming the list is
    // empty.
    app.select.clear_query();
    app.select.push_query('z');
    let empty = render_popup_only(&mut app, 100, 30, |f, area, app| {
        super::render_select_popup(f, area, app)
    });
    assert!(
        empty.contains(app.msgs().select_no_match),
        "a filter matching nothing must say so:\n{empty}"
    );
}

#[test]
fn full_frame_file_picker_lists_options() {
    let mut app = make_app();
    app.input_mode = InputMode::FilePicker;
    app.file_picker.options = vec!["src/main.rs".into(), "Cargo.toml".into()];
    app.file_picker.current_dir = app.work_dir.clone();
    app.file_picker.base_dir = app.work_dir.clone();

    let text = render_app_text(&mut app, 100, 30);

    assert!(
        text.contains("Attach file") || text.contains("main.rs"),
        "file picker should list paths, got:\n{text}"
    );
}

/// Render one list popup into its own buffer: no status bar or input box noise,
/// so a row assertion is about the popup and nothing else.
fn render_popup_only(
    app: &mut App,
    width: u16,
    height: u16,
    draw: fn(&mut ratatui::Frame, ratatui::layout::Rect, &mut App),
) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| {
            let area = frame.area();
            draw(frame, area, app);
        })
        .expect("draw");
    buffer_text(terminal.backend().buffer())
}

fn render_palette_only(app: &mut App, width: u16, height: u16) -> String {
    render_popup_only(app, width, height, |f, area, app| {
        super::render_command_palette(f, area, app)
    })
}

fn render_file_picker_only(app: &mut App, width: u16, height: u16) -> String {
    render_popup_only(app, width, height, |f, area, app| {
        super::render_file_picker(f, area, app)
    })
}

#[test]
fn command_palette_long_list_scrolls_selected_into_view() {
    let mut app = make_app();
    app.input_mode = InputMode::Palette;
    let quit = app
        .palette_commands()
        .iter()
        .position(|(cmd, _)| cmd == "quit")
        .expect("the palette lists quit");

    // Short terminal: the frame fits two rows, so the window has to move.
    app.palette_selected = quit;
    let text = render_palette_only(&mut app, 100, 8);

    assert!(
        text.contains("quit"),
        "the focused command must stay inside the popup:\n{text}"
    );
    assert!(
        !text.contains("🎨"),
        "the first command must have scrolled out of view:\n{text}"
    );
}

#[test]
fn command_palette_records_and_clears_mouse_area() {
    let mut app = make_app();
    app.input_mode = InputMode::Palette;

    let _ = render_app_text(&mut app, 100, 30);
    assert!(
        !app.mouse.area(SurfaceId::PalettePopup).is_empty(),
        "an open palette must record its area for mouse-wheel routing"
    );

    app.input_mode = InputMode::Normal;
    let _ = render_app_text(&mut app, 100, 30);
    assert!(
        app.mouse.area(SurfaceId::PalettePopup).is_empty(),
        "a closed palette must clear its mouse area"
    );
}

#[test]
fn file_picker_long_list_scrolls_selected_into_view() {
    let mut app = make_app();
    app.input_mode = InputMode::FilePicker;
    app.file_picker.options = (0..30).map(|i| format!("file-{i:02}.rs")).collect();
    app.file_picker.current_dir = app.work_dir.clone();
    app.file_picker.base_dir = app.work_dir.clone();
    app.file_picker.selected = 25;

    let text = render_file_picker_only(&mut app, 100, 12);

    assert!(
        text.contains("file-25.rs"),
        "the focused file must stay inside the popup:\n{text}"
    );
    assert!(
        !text.contains("file-00.rs"),
        "the first file must have scrolled out of view:\n{text}"
    );
}

#[test]
fn file_picker_records_and_clears_mouse_area() {
    let mut app = make_app();
    app.input_mode = InputMode::FilePicker;
    app.file_picker.options = vec!["src/main.rs".into()];

    let _ = render_app_text(&mut app, 100, 30);
    assert!(
        !app.mouse.area(SurfaceId::FilePickerPopup).is_empty(),
        "an open file picker must record its area for mouse-wheel routing"
    );

    app.input_mode = InputMode::Normal;
    let _ = render_app_text(&mut app, 100, 30);
    assert!(
        app.mouse.area(SurfaceId::FilePickerPopup).is_empty(),
        "a closed file picker must clear its mouse area"
    );
}

#[test]
fn main_area_diff_popup_renders_inline_content() {
    let mut app = make_app();
    seed_diff_popup(&mut app);

    let text = render_main_area_text(&mut app, 100, 30);

    assert!(
        text.contains("render_test") || text.contains("assert!(true)"),
        "diff popup should show inline tool output, got:\n{text}"
    );
}

#[test]
fn tool_popup_bottom_border_names_the_tool_and_its_keys() {
    let mut app = make_app();
    seed_diff_popup(&mut app);

    let terminal = render_main_area_terminal(&mut app, 100, 30);
    let area = app.mouse.area(SurfaceId::DiffPopup);
    assert!(!area.is_empty(), "tool popup must have rendered");

    // Read the bottom border row itself: the tool id belongs there, not on the
    // title row (which names the file / command instead).
    let buffer = terminal.backend().buffer();
    let bottom: String = (0..buffer.area.width)
        .map(|x| buffer[(x, area.bottom() - 1)].symbol().to_string())
        .collect();

    assert!(
        bottom.contains("read_image"),
        "tool id missing from the popup bottom border: {bottom}"
    );
    for hint in ["copy", "close", "scroll"] {
        assert!(
            bottom.contains(hint),
            "the {hint} hint is missing from the popup bottom border: {bottom}"
        );
    }
    assert!(
        !bottom.contains("read_file"),
        "the title must stay on the top border: {bottom}"
    );

    // The border row keeps the theme background on every column, footer text
    // included — otherwise the note would leave a default-bg patch behind it.
    let theme_bg = app.theme.bg;
    assert!(
        (area.left()..area.right()).all(|x| buffer[(x, area.bottom() - 1)].bg == theme_bg),
        "the popup bottom border row must carry the theme background"
    );
}

#[test]
fn diff_popup_selection_reverses_source_cells_but_not_number_or_gutter() {
    let mut app = make_app();
    seed_diff_popup(&mut app);
    let popup = app.tools_mut().popup.as_mut().expect("popup");
    popup.inline_content = Some("alpha\nbeta".into());
    popup.lang.clear();
    popup.use_diff_gutter = true;
    popup.selection = Some(PopupTextSelection::new(0, 5));

    let terminal = render_main_area_terminal(&mut app, 100, 30);
    let row = &app.mouse.popup_text_hit_rows[0];
    let buffer = terminal.backend().buffer();

    assert!(
        buffer[(row.text_x, row.screen_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    assert!(
        !buffer[(row.text_x - 2, row.screen_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    assert!(
        !buffer[(app.mouse.popup_text_body_area.x, row.screen_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
}

#[test]
fn diff_popup_selection_reverses_wide_scalar_and_maps_both_columns() {
    let mut app = make_app();
    seed_diff_popup(&mut app);
    let popup = app.tools_mut().popup.as_mut().expect("popup");
    popup.inline_content = Some("a界z".into());
    popup.lang.clear();
    popup.selection = Some(PopupTextSelection::new(1, 4));

    let terminal = render_main_area_terminal(&mut app, 100, 30);
    let row = &app.mouse.popup_text_hit_rows[0];
    let buffer = terminal.backend().buffer();

    assert!(
        buffer[(row.text_x + 1, row.screen_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    assert!(
        !buffer[(row.text_x + 3, row.screen_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    assert_eq!(row.cells[1], row.cells[2]);
    assert_eq!(row.cells[1].start, 1);
    assert_eq!(row.cells[1].end, 4);
}

fn assert_diff_popup_grapheme_selection(
    text: &str,
    grapheme: &str,
    grapheme_end: usize,
    following_end: usize,
) {
    let mut app = make_app();
    seed_diff_popup(&mut app);
    let popup = app.tools_mut().popup.as_mut().expect("popup");
    popup.inline_content = Some(text.into());
    popup.lang.clear();

    let _terminal = render_main_area_terminal(&mut app, 100, 30);
    let row = &app.mouse.popup_text_hit_rows[0];
    let grapheme_hit = row.hit(row.text_x + 1);
    assert_eq!(
        grapheme_hit,
        crate::widgets::state::PopupTextHit::new(1, grapheme_end)
    );
    assert_eq!(row.hit(row.text_x + 2), grapheme_hit);
    assert_eq!(
        row.hit(row.text_x + 3),
        crate::widgets::state::PopupTextHit::new(grapheme_end, following_end)
    );

    app.tools_mut().popup.as_mut().expect("popup").selection = Some(PopupTextSelection::new(
        grapheme_hit.start,
        grapheme_hit.end,
    ));
    assert_eq!(
        app.tools_mut()
            .popup
            .as_ref()
            .expect("popup")
            .copy_content()
            .as_deref(),
        Some(grapheme)
    );

    let terminal = render_main_area_terminal(&mut app, 100, 30);
    let row = &app.mouse.popup_text_hit_rows[0];
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(row.text_x + 1, row.screen_y)].symbol(), grapheme);
    assert!(
        buffer[(row.text_x + 1, row.screen_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    assert_eq!(buffer[(row.text_x + 3, row.screen_y)].symbol(), "b");
}

#[test]
fn diff_popup_selects_and_highlights_complete_emoji_presentation_grapheme() {
    assert_diff_popup_grapheme_selection("a⌨️b", "⌨️", 7, 8);
}

#[test]
fn diff_popup_selects_and_highlights_complete_zwj_emoji_grapheme() {
    assert_diff_popup_grapheme_selection("a👩‍💻b", "👩‍💻", 12, 13);
}

#[test]
fn diff_popup_selection_highlights_visible_scrolled_row() {
    let mut app = make_app();
    seed_diff_popup(&mut app);
    let popup = app.tools_mut().popup.as_mut().expect("popup");
    popup.inline_content = Some("zero\none\ntwo".into());
    popup.lang.clear();
    popup.scroll = 1;
    popup.selection = Some(PopupTextSelection::new(5, 8));

    let terminal = render_main_area_terminal(&mut app, 100, 30);
    let row = &app.mouse.popup_text_hit_rows[0];
    let buffer = terminal.backend().buffer();

    assert_eq!(row.line_start, 5);
    assert!(
        buffer[(row.text_x, row.screen_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
}

#[test]
fn main_area_code_popup_renders_rust_block() {
    let mut app = make_app();
    seed_code_popup(&mut app);

    let text = render_main_area_text(&mut app, 100, 30);

    assert!(
        text.contains("fn main()"),
        "code popup should render block content, got:\n{text}"
    );
}

#[test]
fn main_area_thinking_popup_renders_reasoning() {
    let mut app = make_app();
    seed_thinking_popup(&mut app);

    let text = render_main_area_text(&mut app, 100, 30);

    assert!(
        text.contains("Deep reasoning") || text.contains("Thinking"),
        "thinking popup should show reasoning content, got:\n{text}"
    );
}

#[test]
fn active_thinking_popup_uses_buffered_content() {
    use tact_protocol::{AgentUpdate, ThinkingChunk};

    let mut app = make_app();
    app.handle_agent_update(AgentUpdate::ThinkingChunk(ThinkingChunk::Delta(
        "draft reasoning".into(),
    )));
    let phys_idx = app.thinking_mut().active.as_ref().unwrap().phys_idx;
    app.open_thinking_popup_at_physical_index(phys_idx);

    assert_eq!(
        app.thinking_popup_content(),
        Some("draft reasoning".to_string())
    );
    let text = render_main_area_text(&mut app, 100, 30);
    assert!(text.contains("draft reasoning"), "{text}");
}

#[test]
fn active_thinking_popup_preserves_blank_lines() {
    use tact_protocol::{AgentUpdate, ThinkingChunk};

    let mut app = make_app();
    app.handle_agent_update(AgentUpdate::ThinkingChunk(ThinkingChunk::Delta(
        "first line\n\nlast line".into(),
    )));
    let phys_idx = app.thinking_mut().active.as_ref().unwrap().phys_idx;
    app.open_thinking_popup_at_physical_index(phys_idx);

    let text = render_thinking_popup_text(&mut app, 100, 30);
    let first = text.lines().position(|line| line.contains("first line"));
    let last = text.lines().position(|line| line.contains("last line"));
    assert!(
        last.zip(first)
            .is_some_and(|(last, first)| last >= first + 2),
        "thinking popup should retain the blank content line, got:\n{text}"
    );
}

#[test]
fn completed_thinking_popup_separates_adjacent_ordered_list_items() {
    let mut app = make_app();
    app.thinking_mut().blocks.push(ThinkingBlock {
        block_id: "test-thinking".into(),
        phys_idx: 0,
        content: "1. first item\n2. second item".into(),
        summary: "second item".into(),
        cached_markdown: vec![Line::from("1. first item"), Line::from("2. second item")],
        elapsed: Duration::ZERO,
        span: None,
    });
    app.activate_overlay(OverlayPopup::Thinking);
    app.thinking_mut().popup = Some(ThinkingPopup {
        block_id: "test-thinking".into(),
        phys_idx: 0,
        title: "Thinking".into(),
        scroll: 0,
        selection: None,
        selection_text: String::new(),
    });

    let text = render_thinking_popup_text(&mut app, 100, 30);
    let first = text.lines().position(|line| line.contains("1. first item"));
    let second = text
        .lines()
        .position(|line| line.contains("2. second item"));
    assert!(
        second
            .zip(first)
            .is_some_and(|(second, first)| second >= first + 2),
        "ordered thinking items should have a blank row between them, got:\n{text}"
    );
}

#[test]
fn thinking_popup_selection_reverses_selected_body_text_only() {
    let mut app = make_app();
    seed_thinking_popup(&mut app);
    let block = app
        .thinking_mut()
        .blocks
        .first_mut()
        .expect("thinking block");
    block.content = "alpha\nbeta".into();
    block.cached_markdown = vec![Line::from("alpha"), Line::from("beta")];
    app.thinking_mut().popup.as_mut().expect("popup").selection =
        Some(PopupTextSelection::new(0, 5));

    let terminal = render_thinking_popup_terminal(&mut app, 100, 30);
    let row = &app.mouse.popup_text_hit_rows[0];
    let buffer = terminal.backend().buffer();

    assert!(
        buffer[(row.text_x, row.screen_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    assert!(
        !buffer[(app.mouse.area(SurfaceId::ThinkingPopup).x, row.screen_y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
}

#[test]
fn thinking_popup_selection_maps_zwj_emoji_as_one_grapheme() {
    let mut app = make_app();
    seed_thinking_popup(&mut app);
    let block = app
        .thinking_mut()
        .blocks
        .first_mut()
        .expect("thinking block");
    block.content = "a👩‍💻b".into();
    block.cached_markdown = vec![Line::from("a👩‍💻b")];

    let _terminal = render_thinking_popup_terminal(&mut app, 100, 30);
    let row = &app.mouse.popup_text_hit_rows[0];
    let hit = row.hit(row.text_x + 1);

    assert_eq!(hit, crate::widgets::state::PopupTextHit::new(1, 12));
    assert_eq!(row.hit(row.text_x + 2), hit);
}

#[test]
fn thinking_popup_selection_text_matches_visible_markdown_text() {
    let mut app = make_app();
    seed_thinking_popup(&mut app);
    let block = app
        .thinking_mut()
        .blocks
        .first_mut()
        .expect("thinking block");
    block.content = "**bold reasoning**".into();
    block.cached_markdown = vec![Line::from("bold reasoning")];
    let full_content = block.content.clone();

    let _terminal = render_thinking_popup_terminal(&mut app, 100, 30);
    let popup = app.thinking_mut().popup.as_mut().expect("thinking popup");
    popup.selection = Some(PopupTextSelection::new(0, 4));

    assert_eq!(popup.selection_text, "bold reasoning");
    assert_eq!(popup.copy_content(&full_content), "bold");
}

#[test]
fn full_frame_done_status_renders_in_status_bar() {
    use tact_protocol::AgentUpdate;

    let mut app = make_app();
    app.handle_agent_update(AgentUpdate::StreamChunk("All done.".into()));
    app.handle_agent_update(AgentUpdate::TaskComplete("All done.".into()));

    let text = render_app_text(&mut app, 100, 24);

    assert!(
        text.contains("Done") || text.contains("done"),
        "done state should affect status bar, got:\n{text}"
    );
}

#[test]
fn full_frame_select_mode_shows_in_status_bar() {
    let mut app = make_app();
    app.input_mode = InputMode::Select;
    app.select.set(
        "Pick one".into(),
        vec!["A".into(), "B".into()],
        0,
        false,
        false,
    );

    let text = render_app_text(&mut app, 100, 24);

    assert!(
        text.contains("SELECT") || text.contains("Pick one"),
        "select mode should appear in status bar or popup, got:\n{text}"
    );
}

#[test]
fn main_area_markdown_stream_renders_in_log() {
    let mut app = make_app();
    app.handle_agent_update(tact_protocol::AgentUpdate::StreamChunk(
        "# Title\n\nBody paragraph.".into(),
    ));

    let text = render_main_area_text(&mut app, 100, 24);

    assert!(
        text.contains("Title") || text.contains("Body"),
        "markdown stream should render in log panel, got:\n{text}"
    );
}

#[test]
fn main_area_system_message_renders_in_log() {
    let mut app = make_app();
    app.add_system_message("System notice for render test".into());

    let text = render_main_area_text(&mut app, 100, 20);

    assert!(
        text.contains("System notice"),
        "system message should appear in log, got:\n{text}"
    );
}

#[test]
fn background_popup_keeps_the_listing_out_of_the_log() {
    let mut app = make_app();
    let listing = "```text\n018f3a2c  running   cargo build\n```";
    let log_len = app.log.items.len();
    app.handle_agent_update(tact_protocol::AgentUpdate::PopupMarkdown {
        title: "⚙️ Background Tasks".to_string(),
        source: listing.to_string(),
    });

    let popup = app.system_prompt_popup.as_ref().expect("background popup");
    assert_eq!(popup.title, "⚙️ Background Tasks");
    assert_eq!(popup.source, listing);
    assert_eq!(
        app.log.items.len(),
        log_len,
        "the listing is a read-out: it must not join the log"
    );

    let text = render_main_area_text(&mut app, 100, 30);
    assert!(
        text.contains("Background Tasks"),
        "popup title missing:\n{text}"
    );
    assert!(
        text.contains("018f3a2c"),
        "task row missing from the popup:\n{text}"
    );
}

#[test]
fn session_stats_popup_renders_gfm_table() {
    let mut app = make_app();
    let stats = concat!(
        "── Session Stats ──\n",
        "\n",
        "| Metric | Value |\n",
        "|--------|------:|\n",
        "| Elapsed | 1.0s |\n",
    );
    app.handle_agent_update(tact_protocol::AgentUpdate::PopupMarkdown {
        title: "Session Statistics".to_string(),
        source: stats.to_string(),
    });

    let popup = app
        .system_prompt_popup
        .as_ref()
        .expect("session stats popup");
    // The popup stores raw Markdown source and lays it out at render time.
    assert!(
        popup.source.contains('|'),
        "GFM table source should carry pipes:\n{}",
        popup.source
    );
    assert!(
        popup.source.lines().count() > 3,
        "GFM table source must be multi-line, got {}:\n{}",
        popup.source.lines().count(),
        popup.source
    );

    let text = render_main_area_text(&mut app, 100, 30);
    assert!(
        text.contains("Session Statistics"),
        "popup title missing:\n{text}"
    );
    assert!(text.contains("Metric"), "header missing:\n{text}");
    assert!(text.contains("Elapsed"), "row missing:\n{text}");

    // The session-stats popup reuses the system-prompt popup chrome, which
    // must show the bottom-border navigation hint like other scrollable
    // popups (code/mermaid).
    assert!(
        text.contains("j/k") && text.contains("scroll"),
        "session stats popup footer must show the j/k scroll hint, got:\n{text}"
    );
    assert!(
        text.contains("Esc") && text.contains("close"),
        "session stats popup footer must show Esc close, got:\n{text}"
    );

    let metric_pos = text.find("Metric").expect("Metric");
    let elapsed_pos = text.find("Elapsed").expect("Elapsed");
    assert!(
        text[metric_pos..elapsed_pos].contains('\n'),
        "Metric and Elapsed must stay on separate rows:\n{text}"
    );
}

#[test]
fn main_area_loading_spinner_when_executing() {
    use std::collections::HashMap;

    use tact_protocol::{AgentUpdate, PlanStep};

    let mut app = make_app();
    app.status = crate::widgets::state::Status::Executing {
        current_step: 0,
        total: 1,
    };
    app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
        "run tool",
        "bash",
        "bash1",
        HashMap::from([("command".to_string(), "sleep 1".to_string())]),
    )));
    app.handle_agent_update(StepCall::new(0, "bash1", "bash", "sleep 1").started());
    app.append_blank(LogItemKind::SystemTool);
    app.loading_idx = Some(app.log.items.len().saturating_sub(1));

    let text = render_main_area_text(&mut app, 100, 24);

    assert!(
        !text.trim().is_empty(),
        "executing log with loading placeholder should render, got:\n{text}"
    );
}

#[test]
fn open_diff_popup_after_edit_file_step_uses_git_diff() {
    use std::{collections::HashMap, process::Command};

    use tact_protocol::{AgentUpdate, PlanStep};

    let tmp = std::env::temp_dir().join(format!("tact-edit-popup-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let file = tmp.join("lib.rs");
    std::fs::write(&file, "fn old() {}").unwrap();

    let git = |args: &[&str]| {
        let mut cmd = Command::new("git");
        cmd.current_dir(&tmp)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .args(args);
        cmd.output().unwrap()
    };
    git(&["init"]);
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);

    std::fs::write(&file, "fn new() {}").unwrap();

    let mut app = make_app();
    app.work_dir = tmp.clone();

    let path = file.to_string_lossy().into_owned();
    app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
        "edit",
        "edit_file",
        "edit_popup",
        HashMap::from([
            ("path".to_string(), path.clone()),
            ("old_text".to_string(), "fn old() {}".into()),
            ("new_text".to_string(), "fn new() {}".into()),
        ]),
    )));
    app.handle_agent_update(StepCall::new(0, "edit_popup", "edit_file", path.clone()).started());
    app.handle_agent_update(
        StepCall::new(0, "edit_popup", "edit_file", path.clone())
            .message("wrote")
            .detail("fn new() {}")
            .duration_us(100)
            .finished(),
    );

    let phys_idx = app.tools_mut().blocks.last().expect("tool block").phys_idx;
    app.open_diff_popup_by_physical_index(phys_idx);

    let text = render_main_area_text(&mut app, 100, 30);
    let _ = std::fs::remove_dir_all(&tmp);

    assert!(
        text.contains("fn new()") || text.contains("@@") || text.contains('+'),
        "edit_file popup should render git diff, got:\n{text}"
    );
}

#[test]
fn full_frame_file_picker_empty_shows_placeholder() {
    let mut app = make_app();
    app.input_mode = InputMode::FilePicker;

    let text = render_app_text(&mut app, 80, 24);

    assert!(
        text.contains("No options"),
        "empty file picker should render placeholder, got:\n{text}"
    );
}

#[test]
fn diff_popup_renders_unified_diff_markers() {
    let diff_content = "\
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,5 +1,7 @@
 fn existing() {}
-fn removed() {}
+fn added() {}
 fn unchanged() {}
+fn another_new() {}
+fn yet_another() {}
";
    let mut app = make_app();
    app.activate_overlay(OverlayPopup::Diff);
    app.tools_mut().popup = Some(DiffPopup {
        tool_name: None,
        title: "edit_file".into(),
        file_path: None,
        git_diff_path: None,
        workspace_dir: None,
        inline_content: Some(diff_content.into()),
        lang: String::new(),
        use_diff_gutter: false,
        is_diff: true,
        scroll: 0,
        selection: None,
        cached_content: None,
        highlighted_lines: Vec::new(),
    });

    let text = render_main_area_text(&mut app, 100, 30);

    // Title indicates diff mode, not a language name
    assert!(
        text.contains("(diff,"),
        "diff popup title should indicate diff mode, got:\n{text}"
    );

    // All unified diff marker lines present
    assert!(text.contains("--- a/src/lib.rs"), "missing --- header");
    assert!(text.contains("+++ b/src/lib.rs"), "missing +++ header");
    assert!(text.contains("@@ -1,5 +1,7 @@"), "missing hunk header @@");

    // Deletion line shown with leading -
    assert!(text.contains("-fn removed()"), "missing deletion line");
    // Addition lines shown with leading +
    assert!(text.contains("+fn added()"), "missing addition line");
    assert!(text.contains("+fn another_new()"), "missing addition line");
    assert!(text.contains("+fn yet_another()"), "missing addition line");
    // Context lines included
    assert!(text.contains("fn existing()"), "missing context line");
    assert!(text.contains("fn unchanged()"), "missing context line");

    // No line numbers in diff mode
    let line_with_num = text
        .lines()
        .any(|l| l.trim_start().starts_with(|c: char| c.is_ascii_digit()));
    assert!(
        !line_with_num,
        "diff mode should not show line numbers, got:\n{text}"
    );
}

#[test]
fn diff_popup_no_diff_mode_shows_line_numbers_and_syntax() {
    let mut app = make_app();
    app.activate_overlay(OverlayPopup::Diff);
    app.tools_mut().popup = Some(DiffPopup {
        tool_name: None,
        title: "read_file".into(),
        file_path: None,
        git_diff_path: None,
        workspace_dir: None,
        inline_content: Some("fn one() {}\nfn two() {}".into()),
        lang: "rust".into(),
        use_diff_gutter: false,
        is_diff: false,
        scroll: 0,
        selection: None,
        cached_content: None,
        highlighted_lines: Vec::new(),
    });

    let text = render_main_area_text(&mut app, 100, 20);

    // Title shows language, not diff
    assert!(
        text.contains("(2 lines, rust"),
        "plain code popup should show lang in title, got:\n{text}"
    );
    assert!(!text.contains("(diff,"), "should not say diff in title");

    // Content rendered
    assert!(text.contains("fn one()"), "missing function one");
    assert!(text.contains("fn two()"), "missing function two");

    // Line numbers present (e.g. "1 fn one()" after border prefix)
    let has_line_num = text.contains("1 fn one()") && text.contains("2 fn two()");
    assert!(
        has_line_num,
        "plain mode should show line numbers, got:\n{text}"
    );
}

#[test]
fn open_diff_popup_after_edit_file_step_shows_minus_and_plus() {
    use std::{collections::HashMap, process::Command};

    use tact_protocol::{AgentUpdate, PlanStep};

    let tmp = std::env::temp_dir().join(format!("tact-edit-popup-mp-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let file = tmp.join("calc.rs");
    std::fs::write(&file, "fn add(a: i32, b: i32) -> i32 {\n    a + b\n}").unwrap();

    let git = |args: &[&str]| {
        let mut cmd = Command::new("git");
        cmd.current_dir(&tmp)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .args(args);
        cmd.output().unwrap()
    };
    git(&["init"]);
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);

    // Edit: change `a + b` to `a - b`
    std::fs::write(&file, "fn add(a: i32, b: i32) -> i32 {\n    a - b\n}").unwrap();

    let mut app = make_app();
    app.work_dir = tmp.clone();
    let path = file.to_string_lossy().into_owned();

    app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
        "edit",
        "edit_file",
        "edit_calc",
        HashMap::from([
            ("path".to_string(), path.clone()),
            ("old_text".to_string(), "a + b".into()),
            ("new_text".to_string(), "a - b".into()),
        ]),
    )));
    app.handle_agent_update(StepCall::new(0, "edit_calc", "edit_file", path.clone()).started());
    app.handle_agent_update(
        StepCall::new(0, "edit_calc", "edit_file", path.clone())
            .message("wrote")
            .detail("fn add(a: i32, b: i32) -> i32 {\n    a - b\n}")
            .duration_us(100)
            .finished(),
    );

    let phys_idx = app.tools_mut().blocks.last().expect("tool block").phys_idx;
    app.open_diff_popup_by_physical_index(phys_idx);

    let text = render_main_area_text(&mut app, 100, 30);
    let _ = std::fs::remove_dir_all(&tmp);

    // Unified diff must show both the removed line (-) and the added line (+)
    assert!(
        text.contains("-    a + b"),
        "git diff should show removed line '-    a + b', got:\n{text}"
    );
    assert!(
        text.contains("+    a - b"),
        "git diff should show added line '+    a - b', got:\n{text}"
    );
    // Context around the change
    assert!(
        text.contains("fn add"),
        "context line around diff should appear, got:\n{text}"
    );
    // Hunk header present
    assert!(
        text.contains("@@"),
        "diff should show @@ hunk header, got:\n{text}"
    );
}
#[test]
fn open_diff_popup_after_read_file_step_finish() {
    use std::collections::HashMap;

    use tact_protocol::{AgentUpdate, PlanStep};

    let mut app = make_app();
    let file = std::env::temp_dir().join(format!("tact-popup-{}.rs", std::process::id()));
    std::fs::write(&file, "fn popup_real_path() {}").expect("write temp file");
    let path = file.to_string_lossy().into_owned();

    app.handle_agent_update(AgentUpdate::StepAdded(PlanStep::new(
        "read",
        "read_file",
        "read_popup",
        HashMap::from([("path".to_string(), path.clone())]),
    )));
    app.handle_agent_update(StepCall::new(0, "read_popup", "read_file", path.clone()).started());
    app.handle_agent_update(
        StepCall::new(0, "read_popup", "read_file", path.clone())
            .detail("fn popup_real_path() {}")
            .duration_us(100)
            .finished(),
    );

    let phys_idx = app.tools_mut().blocks.last().expect("tool block").phys_idx;
    app.open_diff_popup_by_physical_index(phys_idx);

    assert_eq!(
        app.tools_mut()
            .popup
            .as_ref()
            .and_then(|p| p.tool_name.as_deref()),
        Some("read_file"),
        "the popup must carry the raw tool id of the block it was opened from"
    );

    let text = render_main_area_text(&mut app, 100, 30);
    let _ = std::fs::remove_file(&file);

    assert!(
        text.contains("popup_real_path"),
        "open_diff_popup should render file content from StepFinished tool block, got:\n{text}"
    );
    assert!(
        text.contains("read_file"),
        "the tool id must reach the popup bottom border, got:\n{text}"
    );
}

#[test]
fn tasks_dag_popup_renders_mermaid_markdown() {
    use tact_protocol::{TaskSnapshot, TaskStatusSnapshot};

    let mut app = make_app();
    app.task_panel_mut().snapshot = vec![
        TaskSnapshot {
            id: 1,
            subject: "root".into(),
            status: TaskStatusSnapshot::Completed,
            owner: String::new(),
            blocks: vec![2],
            blocked_by: Vec::new(),
            ..Default::default()
        },
        TaskSnapshot {
            id: 2,
            subject: "child".into(),
            status: TaskStatusSnapshot::Pending,
            owner: String::new(),
            blocks: Vec::new(),
            blocked_by: vec![1],
            ..Default::default()
        },
    ];
    app.open_task_dag_popup();
    let text = render_main_area_text(&mut app, 100, 30);
    assert!(
        text.contains("tasks-dag") || text.contains("DAG"),
        "popup chrome missing, got:\n{text}"
    );
    assert!(
        text.contains('─') || text.contains('│') || text.contains('#'),
        "expected mermaid diagram content, got:\n{text}"
    );
    assert!(
        text.contains("root") && text.contains("child"),
        "legend should list subjects, got:\n{text}"
    );
}

/// Buffer-level background check for the `/tasks-dag` overlay.
///
/// It is the newest popup drawn through the kit's `ScrollableTextPopup`
/// skeleton, and the log behind it is full of wide (CJK / box-drawing) glyphs —
/// exactly the case where a cell "restored" by a narrower repaint keeps a stale
/// style. Every cell of the popup rect must therefore carry `theme.bg`, not just
/// the rows that happen to hold text (see `docs/tui_rendering.md` and the
/// no-shadow rule in `AGENTS.md`).
#[test]
fn tasks_dag_popup_paints_the_theme_background_over_its_whole_rect() {
    use tact_protocol::{TaskSnapshot, TaskStatusSnapshot};

    let mut app = make_app();
    // Seed the log with wide glyphs so a leave-behind would be visible.
    app.handle_agent_update(tact_protocol::AgentUpdate::StreamChunk(
        "│ ── 中文宽字符 ── │\n".repeat(4),
    ));
    app.task_panel_mut().apply_snapshot(vec![TaskSnapshot {
        id: 1,
        subject: "root".into(),
        status: TaskStatusSnapshot::Pending,
        owner: String::new(),
        blocks: vec![2],
        blocked_by: Vec::new(),
        ..Default::default()
    }]);
    app.open_task_dag_popup();

    let terminal = render_main_area_terminal(&mut app, 100, 30);
    let area = app.mouse.area(SurfaceId::TaskDagPopup);
    assert!(!area.is_empty(), "the overlay must have rendered");

    let buffer = terminal.backend().buffer();
    let theme_bg = app.theme.bg;
    let mut wrong = Vec::new();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if buffer[(x, y)].bg != theme_bg {
                wrong.push(format!("({x},{y}) bg={:?}", buffer[(x, y)].bg));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "every cell of the popup must carry the theme background; offenders: {wrong:?}"
    );
}

#[test]
fn popup_footer_swaps_the_copy_hint_for_the_confirmation_after_a_copy() {
    let mut app = make_app();
    seed_code_popup(&mut app);

    // Nothing copied yet: the footer offers the key pair as usual.
    let before = render_main_area_text(&mut app, 100, 30);
    assert!(
        before.contains("copy"),
        "the copy hint must be offered:\n{before}"
    );
    assert!(
        !before.contains("Copied"),
        "no confirmation before a copy:\n{before}"
    );

    // A copy landed: the footer confirms instead of offering the key.
    app.copy_text("fn main() {}");
    let terminal = render_main_area_terminal(&mut app, 100, 30);
    let area = app.mouse.area(SurfaceId::CodePopup);
    assert!(!area.is_empty(), "code popup must have rendered");
    let buffer = terminal.backend().buffer();
    let bottom: String = (0..buffer.area.width)
        .map(|x| buffer[(x, area.bottom() - 1)].symbol().to_string())
        .collect();
    assert!(
        bottom.contains("Copied"),
        "the confirmation must replace the hint: {bottom}"
    );
    assert!(
        !bottom.contains("copy "),
        "the old hint must be gone while the confirmation shows: {bottom}"
    );

    // Drawn in the success color, on the popup's own background. Locate the
    // glyphs by their cell suffix, not by the flattened string index: a wide
    // grapheme earlier in the row leaves an empty continuation cell and shifts
    // every string offset past it.
    let theme = app.theme;
    let row = area.bottom() - 1;
    let copied_at = (0..buffer.area.width)
        .find(|x| {
            let suffix: String = (*x..buffer.area.width)
                .map(|col| buffer[(col, row)].symbol())
                .collect();
            suffix.starts_with("Copied")
        })
        .expect("confirmation column");
    for x in copied_at..copied_at + "Copied".len() as u16 {
        let cell = &buffer[(x, row)];
        assert_eq!(
            cell.fg, theme.success,
            "confirmation must use the success color"
        );
        assert_eq!(
            cell.bg, theme.bg,
            "the footer row keeps the popup background"
        );
    }
}

// ===== Popups must draw with the theme, not with literals =====
//
// Regression: the slash popup (and the palette, the file picker and the select
// popup) styled their rows with `Color::White` / `Color::Cyan` /
// `Color::DarkGray`. Under a light theme the popup's own background is white
// (`Theme::bg`), so every unselected row was white-on-white — the command list
// was invisible, and the highlighted row came out in Dark's cyan while the
// theme's accent is blue. The colors now come from `Theme`.

/// Row index of the first row whose flattened text contains `needle`.
fn row_y(buf: &ratatui::buffer::Buffer, needle: &str) -> u16 {
    for y in 0..buf.area.height {
        let row: String = (0..buf.area.width)
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect();
        if row.contains(needle) {
            return y;
        }
    }
    panic!("{needle:?} not found in:\n{}", buffer_text(buf));
}

/// The style of the cell where `needle` starts: scans the buffer cell by cell
/// so a wide glyph (emoji, CJK) earlier in the row cannot shift the answer.
fn cell_at<'a>(buf: &'a ratatui::buffer::Buffer, needle: &str) -> &'a ratatui::buffer::Cell {
    let width = buf.area.width;
    for y in 0..buf.area.height {
        for x in 0..width {
            let mut candidate = String::new();
            for dx in 0..needle.chars().count() as u16 {
                if let Some(cell) = buf.cell((x + dx, y)) {
                    candidate.push_str(cell.symbol());
                }
            }
            if candidate == needle {
                return &buf[(x, y)];
            }
        }
    }
    panic!("{needle:?} not found in:\n{}", buffer_text(buf));
}

fn light_app() -> App {
    use agent_tui_kit::theme::{Theme, ThemeName};
    let mut app = make_app();
    app.theme = Theme::from(ThemeName::Light);
    app
}

#[test]
fn slash_popup_rows_take_their_colors_from_the_theme() {
    let mut app = light_app();
    // The command list, not the `/skill ` subcommands: this is the surface the
    // regression was reported on.
    app.input_mode = InputMode::Insert;
    app.input = "/".into();
    app.input_cursor = 1;
    app.slash_command.active = true;
    app.slash_command.start_pos = 0;

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| super::test_harness::draw_full_ui(frame, frame.area(), &mut app))
        .expect("draw");
    let buf = terminal.backend().buffer();

    assert_eq!(
        cell_at(buf, "/theme").fg,
        app.theme.accent,
        "the highlighted row is the theme's accent"
    );
    assert_eq!(
        cell_at(buf, "/model").fg,
        app.theme.fg,
        "an unselected row is the theme's foreground — white here would be \
         white-on-white, because the popup background is `theme.bg`"
    );
    assert_ne!(cell_at(buf, "/model").fg, ratatui::style::Color::White);
}

#[test]
fn command_palette_selected_row_is_legible_on_a_light_theme() {
    let mut app = light_app();
    app.input_mode = InputMode::Palette;

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| super::test_harness::draw_full_ui(frame, frame.area(), &mut app))
        .expect("draw");
    let buf = terminal.backend().buffer();

    let selected = cell_at(buf, "theme");
    assert_eq!(
        selected.fg, app.theme.fg,
        "the selected palette row puts `theme.fg` on `theme.highlight`"
    );
    assert_eq!(selected.bg, app.theme.highlight);
}

#[test]
fn file_picker_selected_row_is_legible_on_a_light_theme() {
    let mut app = light_app();
    app.input_mode = InputMode::FilePicker;
    app.file_picker.options = vec!["src/main.rs".into(), "Cargo.toml".into()];
    app.file_picker.current_dir = app.work_dir.clone();
    app.file_picker.base_dir = app.work_dir.clone();

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| super::test_harness::draw_full_ui(frame, frame.area(), &mut app))
        .expect("draw");
    let buf = terminal.backend().buffer();

    assert_eq!(
        cell_at(buf, "main.rs").fg,
        app.theme.fg,
        "the selected file row must not use a literal white"
    );
}

#[test]
fn select_popup_rows_and_empty_hint_take_their_colors_from_the_theme() {
    let mut app = light_app();
    open_select_popup(&mut app, 3);

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| super::test_harness::draw_full_ui(frame, frame.area(), &mut app))
        .expect("draw");
    let buf = terminal.backend().buffer();

    assert_eq!(
        cell_at(buf, "model-00").fg,
        app.theme.fg,
        "the selected option is `theme.fg` over `theme.highlight`"
    );

    // And the empty state is muted, not a literal gray.
    let mut app = light_app();
    open_select_popup(&mut app, 0);
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| super::test_harness::draw_full_ui(frame, frame.area(), &mut app))
        .expect("draw");
    let buf = terminal.backend().buffer();
    let empty = app.msgs().select_empty;
    assert_eq!(cell_at(buf, empty).fg, app.theme.muted);
}

/// The invariant the literals broke, over every built-in theme: no popup row
/// may be painted in the popup's own background color.
#[test]
fn no_theme_draws_a_popup_row_in_its_own_background_color() {
    use agent_tui_kit::theme::{Theme, ThemeName};

    let mut unreadable = Vec::new();
    // `next()` cycles the full set; `ThemeName::all()` is private to the kit.
    let mut name = ThemeName::Dark;
    loop {
        let theme = Theme::from(name);
        let mut app = make_app();
        app.theme = theme;
        app.input_mode = InputMode::Insert;
        app.input = "/".into();
        app.input_cursor = 1;
        app.slash_command.active = true;
        app.slash_command.start_pos = 0;

        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| super::test_harness::draw_full_ui(frame, frame.area(), &mut app))
            .expect("draw");
        let buf = terminal.backend().buffer();

        let row = cell_at(buf, "/model");
        if row.fg == theme.bg {
            unreadable.push(format!("{name:?}: fg={:?} on bg={:?}", row.fg, theme.bg));
        }

        name = name.next();
        if name == ThemeName::Dark {
            break;
        }
    }
    assert!(
        unreadable.is_empty(),
        "popup rows painted in the popup background:\n{}",
        unreadable.join("\n")
    );
}

/// The scrollbar is drawn over the *popup* rect, not the body.
///
/// Four popups reach the bar through
/// `agent_tui_kit::render::popups::render_popup_scrollbar`, so a wrong rect here
/// moves the bar inward in all of them at once. `popup_inner` has already
/// excluded the border, so the bar's column is the last column of `popup_area`
/// and one past the body's right edge.
#[test]
fn the_popup_scrollbar_uses_the_popup_column_not_the_body_column() {
    let popup_area = ratatui::layout::Rect::new(5, 2, 12, 6);
    let backend = TestBackend::new(30, 12);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| {
            agent_tui_kit::render::popups::render_popup_scrollbar(frame, popup_area, 40, 6, 0);
        })
        .expect("draw");
    let buf = terminal.backend().buffer();

    let bar_col = popup_area.right() - 1;
    let painted = (popup_area.y..popup_area.bottom())
        .filter(|y| buf[(bar_col, *y)].symbol() != " ")
        .count();
    assert!(
        painted > 0,
        "the bar drew nothing in the popup's right column"
    );

    // Nothing may land in the column just outside the popup.
    for y in popup_area.y..popup_area.bottom() {
        assert_eq!(
            buf[(popup_area.right(), y)].symbol(),
            " ",
            "the bar spilled past the popup at row {y}"
        );
    }
}

// ── Subagent transcript popup ────────────────────────────────────────────
//
// The popup renders the child's *structured* transcript with the log's own
// cells, so these assert on structure (a card, a rendered Markdown run) and on
// the buffer invariant every render unit owes: blank cells carry `theme.bg`.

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

fn subagent_step(tool_id: &str, status: StepStatus) -> SubagentStep {
    SubagentStep {
        tool_id: tool_id.into(),
        tool_name: "read_file".into(),
        arg_summary: "src/main.rs".into(),
        arg_full: "src/main.rs".into(),
        status: match status {
            StepStatus::Success => SubagentStepStatus::Success,
            StepStatus::Failed => SubagentStepStatus::Failed,
            StepStatus::Cancelled => SubagentStepStatus::Cancelled,
        },
        message: "20 lines".into(),
        // Long enough to be capped: the overflow row that results is also the
        // block's own toggle, which the click tests need on screen.
        detail: Some(
            (0..20)
                .map(|i| format!("line {i}"))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        duration_us: Some(1_400),
        presentation: ToolPresentationInfo::generic("read_file"),
    }
}

/// Drive a real `spawn_subagent` card plus its transcript through the update
/// pipeline, then open the popup — the same path the host takes.
fn seed_subagent_popup(app: &mut App) {
    app.handle_agent_update(AgentUpdate::StepStarted {
        idx: 0,
        tool_id: "sa-1".into(),
        tool_name: "spawn_subagent".into(),
        arg_summary: "research".into(),
        // A generated brief, so the prompt's Markdown rendering is covered too.
        arg_full: "## Task\n\n1. **Find** the price".into(),
        presentation: subagent_presentation(),
    });
    for entry in [
        SubagentTranscriptEntry::Thinking {
            text: "check two sources".into(),
            duration_us: Some(1_200),
        },
        SubagentTranscriptEntry::Step(subagent_step("c1", StepStatus::Success)),
        SubagentTranscriptEntry::Assistant("Bitcoin is **up** today.".into()),
    ] {
        app.handle_agent_update(AgentUpdate::ToolTranscript {
            tool_id: "sa-1".into(),
            entry,
        });
    }
    app.open_subagent_popup_by_id("sa-1");
    assert!(app.has_subagent_popup(), "the popup must be open");
}

/// The view has no footer, so it draws the log's back-to-bottom pill on the
/// body's last row. Following the tail hides it; scrolling away shows it, and
/// clicking it returns to the tail.
#[test]
fn subagent_view_shows_a_back_to_bottom_pill_only_when_scrolled_away() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    // Open following, as a fresh view is: no pill.
    render_subagent_view_terminal(&mut app, 100, 40);
    assert!(
        app.mouse.chrome.subagent_scroll_back().is_empty(),
        "a following view must not offer the pill"
    );

    // Scroll away -> the pill appears and records its hit rect.
    if let Some(popup) = app.subagent_popup_mut() {
        popup.follow = false;
        popup.scroll = 0;
    }
    let terminal = render_subagent_view_terminal(&mut app, 100, 40);
    let text = buffer_text(terminal.backend().buffer());
    assert!(
        text.contains("Back to bottom"),
        "scrolled away, the pill must say so:\n{text}"
    );
    let hit = app.mouse.chrome.subagent_scroll_back();
    assert!(!hit.is_empty(), "the pill must record its hit rect");

    // Clicking it returns to the tail and re-arms following.
    handle_mouse_event(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: hit.x + 2,
            row: hit.y,
            modifiers: crossterm::event::KeyModifiers::empty(),
        },
    );
    let popup = app.subagent_popup().expect("view");
    assert!(popup.follow, "the click must resume following");
    assert_eq!(popup.scroll, u16::MAX, "and pin to the tail");
}

/// A child still streaming keeps a following view at the bottom, and lights
/// the badge for a reader who scrolled away.
#[test]
fn subagent_transcript_arrival_follows_or_badges() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    let _ = render_subagent_view_terminal(&mut app, 100, 40);

    // Following: new rows re-pin, no badge.
    app.subagent_scroll_to_bottom();
    app.handle_agent_update(AgentUpdate::ToolTranscriptStream {
        tool_id: "sa-1".into(),
        text: "streaming...".into(),
    });
    assert!(app.subagent_popup().unwrap().follow);
    assert!(!app.subagent_popup().unwrap().unseen);

    // Scrolled away: new rows badge instead of yanking the viewport.
    if let Some(popup) = app.subagent_popup_mut() {
        popup.follow = false;
        popup.scroll = 0;
    }
    app.handle_agent_update(AgentUpdate::ToolTranscriptStream {
        tool_id: "sa-1".into(),
        text: "streaming... more".into(),
    });
    let popup = app.subagent_popup().unwrap();
    assert!(!popup.follow, "the reader's place must be kept");
    assert!(popup.unseen, "and they must be told there is more below");
    assert_eq!(popup.scroll, 0);
}

/// A stream from a DIFFERENT subagent must not badge the open view: with two
/// children alive, acting on whatever popup is open would lie about which one
/// produced the new rows.
#[test]
fn another_subagents_stream_does_not_touch_the_open_view() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    let _ = render_subagent_view_terminal(&mut app, 100, 40);
    if let Some(popup) = app.subagent_popup_mut() {
        popup.follow = false;
        popup.scroll = 0;
        popup.unseen = false;
    }

    app.handle_agent_update(AgentUpdate::ToolTranscriptStream {
        tool_id: "some-other-child".into(),
        text: "not ours\n".into(),
    });
    let popup = app.subagent_popup().expect("view");
    assert!(
        !popup.unseen,
        "another child's rows must not badge this view"
    );
    assert_eq!(popup.scroll, 0, "and must not move it");
}

/// Scrolling back down to the end re-arms following and clears the badge —
/// the log's contract. Without it the pill stays up with nothing below it.
#[test]
fn scrolling_down_to_the_end_rearms_following() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    // A short viewport, so the seeded conversation overflows and scrolling is
    // meaningful (a fitting transcript has nothing to scroll).
    let _ = render_subagent_view_terminal(&mut app, 100, 12);
    assert!(
        app.subagent_popup()
            .and_then(|p| p.layout.as_ref())
            .is_some_and(|l| l.total_rows > 12),
        "the fixture must overflow for this test to mean anything"
    );

    // Scroll well past the top, then walk back down to the tail.
    app.subagent_scroll_by(-1000);
    let popup = app.subagent_popup().expect("view");
    assert!(!popup.follow, "scrolling up stops following");
    assert_eq!(popup.scroll, 0, "and clamps at the top");

    app.subagent_scroll_by(1000);
    let popup = app.subagent_popup().expect("view");
    assert!(popup.follow, "reaching the end re-arms following");
    assert!(!popup.unseen, "and clears the badge");
    assert_eq!(popup.scroll, u16::MAX, "pinned to the tail");
}

/// The wheel is the same decision as `j`/`k`: without clearing `follow`, the
/// next streamed row would yank a wheeled-away reader back to the bottom.
#[test]
fn wheel_up_stops_following_so_a_stream_cannot_yank_the_reader() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    // Short viewport: the transcript must overflow for a wheel-up to be a
    // decision about the tail.
    let _ = render_subagent_view_terminal(&mut app, 100, 12);
    assert!(app.subagent_popup().unwrap().follow, "opens following");

    handle_mouse_event(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 10,
            row: 10,
            modifiers: crossterm::event::KeyModifiers::empty(),
        },
    );
    assert!(
        !app.subagent_popup().unwrap().follow,
        "a wheel-up must stop following"
    );

    let before = app.subagent_popup().unwrap().scroll;
    app.handle_agent_update(AgentUpdate::ToolTranscriptStream {
        tool_id: "sa-1".into(),
        text: "new rows\n".into(),
    });
    let popup = app.subagent_popup().expect("view");
    assert_eq!(popup.scroll, before, "the reader must not be yanked back");
    assert!(popup.unseen, "and is told there is more below");
}

/// `Esc` closes through the one path, so the view's hit rects and its active id
/// go with it — a stale active id let a later update badge a closed view.
#[test]
fn closing_the_view_clears_its_hit_rects_and_active_id() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    let _ = render_subagent_view_terminal(&mut app, 100, 40);
    assert!(!app.mouse.chrome.subagent_back().is_empty());

    app.close_subagent_popup();
    assert!(!app.has_subagent_popup());
    assert!(app.mouse.chrome.subagent_back().is_empty());
    assert!(app.mouse.chrome.subagent_scroll_back().is_empty());

    // With the view closed, a transcript update must not resurrect its state.
    app.handle_agent_update(AgentUpdate::ToolTranscriptStream {
        tool_id: "sa-1".into(),
        text: "after close\n".into(),
    });
    assert!(app.subagent_popup().is_none(), "closed means closed");
}

/// Opening the view on a child that has started answering but committed no
/// entry yet must show that text, not a blank page.
///
/// That is the whole first turn: `ToolTranscript` is what creates the
/// transcript entry, so until the child's first tool call or completed turn the
/// map holds nothing for it — and both the prepare and the draw path used to
/// treat "no transcript" as "nothing to draw". The result was the state a
/// reader meets most often (they click the card to see what the child is
/// doing), rendering empty while the text was already there.
#[test]
fn a_child_thats_streaming_before_its_first_committed_entry_draws_its_text() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    // A fresh child: the map entry exists only because the fixture pushed
    // transcript entries, so drop it and keep the stream.
    app.tools_mut().transcripts.clear();
    app.handle_agent_update(AgentUpdate::ToolTranscriptStream {
        tool_id: "sa-1".into(),
        text: "the child is answering".into(),
    });
    app.open_subagent_popup_by_id("sa-1");
    assert!(app.has_subagent_popup(), "the view opens");

    let terminal = render_subagent_view_terminal(&mut app, 100, 40);
    let text = buffer_text(terminal.backend().buffer());
    assert!(
        text.contains("the child is answering"),
        "the streaming text must be on screen:\n{text}"
    );
}

fn render_subagent_view_terminal(app: &mut App, width: u16, height: u16) -> Terminal<TestBackend> {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| super::popups::subagent_popup::render_subagent_view(frame, frame.area(), app))
        .expect("draw");
    terminal
}

#[test]
fn subagent_popup_draws_blocks_and_rendered_markdown() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    let terminal = render_subagent_view_terminal(&mut app, 100, 40);
    let text = buffer_text(terminal.backend().buffer());

    // The marker's emoji is two cells wide, so the buffer shows its
    // continuation cell as a second space — assert on the glyph, not on the
    // spacing.
    assert!(
        text.contains("💬") && text.contains("Task"),
        "the prompt leads with the user marker:\n{text}"
    );
    assert!(
        !text.contains("##") && !text.contains("**"),
        "the prompt is a generated brief: its Markdown must render, not print:\n{text}"
    );
    assert!(
        text.contains("🧠") && text.contains("Thought"),
        "thinking block:\n{text}"
    );
    assert!(text.contains("📖  Read  src/main.rs"), "tool card:\n{text}");
    assert!(
        text.contains("Bitcoin is up today."),
        "assistant Markdown must be rendered, not raw:\n{text}"
    );
    assert!(
        !text.contains("**"),
        "the Markdown source must not reach the screen:\n{text}"
    );
}

/// The popup's body is drawn by units of our own (`TextRowsCell`, `BlockCell`);
/// a `Paragraph` writes only the glyphs it has, so the row tails have to be
/// painted explicitly or the previous frame's style survives there.
///
/// Two surfaces are legitimate — the panel background, and the code band under
/// a tool's output — so the invariant is that every blank cell was *painted by
/// a unit*, never that they all carry the same colour.
#[test]
fn subagent_popup_blank_cells_are_owned_by_a_unit() {
    let mut app = make_app();
    let surfaces = [app.theme.bg, app.theme.code_block_bg()];
    seed_subagent_popup(&mut app);
    let terminal = render_subagent_view_terminal(&mut app, 100, 40);
    let buf = terminal.backend().buffer();

    let body = app.mouse.popup_text_body_area;
    assert!(!body.is_empty(), "the popup body must be recorded");
    let mut blanks = 0;
    for y in body.y..body.bottom() {
        // The cell after a wide grapheme (emoji / CJK) is the one exception:
        // ratatui marks it skipped in the buffer diff so the terminal draws
        // both halves from the glyph itself, so it never reaches the screen
        // and its background here is whatever the backend started with.
        let mut continuation = false;
        for x in body.x..body.right() {
            let cell = &buf[(x, y)];
            let is_continuation = std::mem::take(&mut continuation);
            continuation = !is_continuation && cell.symbol().cell_width() > 1;
            if is_continuation || cell.symbol() != " " {
                continue;
            }
            blanks += 1;
            assert!(
                surfaces.contains(&cell.bg),
                "blank cell at ({x}, {y}) was left at {:?} — no unit owns it",
                cell.bg
            );
        }
    }
    assert!(blanks > 0, "the body should have blank cells to check");
}

#[test]
fn subagent_popup_records_hit_rows_for_its_selectable_text() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    render_subagent_view_terminal(&mut app, 100, 40);
    let body = app.mouse.popup_text_body_area;
    let rows = &app.mouse.popup_text_hit_rows;

    assert!(!rows.is_empty(), "text rows must be selectable");
    assert!(
        rows.iter()
            .all(|row| row.screen_y >= body.y && row.screen_y < body.bottom()),
        "every hit row must land inside the body"
    );
    // Screen order matters: `popup_text_hit` clamps a drag past either end to
    // the first / last row.
    let mut sorted = rows.iter().map(|row| row.screen_y).collect::<Vec<_>>();
    sorted.sort_unstable();
    assert_eq!(
        sorted,
        rows.iter().map(|row| row.screen_y).collect::<Vec<_>>(),
        "hit rows must be in screen order"
    );
}

/// The view draws no footer (it is not a popup), so the breadcrumb row is the
/// only place its one real key can be advertised — and it must flip with the
/// state it toggles. The key is the *bulk* gesture: per block is a click.
#[test]
fn subagent_view_breadcrumb_advertises_the_expand_toggle() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    let text = buffer_text(
        render_subagent_view_terminal(&mut app, 100, 40)
            .backend()
            .buffer(),
    );
    assert!(text.contains("‹ 1. Subagent"), "{text}");
    assert!(text.contains("Enter expand all"), "{text}");
    assert!(!text.contains("Enter collapse all"), "{text}");

    app.toggle_subagent_expanded();
    let text = buffer_text(
        render_subagent_view_terminal(&mut app, 100, 40)
            .backend()
            .buffer(),
    );
    assert!(text.contains("Enter collapse all"), "{text}");
    assert!(!text.contains("Enter expand all"), "{text}");
}

/// A running child is still working, so its phase glyph animates: the drawn cell
/// follows the tick, while the layout (and the copy buffer) keep the semantic
/// `● Running` — the body is cached and must not be rebuilt to move one glyph.
#[test]
fn the_running_glyph_follows_the_animation_tick() {
    let mut app = make_app();
    crate::render::test_harness::seed_subagent_view_with(&mut app, SubagentStepStatus::Running);

    let drawn_glyph = |app: &mut App| {
        let terminal = render_subagent_view_terminal(app, 100, 40);
        let buf = terminal.backend().buffer();
        let mut found = None;
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let symbol = buf[(x, y)].symbol();
                let mut chars = symbol.chars();
                if let (Some(glyph), None) = (chars.next(), chars.next())
                    && agent_tui_kit::widgets::tool_widget::TOOL_RUNNING_SPINNER.contains(&glyph)
                {
                    found = Some(glyph);
                }
            }
        }
        found
    };

    app.spinner_frame = 0;
    let first = drawn_glyph(&mut app).expect("the running glyph is drawn");
    app.spinner_frame = 3;
    let third = drawn_glyph(&mut app).expect("the running glyph is drawn");
    assert_ne!(first, third, "the glyph must follow the tick");

    let layout = app
        .subagent_popup()
        .expect("view")
        .layout
        .clone()
        .expect("layout");
    assert!(
        layout.selection_text.contains("● Running"),
        "the copy buffer keeps the semantic marker:\n{}",
        layout.selection_text
    );
}

/// A selection is one global byte range, and a row's grapheme hits are global
/// too. A segment whose bytes start later than 0 — every segment but the first —
/// must still highlight: intersecting in the segment's *own* space made the
/// highlight vanish, which reads as "this text cannot be selected".
#[test]
fn a_selection_over_a_later_text_segment_highlights_it() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    render_subagent_view_terminal(&mut app, 100, 40);
    let layout = app
        .subagent_popup()
        .expect("view")
        .layout
        .clone()
        .expect("layout");
    let at = layout
        .selection_text
        .find("Bitcoin")
        .expect("the assistant text is in the copy buffer");
    app.subagent_popup_mut().expect("view").selection =
        Some(PopupTextSelection::new(at, at + "Bitcoin".len()));

    let terminal = render_subagent_view_terminal(&mut app, 100, 40);
    let buf = terminal.backend().buffer();
    let row = app
        .mouse
        .popup_text_hit_rows
        .iter()
        .find(|hit| hit.line_start == at)
        .expect("the assistant text is a hit row");

    let reversed = |x: u16| buf[(x, row.screen_y)].modifier.contains(Modifier::REVERSED);
    assert!(
        (0.."Bitcoin".len() as u16).all(|i| reversed(row.text_x + i)),
        "the selected word must be highlighted:\n{}",
        buffer_text(buf)
    );
    assert!(
        !reversed(row.text_x + "Bitcoin".len() as u16),
        "the highlight stops at the selection's end:\n{}",
        buffer_text(buf)
    );
}

/// The view is a reading surface: a tool call's command and output are text like
/// any other, so they are selectable. The rail is *cells without bytes*, so the
/// highlight starts where the content does.
#[test]
fn a_selection_over_a_tool_block_highlights_its_text() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    render_subagent_view_terminal(&mut app, 100, 40);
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
    app.subagent_popup_mut().expect("view").selection =
        Some(PopupTextSelection::new(at, at + "line 3".len()));

    let terminal = render_subagent_view_terminal(&mut app, 100, 40);
    let buf = terminal.backend().buffer();
    let row = app
        .mouse
        .popup_text_hit_rows
        .iter()
        .find(|hit| hit.line_start == at)
        .expect("a block row is a hit row");

    let reversed = |x: u16| buf[(x, row.screen_y)].modifier.contains(Modifier::REVERSED);
    // The row draws `    │ line 3`: a 6-cell rail, then the text.
    let content = row.text_x + 6;
    assert!(
        !(row.text_x..content).any(reversed),
        "the rail must not be highlighted: {row:?}"
    );
    assert!(
        (0.."line 3".len() as u16).all(|i| reversed(content + i)),
        "the selected output line must be highlighted:\n{}",
        buffer_text(buf)
    );
}

/// Rg's report: the content sat on its last row while the bar still showed a gap
/// at the bottom. At the tail the thumb has to sit flush against the `▼`.
#[test]
fn the_view_scrollbar_reaches_the_bottom_at_the_tail() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    // Short enough that the transcript actually scrolls.
    render_subagent_view_terminal(&mut app, 100, 16);

    app.subagent_popup_mut().expect("view").scroll = u16::MAX;
    let terminal = render_subagent_view_terminal(&mut app, 100, 16);
    let buf = terminal.backend().buffer();

    // The bar owns the column right of the body; its first and last rows are the
    // `▲` / `▼` arrow heads, so a flush thumb ends one row above the bottom.
    let body = app.mouse.popup_text_body_area;
    let bar_col = body.right();
    let thumb_last = (body.y..body.bottom()).rfind(|y| buf[(bar_col, *y)].symbol() == "█");
    assert!(
        thumb_last.is_some(),
        "the thumb must be drawn:\n{}",
        buffer_text(buf)
    );
    assert_eq!(
        thumb_last,
        Some(body.bottom() - 2),
        "the thumb must reach the end of the track at the last offset"
    );
}

/// The scroll is clamped where it is **stored**, not only where it is drawn:
/// `G` parks it at the `u16::MAX` sentinel, and a value that never comes back
/// inside the range makes the next `k` scroll from 65535 — the view looks frozen.
#[test]
fn the_view_writes_the_clamped_scroll_back() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    // Short enough that the transcript overflows, so the clamp is not a no-op.
    render_subagent_view_terminal(&mut app, 100, 16);
    let body_height = app.mouse.popup_text_body_area.height as usize;
    let total = app
        .subagent_popup()
        .expect("view")
        .layout
        .as_ref()
        .expect("layout")
        .total_rows;
    assert!(
        total > body_height,
        "the seeded transcript must overflow the viewport ({total} rows in {body_height})"
    );

    app.subagent_popup_mut().expect("view").scroll = u16::MAX;
    render_subagent_view_terminal(&mut app, 100, 16);

    assert_eq!(
        app.subagent_popup().expect("view").scroll as usize,
        total - body_height,
        "the sentinel must be replaced by the true bottom"
    );
}

/// A capped block's overflow row states the count *and* the gesture, and the
/// renderer reports that row's screen rect — the click ladder hit-tests against
/// it, so it has to be the row the text is actually on.
#[test]
fn subagent_view_reports_the_overflow_row_as_a_click_target() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    let terminal = render_subagent_view_terminal(&mut app, 100, 40);
    let text = buffer_text(terminal.backend().buffer());

    assert!(text.contains("more lines"), "{text}");
    assert!(
        text.contains("expand"),
        "the row states the gesture: {text}"
    );

    let (key, rect) = app
        .mouse
        .chrome
        .subagent_block_toggles()
        .first()
        .cloned()
        .expect("a capped block draws a toggle row");
    assert_eq!(key, "c1");
    assert_eq!(rect.height, 1, "a toggle is one row");
    assert!(
        rect.y > app.mouse.chrome.subagent_back().y,
        "it lives in the body, not on the breadcrumb"
    );
    let drawn: String = (rect.x..rect.right())
        .map(|x| terminal.backend().buffer()[(x, rect.y)].symbol())
        .collect();
    assert!(
        drawn.contains("more lines"),
        "the rect is on the row it describes: {drawn:?}"
    );
}

/// The hint is dropped before it eats the title: the title is what says *which*
/// subagent this is, and a clipped `Enter exp` helps nobody.
#[test]
fn subagent_view_drops_the_hint_before_it_eats_the_title() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    let text = buffer_text(
        render_subagent_view_terminal(&mut app, 20, 40)
            .backend()
            .buffer(),
    );

    assert!(text.contains("‹"), "the chevron is the promise: {text}");
    assert!(
        !text.contains("Enter"),
        "no room for the hint, so it must not be drawn: {text}"
    );
}

/// The breadcrumb row is a `Paragraph` over a painted background, and a
/// `Paragraph` writes only the glyphs it has — the row's tail must still carry
/// `theme.bg` (AGENTS.md render invariant).
#[test]
fn subagent_view_breadcrumb_blank_cells_carry_the_theme_background() {
    let mut app = make_app();
    seed_subagent_popup(&mut app);
    let terminal = render_subagent_view_terminal(&mut app, 100, 40);
    let buf = terminal.backend().buffer();
    let row = app.mouse.chrome.subagent_back();
    assert!(!row.is_empty(), "the back affordance must be recorded");
    assert_eq!(row.height, 1, "it is exactly the breadcrumb row");

    // The title carries an emoji, so the cell after it is a wide-grapheme
    // continuation: ratatui skips it in the diff (see the body's blank-cell
    // test for the same exception).
    let mut continuation = false;
    let mut blanks = 0;
    for x in row.x..row.right() {
        let cell = &buf[(x, row.y)];
        let is_continuation = std::mem::take(&mut continuation);
        continuation = !is_continuation && cell.symbol().cell_width() > 1;
        if is_continuation || cell.symbol() != " " {
            continue;
        }
        blanks += 1;
        assert_eq!(
            cell.bg, app.theme.bg,
            "blank cell at ({x}, {}) was left at {:?} — no unit owns it",
            row.y, cell.bg
        );
    }
    assert!(
        blanks > 0,
        "the breadcrumb should have blank cells to check"
    );
}
