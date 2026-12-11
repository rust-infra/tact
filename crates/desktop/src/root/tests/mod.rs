use gpui::{Element as _, Focusable as _, TestAppContext, VisualTestContext, px, size};
use gpui_component::Root;
use tact_desktop_core::{
    DesktopConfig, LatestToolView, MessagePhase, SessionEpoch, StateCommit, ToolBody, ToolMetaView,
    ToolOutputView,
};

use super::*;

use crate::ui::process::yielded_plans;

fn install_test_config(config: &DesktopConfig) {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| config.install_process_config().unwrap());
}

fn install_one_long_and_one_short_project(this: &mut DesktopRoot, cx: &mut Context<DesktopRoot>) {
    let busy_project = tact_desktop_core::ProjectId("project-a".into());
    let quiet_project = tact_desktop_core::ProjectId("project-b".into());
    let mut snapshot = (*this.snapshot).clone();
    snapshot.project = tact_desktop_core::ProjectView {
        id: Some(busy_project.clone()),
        root: Some("/tmp/project-a".into()),
        display_name: "Project A".into(),
        branch: Some("main".into()),
        head: Some("1111111".into()),
        repository: None,
        available: true,
    };
    snapshot.projects = vec![
        snapshot.project.clone(),
        tact_desktop_core::ProjectView {
            id: Some(quiet_project.clone()),
            root: Some("/tmp/project-b".into()),
            display_name: "Project B".into(),
            branch: Some("feature".into()),
            head: Some("2222222".into()),
            repository: None,
            available: true,
        },
    ]
    .into();
    let now = chrono::Utc::now();
    let mut items = Vec::new();
    for index in 0..40 {
        items.push(tact_desktop_core::SessionSummaryView {
            id: format!("session-a-{index}"),
            project_id: busy_project.clone(),
            root_dir: "/tmp/project-a".into(),
            title: format!("Session A{index}"),
            updated_at: now - chrono::Duration::minutes(index as i64),
            archived_at: None,
            pinned_at: None,
            locked: false,
            message_count: 1,
            search_score: 0,
        });
    }
    items.push(tact_desktop_core::SessionSummaryView {
        id: "session-b".into(),
        project_id: quiet_project,
        root_dir: "/tmp/project-b".into(),
        title: "Session B".into(),
        updated_at: now - chrono::Duration::hours(1),
        archived_at: None,
        pinned_at: None,
        locked: false,
        message_count: 1,
        search_score: 0,
    });
    snapshot.sessions.items = items;
    snapshot.sessions.selected = None;
    this.snapshot = Arc::new(snapshot);
    cx.notify();
}

fn install_two_project_sessions(this: &mut DesktopRoot, cx: &mut Context<DesktopRoot>) {
    let first_project = tact_desktop_core::ProjectId("project-a".into());
    let second_project = tact_desktop_core::ProjectId("project-b".into());
    let mut snapshot = (*this.snapshot).clone();
    snapshot.project = tact_desktop_core::ProjectView {
        id: Some(first_project.clone()),
        root: Some("/tmp/project-a".into()),
        display_name: "Project A".into(),
        branch: Some("main".into()),
        head: Some("1111111".into()),
        repository: None,
        available: true,
    };
    snapshot.projects = vec![
        snapshot.project.clone(),
        tact_desktop_core::ProjectView {
            id: Some(second_project.clone()),
            root: Some("/tmp/project-b".into()),
            display_name: "Project B".into(),
            branch: Some("feature".into()),
            head: Some("2222222".into()),
            repository: None,
            available: true,
        },
    ]
    .into();
    let now = chrono::Utc::now();
    snapshot.sessions.items = vec![
        tact_desktop_core::SessionSummaryView {
            id: "session-a".into(),
            project_id: first_project,
            root_dir: "/tmp/project-a".into(),
            title: "Session A".into(),
            updated_at: now,
            archived_at: None,
            pinned_at: None,
            locked: false,
            message_count: 1,
            search_score: 0,
        },
        tact_desktop_core::SessionSummaryView {
            id: "session-b".into(),
            project_id: second_project,
            root_dir: "/tmp/project-b".into(),
            title: "Session B".into(),
            updated_at: now - chrono::Duration::hours(1),
            archived_at: None,
            pinned_at: None,
            locked: false,
            message_count: 1,
            search_score: 0,
        },
    ];
    snapshot.sessions.selected = None;
    this.snapshot = Arc::new(snapshot);
    cx.notify();
}

fn set_transcript_session(
    this: &mut DesktopRoot,
    session_id: &str,
    epoch: u64,
    transcript: &TranscriptView,
    cx: &mut Context<DesktopRoot>,
) {
    let mut snapshot = (*this.snapshot).clone();
    snapshot.session.id = Some(SessionId(session_id.into()));
    snapshot.session.epoch = SessionEpoch(epoch);
    snapshot.transcript = transcript.clone();
    this.snapshot = Arc::new(snapshot);
    this.transcript_cache.clear_dirty();
    let count = transcript.len();
    this.scroller.update(cx, |state, cx| state.reset(count, cx));
    cx.notify();
}

fn probe_dir(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "tact-desktop-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn probe_root(
    cx: &mut TestAppContext,
) -> (
    Entity<DesktopRoot>,
    &mut VisualTestContext,
    DesktopController,
    PathBuf,
) {
    let data_dir = probe_dir("data");
    let config = DesktopConfig::load(data_dir.clone()).unwrap();
    install_test_config(&config);
    let (controller, _events) = DesktopController::start(config).unwrap();
    let shutdown = controller.clone();
    let (root, window) = cx.add_window_view(move |window, cx| {
        gpui_component::init(cx);
        crate::theme::apply(DesktopTheme::Tact, Appearance::Light, Some(window), cx);
        DesktopRoot::new_for_test(controller, window, cx)
    });
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    (root, window, shutdown, data_dir)
}

fn draw(window: &mut VisualTestContext) {
    window.update(|window, cx| window.draw(cx).clear(cx));
}

/// Sends one wheel tick over `at` and asserts the first and last rows of
/// one scroll container both moved by more than a row. The frame is drawn
/// afterwards, so callers can inspect the post-scroll state.
fn assert_scrolls_past_cap(
    window: &mut VisualTestContext,
    at: gpui::Point<gpui::Pixels>,
    first: &'static str,
    last: &'static str,
) -> gpui::Bounds<gpui::Pixels> {
    let first_before = window.debug_bounds(first).expect(first);
    let last_before = window.debug_bounds(last).expect(last);
    window.simulate_event(gpui::ScrollWheelEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-2000.))),
        ..Default::default()
    });
    draw(window);
    let first_after = window.debug_bounds(first).expect(first);
    let last_after = window.debug_bounds(last).expect(last);
    assert!(
        first_before.origin.y - first_after.origin.y > px(100.)
            && last_before.origin.y - last_after.origin.y > px(100.),
        "the list must scroll past its cap: first {first_before:?} -> {first_after:?}, \
         last {last_before:?} -> {last_after:?}"
    );
    last_after
}

/// A tool result long enough to overflow the detail column several times
/// over: 300 numbered lines.
fn long_output_transcript() -> TranscriptView {
    let mut long = String::new();
    for line in 1..=300 {
        long.push_str(&format!("line {line}: the tool wrote one more line\n"));
    }
    let long: std::sync::Arc<str> = long.into();
    let rows = tact_desktop_core::fixtures::demo_transcript()
        .iter()
        .map(|row| {
            let mut row = (**row).clone();
            if let RowBody::ToolGroup(group) = &mut row.body {
                let items = group
                    .items
                    .iter()
                    .map(|item| match item {
                        ToolGroupItem::Tool(tool) if group.items.first() == Some(item) => {
                            let mut tool = tool.clone();
                            tool.output.detail = Some(long.clone());
                            ToolGroupItem::Tool(tool)
                        }
                        other => other.clone(),
                    })
                    .collect::<Vec<_>>();
                group.items = items.into();
            }
            std::sync::Arc::new(row)
        })
        .collect::<Vec<_>>();
    TranscriptView::from_rows(rows)
}

/// Boot the shell on the fixed demo transcript with the ledger open.
fn probe_trajectory(
    cx: &mut TestAppContext,
) -> (
    Entity<DesktopRoot>,
    &mut VisualTestContext,
    DesktopController,
    PathBuf,
) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let mut snapshot = window.update(|_, cx| (*root.read(cx).snapshot).clone());
    snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.set_snapshot_for_capture(std::sync::Arc::new(snapshot), cx);
            this.capture_set_run_tab(RunTab::Trajectory, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    (root, window, shutdown, data_dir)
}

fn summary_row(id: u64, body: RowBody) -> Arc<TranscriptRow> {
    Arc::new(TranscriptRow {
        id: RowId::new(id),
        message_ordinal: None,
        ordinal: id,
        loop_id: None,
        time: None,
        body,
    })
}

fn summary_thinking(status: RowStatus) -> RowBody {
    RowBody::Thinking(tact_desktop_core::transcript::ThinkingRow {
        markdown: Arc::from("plan"),
        status,
        duration_ms: None,
    })
}

fn summary_tool_group(loop_id: tact_desktop_core::LoopId, status: RowStatus) -> RowBody {
    use tact_desktop_core::{
        ToolBody, ToolGroupItem, ToolGroupRow, ToolMetaView, ToolOutputView, ToolRow,
    };
    RowBody::ToolGroup(ToolGroupRow {
        loop_id,
        items: Arc::from([ToolGroupItem::Tool(ToolRow {
            id: RowId::new(12),
            tool_id: Arc::from("tool-1"),
            name: Arc::from("bash"),
            arg_summary: Arc::from("echo hi"),
            arg_full: None,
            status,
            body: ToolBody::None,
            output: ToolOutputView::default(),
            meta: ToolMetaView::default(),
            subagent: None,
            expanded: false,
            keep_live: false,
            destructive: false,
            duration_ms: None,
        })]),
        summary: Arc::from("bash"),
        collapsed: true,
        collapse_override: None,
    })
}

#[test]
fn setting_values_keep_their_typed_forms() {
    assert!(matches!(
        setting_value(SettingId::ThemeFamily, "claude"),
        FormValue::Setting(SettingId::ThemeFamily, SettingValue::Choice(value))
            if value == "claude"
    ));
    assert!(matches!(
        setting_value(SettingId::Notifications, "false"),
        FormValue::Setting(SettingId::Notifications, SettingValue::Bool(false))
    ));
}

mod composer;
mod extensions;
mod gates;
mod inspector;
mod readers;
mod sessions;
mod shell;
mod trajectory;
mod transcript;
