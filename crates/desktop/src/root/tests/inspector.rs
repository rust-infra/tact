use super::*;

#[gpui::test]
fn background_readers_preserve_ansi_output(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.inspector.background = Arc::from([tact_desktop_core::BackgroundTaskView {
                id: Arc::from("ansi-background"),
                command: Arc::from("echo colored output"),
                status: tact_protocol::BackgroundTaskStatusSnapshot::Completed,
                started_at: 0,
                finished_at: Some(1),
                output_tail: Arc::from("\u{1b}[31mRED normal\u{1b}[0m"),
                output_path: None,
            }]);
            this.snapshot = Arc::new(snapshot);
            this.select_inspector(InspectorTab::Background, cx);
        });
        window.draw(cx).clear(cx);
    });
    let open = window
        .debug_bounds("open-background-ansi-background")
        .expect("the background task open action");
    window.simulate_click(open.center(), gpui::Modifiers::default());
    window.update(|_, cx| {
        assert_eq!(
            root.read(cx).pending_reader,
            Some(ReaderRef::Background("ansi-background".into())),
            "the background task action must preserve its typed reader reference"
        );
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.open_transcript_reader_for_test(
                ReaderRef::Background("ansi-background".into()),
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("reader-background-ansi").is_some(),
        "background output with ANSI escapes must use the coloured reader"
    );
    assert!(
        window.debug_bounds("reader-ansi").is_some(),
        "the coloured background surface must mount"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn the_background_inspector_leads_with_running_work(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.inspector.background = Arc::from([
                tact_desktop_core::BackgroundTaskView {
                    id: Arc::from("finished"),
                    command: Arc::from("cargo check"),
                    status: tact_desktop_core::BackgroundTaskStatusSnapshot::Completed,
                    started_at: 1,
                    finished_at: Some(2),
                    ..tact_desktop_core::BackgroundTaskView::default()
                },
                tact_desktop_core::BackgroundTaskView {
                    id: Arc::from("newer"),
                    command: Arc::from("sleep 30"),
                    status: tact_desktop_core::BackgroundTaskStatusSnapshot::Running,
                    started_at: 900,
                    ..tact_desktop_core::BackgroundTaskView::default()
                },
                tact_desktop_core::BackgroundTaskView {
                    id: Arc::from("older"),
                    command: Arc::from("tail -f log"),
                    status: tact_desktop_core::BackgroundTaskStatusSnapshot::Running,
                    started_at: 500,
                    ..tact_desktop_core::BackgroundTaskView::default()
                },
            ]);
            this.snapshot = Arc::new(snapshot);
            this.select_inspector(InspectorTab::Background, cx);
        });
        window.draw(cx).clear(cx);
    });

    // The tab is reachable as a fifth inspector facet, not a dialog.
    assert!(
        window.debug_bounds("inspector-tab-4").is_some(),
        "Background is the fifth inspector tab"
    );
    assert!(
        window
            .debug_bounds("background-inspector-summary")
            .is_some(),
        "the tab paints its own summary rather than an overlay"
    );

    // Running work leads and the newest start wins within the group; the
    // finished task keeps a row but sinks below both.
    let newer = window
        .debug_bounds("background-row-newer")
        .expect("running task row");
    let older = window
        .debug_bounds("background-row-older")
        .expect("running task row");
    let finished = window
        .debug_bounds("background-row-finished")
        .expect("finished tasks stay listed");
    assert!(
        newer.origin.y < older.origin.y,
        "newest running task leads: {newer:?} vs {older:?}"
    );
    assert!(
        older.origin.y < finished.origin.y,
        "a finished task sinks below running ones: {older:?} vs {finished:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn goal_commands_open_the_goals_inspector(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.id = Some(SessionId("goal-session".into()));
            this.snapshot = Arc::new(snapshot);
            this.execute_command(
                CommandId::Builtin(BuiltinCommand::Goal),
                CommandArguments::default(),
                window,
                cx,
            );
            assert!(this.right_visible);
            this.execute_command(
                CommandId::BuiltinPath {
                    root: BuiltinCommand::Goal,
                    path: vec!["goal", "list"],
                },
                CommandArguments::default(),
                window,
                cx,
            );
            assert!(this.right_visible);
        });
    });
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn goal_create_arguments_preserve_objective_and_acceptance_criteria() {
    let args = goal_create_arguments(
        "  ship desktop  ",
        "Windows builds;\n Linux builds\n\nmacOS builds;",
    );
    assert_eq!(
        args.tokens,
        vec![
            "create",
            "ship desktop",
            "--",
            "Windows builds;Linux builds;macOS builds"
        ]
    );
}

#[gpui::test]
fn inspector_tabs_switch_through_the_real_controller(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.right_visible = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    // The strip paints Run, Context, Goals, Subagents, Background: Context
    // sits right after Run and the digit shortcuts follow the same order.
    let context = window
        .debug_bounds("inspector-tab-1")
        .expect("Context inspector tab");
    window.simulate_click(context.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        window.update(|_, cx| root.read(cx).snapshot.inspector.tab),
        InspectorTab::Context
    );
    assert_eq!(
        window.update(|_, cx| root.read(cx).inspector_tab_shift),
        1.0,
        "moving right slides the incoming page in from the right"
    );

    let goals = window
        .debug_bounds("inspector-tab-2")
        .expect("Goals inspector tab");
    window.simulate_click(goals.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        window.update(|_, cx| root.read(cx).snapshot.inspector.tab),
        InspectorTab::Goals
    );

    let run = window
        .debug_bounds("inspector-tab-0")
        .expect("Run inspector tab");
    window.simulate_click(run.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        window.update(|_, cx| root.read(cx).snapshot.inspector.tab),
        InspectorTab::Run
    );
    assert_eq!(
        window.update(|_, cx| root.read(cx).inspector_tab_shift),
        -1.0,
        "moving back slides the incoming page in from the left"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// The sticky card is the composer's own column: it matches the frame's
/// width, shares its edges, and settles one tight gap above it.
#[gpui::test]
fn the_sticky_card_matches_the_composer_column(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.inspector = tact_desktop_core::fixtures::demo_inspector();
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.sticky_tasks_collapsed = false;
        });
        window.draw(cx).clear(cx);
    });
    let card = window
        .debug_bounds("sticky-task-card")
        .expect("sticky task card");
    let composer = window
        .debug_bounds("composer-frame")
        .expect("composer frame");
    assert_eq!(
        card.size.width, composer.size.width,
        "the card is the composer's own column, not a narrower accessory: card={card:?}, composer={composer:?}"
    );
    assert_eq!(
        card.origin.x, composer.origin.x,
        "the card shares the composer's left gutter"
    );
    assert_eq!(
        composer.origin.y,
        card.bottom(),
        "the card docks flush onto the composer with no gap: card={card:?}, composer={composer:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn run_inspector_renders_the_latest_tool_chip(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.text_scale = 1.5;
            snapshot.runtime.latest_tool =
                Some("read_file 工具调用工具调用🙂🙂🙂 README.md".into());
            snapshot.runtime.latest_tool_detail = Some(LatestToolView {
                tool_id: "call-latest".into(),
                group: None,
                row: None,
                label: "read_file 工具调用工具调用🙂🙂🙂 README.md".into(),
                duration_ms: Some(120),
                status: RowStatus::Running,
            });
            this.snapshot = Arc::new(snapshot);
            this.right_visible = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let inspector = window.debug_bounds("run-inspector").expect("run inspector");
    let chip = window
        .debug_bounds("inspector-latest-tool")
        .expect("latest tool chip");
    assert!(chip.size.width > px(0.), "chip has no width");
    assert!(
        chip.origin.x >= inspector.origin.x
            && chip.origin.x + chip.size.width <= inspector.origin.x + inspector.size.width,
        "chip={chip:?} outside inspector={inspector:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn the_latest_tool_chip_closes_the_narrow_inspector(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(900.), px(700.)));
    let mut expected_tool = None;
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let transcript = tact_desktop_core::fixtures::demo_transcript();
            let (group, tool) = transcript
                .iter()
                .find_map(|row| match &row.body {
                    RowBody::ToolGroup(group) => group.items.iter().find_map(|item| match item {
                        ToolGroupItem::Tool(tool) => Some((row.id, tool.id)),
                        _ => None,
                    }),
                    _ => None,
                })
                .expect("a tool group");
            expected_tool = Some(tool);
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = transcript;
            snapshot.runtime.latest_tool = Some("read_file README.md".into());
            snapshot.runtime.latest_tool_detail = Some(LatestToolView {
                tool_id: "call-latest".into(),
                group: Some(group),
                row: Some(tool),
                label: "read_file README.md".into(),
                duration_ms: Some(120),
                status: RowStatus::Running,
            });
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache.clear_rows();
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| state.reset(count, cx));
            this.right_visible = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let chip = window
        .debug_bounds("inspector-latest-tool")
        .expect("latest tool chip");
    window.simulate_click(chip.center(), gpui::Modifiers::default());
    window.update(|window, cx| {
        root.update(cx, |this, _| {
            assert!(
                !this.right_visible,
                "the chip must close the overlay it cannot scroll behind"
            );
            assert_eq!(
                this.pending_reader,
                Some(ReaderRef::ToolOutput(
                    expected_tool.expect("expected tool row")
                )),
                "the chip must open the exact tool row"
            );
        });
        window.draw(cx).clear(cx);
    });
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn back_to_bottom_floats_above_the_sticky_strip(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(600.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.tail_following = false;
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            snapshot.session.phase = SessionPhase::Ready;
            snapshot.session.id = Some(SessionId("back-to-bottom-session".into()));
            snapshot.project.id = Some(ProjectId("back-to-bottom-project".into()));
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache.clear_rows();
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| state.reset(count, cx));
            // The pill is anchored to the transcript, not the window: with
            // the inspector open it must not float over the inspector.
            this.right_visible = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    let tail_following =
        window.update(|_, cx| root.read(cx).transcript_scroller.read(cx).tail_following);
    assert!(!tail_following, "back-to-bottom state reached the scroller");
    assert!(
        window.debug_bounds("back-to-bottom").is_none(),
        "the pill must hide while the transcript is already at the last line"
    );
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.scroller
                .update(cx, |state, cx| state.scroll_to_item(0, cx));
        });
        window.draw(cx).clear(cx);
    });
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.update(|_, cx| root.read(cx).scroller.read(cx).is_scrolled_up()),
        "the fixture must actually scroll away from the tail"
    );
    let sticky = window.debug_bounds("sticky-strip").expect("sticky strip");
    let back = window
        .debug_bounds("back-to-bottom")
        .expect("back-to-bottom control");
    let inspector = window.debug_bounds("run-inspector").expect("run inspector");
    assert!(
        back.origin.y + back.size.height <= sticky.origin.y,
        "back={back:?}, sticky={sticky:?}"
    );
    assert!(
        back.origin.x + back.size.width <= inspector.origin.x,
        "back={back:?} overlaps inspector={inspector:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn composer_and_transcript_share_one_column_with_the_inspector(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1600.), px(900.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            this.snapshot = Arc::new(snapshot);
            this.right_visible = true;
            this.transcript_cache
                .mark_all_dirty(&this.snapshot.transcript);
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| {
                state.reset(count, cx);
                state.scroll_to_item(0, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    let row = window
        .debug_bounds("transcript-row-user-0")
        .expect("user row");
    let composer = window
        .debug_bounds("composer-frame")
        .expect("composer frame");
    assert!(
        (row.origin.x - composer.origin.x).abs() <= px(1.),
        "row x {} vs composer x {}",
        row.origin.x,
        composer.origin.x
    );
    assert!(
        (row.size.width - composer.size.width).abs() <= px(1.),
        "row width {} vs composer width {}",
        row.size.width,
        composer.size.width
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn empty_tasks_reader_explains_there_are_no_tasks(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, _cx| {
            this.open_typed_reader(ReaderKind::TasksDag, "Tasks");
            this.refresh_typed_reader();
        });
        window.draw(cx).clear(cx);
    });
    let markdown = window.update(|_, cx| match &root.read(cx).overlay {
        Some(Overlay::Reader(reader)) => reader.markdown.to_string(),
        _ => String::new(),
    });
    assert!(
        markdown.contains("No tasks"),
        "empty tasks reader showed {markdown:?}"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn the_process_summary_shows_the_live_status_and_keeps_its_clock(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(1400.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let loop_id = tact_desktop_core::fixtures::demo_transcript()
                .iter()
                .find_map(|row| match &row.body {
                    RowBody::ToolGroup(group) => Some(group.loop_id),
                    _ => None,
                })
                .expect("demo tool group");
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Running;
            snapshot.runtime.current_phase = tact_desktop_core::RunPhase::RunningTools;
            snapshot.runtime.latest_tool_detail = Some(LatestToolView {
                tool_id: "call-live".into(),
                group: None,
                row: None,
                label: "Editing root.rs".into(),
                duration_ms: None,
                status: RowStatus::Running,
            });
            snapshot.transcript = TranscriptView::from_rows(vec![
                summary_row(0, summary_thinking(RowStatus::Running)),
                summary_row(1, summary_tool_group(loop_id, RowStatus::Pending)),
            ]);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
        window.draw(cx).clear(cx);
    });

    assert!(
        window
            .debug_bounds("transcript-process-summary-0")
            .is_some(),
        "the running status lives on the process summary"
    );
    let started_at = window.update(|_, cx| {
        root.read(cx)
            .transcript_scroller
            .read(cx)
            .group_started
            .get(&RowId::new(0))
            .copied()
    });
    assert!(started_at.is_some(), "an active group gets a clock");
    assert!(
        window.debug_bounds("composer-live-activity").is_none(),
        "the standalone composer chip is gone"
    );

    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let loop_id = tact_desktop_core::fixtures::demo_transcript()
                .iter()
                .find_map(|row| match &row.body {
                    RowBody::ToolGroup(group) => Some(group.loop_id),
                    _ => None,
                })
                .expect("demo tool group");
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = TranscriptView::from_rows(vec![
                summary_row(0, summary_thinking(RowStatus::Success)),
                summary_row(1, summary_tool_group(loop_id, RowStatus::Running)),
            ]);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
        window.draw(cx).clear(cx);
    });
    assert_eq!(
        window.update(|_, cx| {
            root.read(cx)
                .transcript_scroller
                .read(cx)
                .group_started
                .get(&RowId::new(0))
                .copied()
        }),
        started_at,
        "the clock spans thinking into tools without restarting"
    );

    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let loop_id = tact_desktop_core::fixtures::demo_transcript()
                .iter()
                .find_map(|row| match &row.body {
                    RowBody::ToolGroup(group) => Some(group.loop_id),
                    _ => None,
                })
                .expect("demo tool group");
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Ready;
            snapshot.transcript = TranscriptView::from_rows(vec![
                summary_row(0, summary_thinking(RowStatus::Success)),
                summary_row(1, summary_tool_group(loop_id, RowStatus::Success)),
            ]);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
        window.draw(cx).clear(cx);
    });

    let (started, elapsed) = window.update(|_, cx| {
        let scroller = root.read(cx).transcript_scroller.read(cx);
        (
            scroller.group_started.contains_key(&RowId::new(0)),
            scroller.group_elapsed.get(&RowId::new(0)).cloned(),
        )
    });
    assert!(!started, "the clock stops when the group settles");
    assert!(
        elapsed.is_some_and(|elapsed| !elapsed.is_empty()),
        "the settled summary keeps the elapsed time"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn sticky_strip_renders_a_task_card(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.inspector = tact_desktop_core::fixtures::demo_inspector();
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let card = window
        .debug_bounds("sticky-task-card")
        .expect("sticky task card");
    assert!(card.size.height > px(40.), "card={card:?}");
    assert!(
        window.debug_bounds("toggle-sticky-tasks").is_some(),
        "the card lost its collapse control"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn an_all_completed_quiet_board_hides_the_task_card(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.inspector.tasks = std::sync::Arc::from([tact_desktop_core::TaskView {
                id: 1,
                subject: "done deal".into(),
                status: tact_desktop_core::TaskStatusSnapshot::Completed,
                ..tact_desktop_core::TaskView::default()
            }]);
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    // The TUI sticky hides once nothing is open; "TASKS 1/1" on its own is
    // not a reason to keep the card up.
    assert!(
        window.debug_bounds("sticky-task-card").is_none(),
        "a fully completed task list must not keep the card up"
    );

    // But any other domain the TUI strip would keep does: a running
    // background task summons the card back for its chip.
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.inspector.background =
                std::sync::Arc::from([tact_desktop_core::BackgroundTaskView {
                    status: tact_desktop_core::BackgroundTaskStatusSnapshot::Running,
                    ..tact_desktop_core::BackgroundTaskView::default()
                }]);
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("sticky-task-card").is_some(),
        "a running background task keeps the card up for its chip"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A long plan stays inside the strip: the window paints at most
/// `sticky::MAX_VISIBLE_ROWS` rows and reports the rest in one marker row,
/// the way the TUI sticky host does.
#[gpui::test]
fn a_long_task_list_scrolls_inside_the_strip(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            let mut inspector = tact_desktop_core::fixtures::demo_inspector();
            inspector.tasks = std::sync::Arc::from(
                (1..=14u64)
                    .map(|id| tact_desktop_core::TaskView {
                        id,
                        subject: format!("step {id}").into(),
                        status: tact_desktop_core::TaskStatusSnapshot::Pending,
                        created_at: Some(id as i64),
                        ..tact_desktop_core::TaskView::default()
                    })
                    .collect::<Vec<_>>(),
            );
            snapshot.inspector = inspector;
            this.snapshot = std::sync::Arc::new(snapshot);
            this.sticky_tasks_collapsed = false;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    // Pending sorts by id ascending, so the window opens on 1 and stops at 10.
    assert!(
        window.debug_bounds("sticky-task-row-1").is_some(),
        "the lowest-id task is in the window"
    );
    assert!(
        window.debug_bounds("sticky-task-row-14").is_none(),
        "the highest-id task is past the window, not painted over the transcript"
    );
    assert!(
        window.debug_bounds("sticky-tasks-more").is_some(),
        "the marker row reports the remainder"
    );

    // Scrolling swaps which rows are painted and flips the marker, rather
    // than growing the strip.
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.sticky_tasks_scroll = 4;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("sticky-task-row-14").is_some(),
        "the highest-id task is reachable"
    );
    assert!(
        window.debug_bounds("sticky-task-row-1").is_none(),
        "the lowest-id task scrolled out of the window"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn sticky_tasks_expand_grouped_with_open_work_first(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.inspector = tact_desktop_core::fixtures::demo_inspector();
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("sticky-task-row-2").is_none(),
        "the collapsed strip shows the current task in its header only"
    );
    let toggle = window
        .debug_bounds("toggle-sticky-tasks")
        .expect("sticky task toggle");
    window.simulate_click(toggle.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("sticky-task-row-2").is_some(),
        "expanding the strip renders the task rows"
    );

    // The demo inspector is one task per status: 1 done, 2 in progress,
    // 3 pending. In progress paints above pending, and the completed task
    // is hidden the same way the TUI sticky hides it.
    // `debug_bounds` takes a `&'static str`, so the probes are spelled out
    // rather than built from a loop.
    let doing = window
        .debug_bounds("sticky-task-row-2")
        .expect("in progress");
    let todo = window.debug_bounds("sticky-task-row-3").expect("pending");
    assert!(
        doing.origin.y < todo.origin.y,
        "in progress paints above pending: {doing:?} {todo:?}"
    );
    assert!(
        window.debug_bounds("sticky-task-row-1").is_none(),
        "completed work stays out of the strip; the n/m counter reports it"
    );
    // Both painted groups are labelled, so the split is readable rather
    // than two unannounced blocks.
    for selector in ["sticky-task-group-InProgress", "sticky-task-group-Pending"] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "{selector} header is painted"
        );
    }
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn sticky_background_opens_a_task_popover(cx: &mut TestAppContext) {
    struct StickyProbe {
        root: Entity<DesktopRoot>,
    }
    impl Render for StickyProbe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.root.update(cx, |_, cx| {
                v_flex()
                    .id("sticky-host")
                    .debug_selector(|| "sticky-host".into())
                    .size(px(240.))
                    .items_center()
                    .justify_center()
                    .child(sticky_shortcut("Background", InspectorTab::Background, cx))
            })
        }
    }
    let data_dir = probe_dir("sticky-background");
    let config = DesktopConfig::load(data_dir.clone()).unwrap();
    install_test_config(&config);
    let (controller, _events) = DesktopController::start(config).unwrap();
    let shutdown = controller.clone();
    let (probe, window) = cx.add_window_view(move |window, cx| {
        gpui_component::init(cx);
        crate::theme::apply(DesktopTheme::Tact, Appearance::Light, Some(window), cx);
        let root = cx.new(|cx| DesktopRoot::new_for_test(controller, window, cx));
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.inspector.background = Arc::from([tact_desktop_core::BackgroundTaskView {
                id: Arc::from("task-1"),
                command: Arc::from("sleep 10"),
                status: tact_desktop_core::BackgroundTaskStatusSnapshot::Running,
                ..tact_desktop_core::BackgroundTaskView::default()
            }]);
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        StickyProbe { root }
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = window.debug_bounds("sticky-host").expect("sticky probe");
    window.simulate_click(bounds.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    // The strip's Background shortcut opens the Background tab rather
    // than a dialog: one surface per data set, and it lives beside the
    // other inspector facets.
    assert!(window.update(|_, cx| {
        let root = probe.read(cx).root.read(cx);
        root.overlay.is_none() && root.snapshot.inspector.tab == InspectorTab::Background
    }));
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}
