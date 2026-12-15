use super::*;

#[gpui::test]
fn a_long_tool_result_scrolls_inside_the_detail_column(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let mut snapshot = window.update(|_, cx| (*root.read(cx).snapshot).clone());
    snapshot.transcript = long_output_transcript();
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.set_snapshot_for_capture(std::sync::Arc::new(snapshot), cx);
            this.capture_set_run_tab(RunTab::Trajectory, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    // Select the tool record carrying the very long output.
    let id = window.update(|_, cx| {
        let view = root.read(cx).trajectory_view();
        view.records()
            .iter()
            .find(|record| {
                record
                    .output
                    .as_deref()
                    .is_some_and(|output| output.starts_with("line 1:"))
            })
            .expect("the record with the long output")
            .id
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.capture_select_trajectory_record(id, cx);
            // The result lives behind the Result tab.
            this.capture_set_trajectory_tab(TrajectoryDetailTab::Result, cx);
        });
        window.draw(cx).clear(cx);
    });

    let detail = window
        .debug_bounds("trajectory-detail")
        .expect("the detail panel");
    let body = window
        .debug_bounds("trajectory-detail-body")
        .expect("the detail body");
    let output = window
        .debug_bounds("trajectory-field-Result")
        .expect("the result field");
    assert_eq!(
        detail.size.height,
        window
            .debug_bounds("trajectory-ledger")
            .expect("the ledger column")
            .size
            .height,
        "both columns share the body's height"
    );
    // The fixture really is far longer than the column.
    assert!(
        output.size.height > body.size.height,
        "the output is taller than the column: {} vs {}",
        f32::from(output.size.height),
        f32::from(body.size.height)
    );
    // ...and that content must not paint past the column. This is the
    // regression that matters: an unbounded body let the text draw over
    // the ledger all the way to the window's bottom edge.
    assert!(
        body.size.height <= detail.size.height,
        "the body stays inside the panel: {} vs {}",
        f32::from(body.size.height),
        f32::from(detail.size.height)
    );

    // And the overflow is reachable rather than clipped: the body reports
    // a real scroll range, and setting an offset moves it.
    let max =
        window.update(|_, cx| f32::from(root.read(cx).trajectory_detail_scroll.max_offset().y));
    assert!(
        max > 0.,
        "the overflowing result has somewhere to scroll: {max}"
    );
    window.update(|_, cx| {
        root.read(cx)
            .trajectory_detail_scroll
            .set_offset(gpui::point(px(0.), px(max)));
    });
    let offset =
        window.update(|_, cx| f32::from(root.read(cx).trajectory_detail_scroll.offset().y));
    assert_eq!(
        offset, max,
        "the body scrolls the whole way to the last line"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn a_plan_yields_to_its_run_group_across_turns() {
    let demo = tact_desktop_core::fixtures::demo_transcript();
    let group = demo
        .iter()
        .find(|row| matches!(&row.body, RowBody::ToolGroup(_)))
        .cloned()
        .expect("tool group");
    let plan = demo
        .iter()
        .find(|row| matches!(&row.body, RowBody::Plan(_)))
        .cloned()
        .expect("plan");
    let user = demo
        .iter()
        .find(|row| matches!(&row.body, RowBody::User(_)))
        .cloned()
        .expect("user turn");
    let mut plan_row = (*plan).clone();
    if let RowBody::Plan(body) = &mut plan_row.body {
        body.steps = Arc::from([tact_desktop_core::PlanStep {
            tool_id: Some(Arc::from("tool-4")),
            label: Arc::from("run the tests"),
            status: RowStatus::Pending,
            detail: Some(Arc::from("shell")),
        }]);
    }
    let same_run = [group.clone(), Arc::new(plan_row.clone())];
    assert!(
        yielded_plans(&same_run).contains(&plan_row.id),
        "a later turn's plan belongs to the run's existing group"
    );
    let next_run = [group, user, Arc::new(plan_row.clone())];
    assert!(
        !yielded_plans(&next_run).contains(&plan_row.id),
        "a group from an earlier run must not hide a new run's plan"
    );
}

/// The layout classifies each run independently: a plan that only repeats
/// its own run's tools yields, while an identical plan in the next run —
/// whose tools do not exist yet — keeps its card.
#[test]
fn only_the_run_that_owns_the_tools_yields_its_plan() {
    let demo = tact_desktop_core::fixtures::demo_transcript();
    let group = demo
        .iter()
        .find(|row| matches!(&row.body, RowBody::ToolGroup(_)))
        .cloned()
        .expect("tool group");
    let user = demo
        .iter()
        .find(|row| matches!(&row.body, RowBody::User(_)))
        .cloned()
        .expect("user turn");
    let plan = demo
        .iter()
        .find(|row| matches!(&row.body, RowBody::Plan(_)))
        .cloned()
        .expect("plan");
    let mut first = (*plan).clone();
    first.body = RowBody::Plan(tact_desktop_core::PlanRow {
        title: Arc::from("Execution plan"),
        steps: Arc::from([tact_desktop_core::PlanStep {
            tool_id: Some(Arc::from("tool-4")),
            label: Arc::from("run the tests"),
            status: RowStatus::Pending,
            detail: Some(Arc::from("shell")),
        }]),
    });
    let mut second = first.clone();
    second.id = tact_desktop_core::RowId::new(second.id.value() + 1);
    let rows = [
        group,
        Arc::new(first.clone()),
        user,
        Arc::new(second.clone()),
    ];
    let yielded = yielded_plans(&rows);
    assert!(
        yielded.contains(&first.id),
        "the plan whose tools this run already has yields its card"
    );
    assert!(
        !yielded.contains(&second.id),
        "the same plan in the next run has no tool group yet and keeps its card"
    );
}

#[test]
fn multi_file_review_rows_carry_their_decisions() {
    let files = [
        crate::ui::diff_review::FileDiff {
            path: "a.rs".into(),
            added: 2,
            removed: 1,
        },
        crate::ui::diff_review::FileDiff {
            path: "b.rs".into(),
            added: 0,
            removed: 3,
        },
    ];
    let rows = diff_rows(
        &files,
        &[DiffProposalState::Accepted, DiffProposalState::Pending],
    );
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].state_value(), DiffProposalState::Accepted);
    assert_eq!(rows[1].state_value(), DiffProposalState::Pending);
}

#[test]
fn evidence_snippets_are_plain_and_bounded() {
    assert_eq!(
        evidence_snippet("## **Project:** tact\n\nmore"),
        "Project: tact"
    );
    let long = "x".repeat(200);
    assert_eq!(evidence_snippet(&long).chars().count(), 161);
}

#[gpui::test]
fn overlays_own_wheel_and_the_transcript_stays_still(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(900.)));
    let rows = (0..40)
        .map(|index| {
            Arc::new(tact_desktop_core::TranscriptRow {
                id: RowId::new(index),
                message_ordinal: None,
                ordinal: index,
                loop_id: None,
                time: None,
                body: RowBody::Notice(tact_desktop_core::transcript::NoticeRow {
                    text: Arc::from(format!("background row {index}")),
                }),
            })
        })
        .collect::<Vec<_>>();
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = TranscriptView::from_rows(rows);
            snapshot.session.phase = SessionPhase::Running;
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache
                .mark_all_dirty(&this.snapshot.transcript);
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| {
                state.reset(count, cx);
                state.scroll_to_item(5, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let background_before = window
        .debug_bounds("transcript-row-notice-5")
        .expect("visible transcript row");
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.open_overlay(Overlay::Reader(ReaderState::new(
                "Long reader",
                (0..160)
                    .map(|line| format!("line {line}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )));
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    let overlay = window
        .debug_bounds("reader-overlay")
        .expect("reader overlay");
    let content_before = window
        .debug_bounds("reader-scroll-content")
        .expect("reader content");
    window.simulate_event(gpui::ScrollWheelEvent {
        position: overlay.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-180.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    let background_after = window
        .debug_bounds("transcript-row-notice-5")
        .expect("visible transcript row after reader scroll");
    let content_after = window
        .debug_bounds("reader-scroll-content")
        .expect("reader content after scroll");
    assert_eq!(
        background_after.origin.y, background_before.origin.y,
        "the transcript behind the overlay must not scroll"
    );
    assert!(
        content_after.origin.y < content_before.origin.y,
        "the reader body must scroll: before={content_before:?}, after={content_after:?}"
    );
    for overlay in [
        Overlay::CommandCenter,
        Overlay::Settings,
        Overlay::Hooks,
        Overlay::Extensions(ExtensionsTab::Plugins),
        Overlay::SessionManager,
    ] {
        window.update(|window, cx| {
            root.update(cx, |this, cx| {
                this.overlay = None;
                this.overlay_stack.clear();
                this.open_overlay(overlay);
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        let transcript_before = window
            .debug_bounds("transcript-row-notice-5")
            .expect("visible transcript row before dialog scroll");
        window.simulate_event(gpui::ScrollWheelEvent {
            position: point(px(640.), px(450.)),
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-180.))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        window.update(|window, cx| window.draw(cx).clear(cx));
        let transcript_after = window
            .debug_bounds("transcript-row-notice-5")
            .expect("visible transcript row after dialog scroll");
        assert_eq!(
            transcript_after.origin.y, transcript_before.origin.y,
            "the transcript must not move behind an open dialog"
        );
    }
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.overlay = None;
            this.overlay_stack.clear();
            this.open_overlay(Overlay::Settings);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    let settings_list = window
        .debug_bounds("settings-list")
        .expect("settings scroll region");
    let setting_before = window
        .debug_bounds("setting-row-model")
        .expect("first settings row");
    window.simulate_event(gpui::ScrollWheelEvent {
        position: settings_list.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-180.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    let setting_after = window
        .debug_bounds("setting-row-model")
        .expect("first settings row after scroll");
    assert!(
        setting_after.origin.y < setting_before.origin.y,
        "non-reader overlay content must scroll: before={setting_before:?}, after={setting_after:?}"
    );
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.overlay = None;
            this.overlay_stack.clear();
            this.refresh_slash_overlay("/", cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let slash = window
        .debug_bounds("slash-overlay")
        .expect("slash suggestion popup");
    let transcript_before = window
        .debug_bounds("transcript-row-notice-5")
        .expect("visible transcript row before slash scroll");
    window.simulate_event(gpui::ScrollWheelEvent {
        position: slash.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-180.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    let transcript_after = window
        .debug_bounds("transcript-row-notice-5")
        .expect("visible transcript row after slash scroll");
    assert_eq!(
        transcript_after.origin.y, transcript_before.origin.y,
        "the transcript must not scroll behind the slash popup"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn transcript_rows_keep_a_tight_activity_rhythm(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let demo = tact_desktop_core::fixtures::demo_transcript();
            let rows = demo
                .iter()
                .filter(|row| matches!(row.ordinal, 0 | 2))
                .cloned()
                .collect();
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::TranscriptView::from_rows(rows);
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache.clear_rows();
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| state.reset(count, cx));
        });
        window.draw(cx).clear(cx);
    });
    let user = window
        .debug_bounds("transcript-row-user-0")
        .expect("user row");
    let thinking = window
        .debug_bounds("transcript-row-thinking-2")
        .expect("thinking row");
    assert_eq!(
        thinking.origin.y - (user.origin.y + user.size.height),
        px(12.),
        "activity rows sit on the shell's tight rhythm, not the scroller default"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn process_runs_fold_to_one_line_and_expand_to_a_tight_stream(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(1600.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let demo = tact_desktop_core::fixtures::demo_transcript();
            let mut rows = demo
                .iter()
                .filter(|row| matches!(row.ordinal, 2 | 3))
                .cloned()
                .collect::<Vec<_>>();
            if let Some(row) = rows.iter_mut().find(|row| row.ordinal == 3) {
                let mut clean = (**row).clone();
                if let RowBody::ToolGroup(group) = &mut clean.body {
                    group.items = Arc::from(
                        group
                            .items
                            .iter()
                            .filter(|item| !matches!(item, ToolGroupItem::Gate(_)))
                            .cloned()
                            .collect::<Vec<_>>(),
                    );
                    group.collapsed = true;
                }
                *row = Arc::new(clean);
            }
            let tool_id = rows
                .iter()
                .find_map(|row| match &row.body {
                    RowBody::ToolGroup(group) => group.items.iter().find_map(|item| {
                        let ToolGroupItem::Tool(tool) = item else {
                            return None;
                        };
                        Some(tool.tool_id.clone())
                    }),
                    _ => None,
                })
                .expect("tool id for the transparent plan");
            rows.insert(
                1,
                Arc::new(TranscriptRow {
                    id: RowId::new(20),
                    message_ordinal: None,
                    ordinal: 20,
                    loop_id: None,
                    time: None,
                    body: RowBody::Plan(tact_desktop_core::PlanRow {
                        title: Arc::from("execution"),
                        steps: Arc::from([tact_desktop_core::PlanStep {
                            tool_id: Some(tool_id),
                            label: Arc::from("read the chart"),
                            status: RowStatus::Success,
                            detail: None,
                        }]),
                    }),
                }),
            );
            let mut next_thinking = (**rows
                .first()
                .expect("thinking row before the transparent plan"))
            .clone();
            next_thinking.id = RowId::new(21);
            next_thinking.ordinal = 21;
            rows.push(Arc::new(next_thinking));
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::TranscriptView::from_rows(rows);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.scroller
                .update(cx, |state, cx| state.scroll_to_item(0, cx));
        });
        window.draw(cx).clear(cx);
    });
    let summary = window
        .debug_bounds("transcript-process-summary-2")
        .expect("process summary");
    assert!(
        window.debug_bounds("transcript-row-thinking-2").is_none()
            && window.debug_bounds("transcript-row-tool-group-3").is_none(),
        "a collapsed process run must show one summary row, not each child"
    );
    window.simulate_click(summary.center(), gpui::Modifiers::default());
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    let thinking = window
        .debug_bounds("transcript-row-thinking-2")
        .expect("thinking row");
    let tools = window
        .debug_bounds("transcript-row-tool-group-3")
        .expect("tool group");
    assert!(
        tools.origin.y - thinking.bottom() <= px(8.),
        "thinking and tool cards in one process stream must not pay the full row gap: \
         thinking={thinking:?}, tools={tools:?}"
    );
    let next_thinking = window
        .debug_bounds("transcript-row-thinking-21")
        .expect("next thinking row");
    assert!(
        next_thinking.origin.y - tools.bottom() <= px(8.),
        "the tool-to-thinking handoff must keep the same stream rhythm: \
         tools={tools:?}, next_thinking={next_thinking:?}"
    );
    let expanded_summary = window
        .debug_bounds("transcript-process-summary-2")
        .expect("expanded process summary");
    window.simulate_click(expanded_summary.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("transcript-row-thinking-2").is_none()
            && window.debug_bounds("transcript-row-tool-group-3").is_none(),
        "collapsing the summary must hide the process children again"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn a_long_tool_group_title_keeps_the_header_one_row(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let demo = tact_desktop_core::fixtures::demo_transcript();
            let mut row = (**demo
                .iter()
                .find(|row| row.ordinal == 3)
                .expect("tool group row"))
            .clone();
            if let tact_desktop_core::RowBody::ToolGroup(group) = &mut row.body {
                let mut items = group.items.to_vec();
                if let Some(tact_desktop_core::ToolGroupItem::Tool(tool)) = items.first_mut() {
                    tool.arg_summary = Arc::from(
                        "export https_proxy=http://127.0.0.1:7890\necho \"--- b\"\nbash python3 -c \"\nimport datetime\nprint(1)\n\" ".repeat(3),
                    );
                }
                group.items = Arc::from(items);
            }
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript =
                tact_desktop_core::TranscriptView::from_rows(vec![Arc::new(row)]);
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache.clear_rows();
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| state.reset(count, cx));
        });
        window.draw(cx).clear(cx);
    });
    let header = window
        .debug_bounds("tool-group-toggle-tool-group-3")
        .expect("tool group header");
    assert_eq!(
        header.size.height,
        px(37.),
        "a long command must ellipsize, not wrap the compact header"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

fn tool_group_tool(id: u64, name: &str, arg: &str) -> ToolGroupItem {
    ToolGroupItem::Tool(ToolRow {
        id: RowId::new(id),
        tool_id: Arc::from(format!("tool-{id}")),
        name: Arc::from(name),
        arg_summary: Arc::from(arg),
        arg_full: None,
        status: RowStatus::Success,
        body: tact_desktop_core::ToolBody::None,
        output: tact_desktop_core::ToolOutputView::default(),
        meta: tact_desktop_core::ToolMetaView::default(),
        subagent: None,
        expanded: false,
        keep_live: false,
        destructive: false,
        duration_ms: None,
    })
}

fn demo_loop_id() -> tact_desktop_core::LoopId {
    tact_desktop_core::fixtures::demo_transcript()
        .iter()
        .find_map(|row| match &row.body {
            RowBody::ToolGroup(group) => Some(group.loop_id),
            _ => None,
        })
        .expect("demo tool group")
}

#[test]
fn an_mcp_server_counts_as_one_entry_in_a_tool_group_title() {
    let loop_id = demo_loop_id();

    let mixed = tact_desktop_core::ToolGroupRow {
        loop_id,
        items: Arc::from([
            tool_group_tool(
                1,
                "mcp__auto-memory-rs__search_notes",
                r#"{"query":"folded summary"}"#,
            ),
            tool_group_tool(2, "read_file", "src/main.rs"),
            tool_group_tool(
                3,
                "mcp__auto-memory-rs__read_note",
                r#"{"identifier":"release-notes"}"#,
            ),
            tool_group_tool(4, "mcp__figma__get_file", r#"{"node_id":"1:2"}"#),
        ]),
        summary: Arc::from("4 items"),
        collapsed: true,
        collapse_override: None,
    };
    let title = tool_group_title(&mixed, tact_catalog::CatalogLocale::En);
    assert_eq!(
        title, "4 tools · Loop 2 · MCP auto-memory-rs ×2 · read_file src/main.rs +1",
        "same-server MCP calls share one entry; hidden calls are still counted"
    );
    for hidden in ["mcp__", "search_notes", "read_note", "get_file"] {
        assert!(!title.contains(hidden), "{hidden} must not leak: {title}");
    }

    let all_mcp = tact_desktop_core::ToolGroupRow {
        loop_id,
        items: Arc::from([
            tool_group_tool(5, "mcp__auto-memory-rs__search_notes", "{}"),
            tool_group_tool(6, "mcp__auto-memory-rs__read_note", "{}"),
            tool_group_tool(7, "mcp__auto-memory-rs__write_note", "{}"),
        ]),
        summary: Arc::from("3 items"),
        collapsed: true,
        collapse_override: None,
    };
    assert_eq!(
        tool_group_title(&all_mcp, tact_catalog::CatalogLocale::En),
        "3 tools · Loop 2 · MCP auto-memory-rs ×3",
        "one server fits without a hidden-count suffix"
    );
}

#[test]
fn task_and_background_families_count_once_in_a_tool_group_title() {
    let group = tact_desktop_core::ToolGroupRow {
        loop_id: demo_loop_id(),
        items: Arc::from([
            tool_group_tool(8, "task_create", r#"{"subject":"ship it"}"#),
            tool_group_tool(9, "background_run", "cargo test"),
            tool_group_tool(10, "task_update", r#"{"task_id":1}"#),
            tool_group_tool(11, "check_background", "bg-1"),
            tool_group_tool(12, "wait_background", "bg-1"),
        ]),
        summary: Arc::from("5 items"),
        collapsed: true,
        collapse_override: None,
    };
    let title = tool_group_title(&group, tact_catalog::CatalogLocale::En);
    assert_eq!(
        title, "5 tools · Loop 2 · # Task ×2 · ⚙️ Background ×3",
        "task and background calls each share one counted family entry"
    );
    for hidden in [
        "task_create",
        "task_update",
        "background_run",
        "check_background",
        "wait_background",
        "cargo test",
        "bg-1",
    ] {
        assert!(!title.contains(hidden), "{hidden} must not leak: {title}");
    }
}

#[gpui::test]
fn a_user_message_footer_shows_the_time_and_copies_the_text(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let text = "summarize the migration";
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::TranscriptView::from_rows(vec![Arc::new(
                tact_desktop_core::TranscriptRow {
                    id: RowId::new(0),
                    message_ordinal: None,
                    ordinal: 0,
                    loop_id: None,
                    time: Some(Arc::from("10:42")),
                    body: tact_desktop_core::RowBody::User(
                        tact_desktop_core::transcript::UserRow {
                            text: Arc::from(text),
                            attachments: Arc::from([]),
                        },
                    ),
                },
            )]);
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache.clear_rows();
            this.scroller.update(cx, |state, cx| state.reset(1, cx));
        });
        window.draw(cx).clear(cx);
    });
    let time = window
        .debug_bounds("user-time-0")
        .expect("the message time");
    let bubble = window.debug_bounds("user-message-0").expect("user bubble");
    assert!(
        time.origin.y > bubble.origin.y,
        "the time sits below the message, not in its header"
    );
    let copy = window
        .debug_bounds("copy-user-0")
        .expect("the copy control");
    window.simulate_click(copy.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    let copied = window
        .update(|_, cx| cx.read_from_clipboard())
        .and_then(|item| match item.entries.into_iter().next() {
            Some(gpui::ClipboardEntry::String(entry)) => Some(entry.text),
            _ => None,
        });
    assert_eq!(
        copied.as_deref(),
        Some(text),
        "the copy control writes the message text"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn a_coalesced_commit_remeasures_the_rows_it_did_not_touch(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let demo = tact_desktop_core::fixtures::demo_transcript();
            let rows = demo
                .iter()
                .filter(|row| matches!(row.ordinal, 7 | 3))
                .cloned()
                .collect::<Vec<_>>();
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::TranscriptView::from_rows(rows);
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache.clear_rows();
            this.scroller.update(cx, |state, cx| state.reset(2, cx));
        });
        window.draw(cx).clear(cx);
    });
    let short = window
        .debug_bounds("transcript-row-assistant-7")
        .expect("assistant row");

    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let demo = tact_desktop_core::fixtures::demo_transcript();
            let mut assistant = (**demo
                .iter()
                .find(|row| row.ordinal == 7)
                .expect("assistant fixture"))
            .clone();
            if let tact_desktop_core::RowBody::Assistant(row) = &mut assistant.body {
                row.markdown = Arc::from("A paragraph the commit missed.\n\n".repeat(80));
            }
            let tool_group = (**demo
                .iter()
                .find(|row| row.ordinal == 3)
                .expect("tool group fixture"))
            .clone();
            let notice = (**demo
                .iter()
                .find(|row| row.ordinal == 9)
                .expect("notice fixture"))
            .clone();
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::TranscriptView::from_rows(vec![
                Arc::new(assistant),
                Arc::new(tool_group),
                Arc::new(notice),
            ]);
            // The shell only sees the newest commit; the rows it skipped
            // may have changed height too.
            let revision = this.last_commit_revision.saturating_add(3);
            snapshot.revision = revision;
            this.handle_event(
                DesktopEvent::Committed(StateCommit {
                    revision,
                    snapshot: Arc::new(snapshot),
                    dirty_rows: Arc::from([RowId::new(7)]),
                    sections: SectionMask::TRANSCRIPT,
                }),
                cx,
            );
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let grown = window
        .debug_bounds("transcript-row-assistant-7")
        .expect("assistant row");
    assert!(
        grown.size.height > short.size.height + px(200.),
        "a coalesced commit kept a stale row height: {} -> {}",
        short.size.height,
        grown.size.height
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// The retry offered on a failed row continues the turn; it does not
/// restart the session. The banner's own Retry keeps the restart, because a
/// host that failed to start has no turn to continue.
#[gpui::test]
fn a_failed_row_retry_continues_the_turn(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    // Tall enough that the virtualized transcript paints the retryable row
    // rather than only measuring it.
    window.simulate_resize(size(px(1280.), px(2600.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            snapshot.session.phase = SessionPhase::Running;
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache
                .mark_all_dirty(&this.snapshot.transcript);
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| state.reset(count, cx));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let retry = window
        .debug_bounds("retry-error-11")
        .expect("the retryable error row offers a retry");
    assert_eq!(
        window.update(|_, cx| root.read(cx).text(TextKey::TryAgain)),
        "Try again",
        "the row's action reads as a continuation, not a restart"
    );
    let submitted_before = window.update(|_, cx| {
        root.read(cx)
            .dispatched_intents
            .load(std::sync::atomic::Ordering::Relaxed)
    });
    window.simulate_click(retry.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.update(|_, cx| root
            .read(cx)
            .dispatched_intents
            .load(std::sync::atomic::Ordering::Relaxed))
            > submitted_before,
        "clicking the row's retry must reach the controller"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn truncated_tool_outputs_say_that_only_the_tail_is_retained() {
    let tool = ToolRow {
        id: RowId::new(1),
        tool_id: "bash-1".into(),
        name: "bash".into(),
        arg_summary: "long output".into(),
        arg_full: None,
        status: RowStatus::Success,
        body: ToolBody::None,
        output: ToolOutputView {
            preview: "tail".into(),
            detail: Some("tail".into()),
            truncated: true,
        },
        meta: ToolMetaView::default(),
        subagent: None,
        expanded: true,
        keep_live: false,
        destructive: false,
        duration_ms: None,
    };

    assert_eq!(
        tool_body_markdown(&tool, tact_catalog::CatalogLocale::En),
        "_Only the last 50,000 characters are retained._\n\ntail"
    );
}

#[test]
fn cancelled_and_unknown_tools_keep_distinct_progress_states() {
    assert_eq!(
        progress_state(RowStatus::Cancelled, tact_catalog::CatalogLocale::En),
        ProgressState::Cancelled
    );
    assert_eq!(
        progress_state(RowStatus::Unknown, tact_catalog::CatalogLocale::Zh),
        ProgressState::Unknown
    );
}

#[test]
fn only_avatar_rows_start_at_the_transcript_edge() {
    let transcript = tact_desktop_core::fixtures::demo_transcript();
    let find = |predicate: fn(&RowBody) -> bool| {
        transcript
            .iter()
            .find(|row| predicate(&row.body))
            .expect("fixture row")
    };
    let user = find(|body| matches!(body, RowBody::User(_)));
    let assistant = find(|body| matches!(body, RowBody::Assistant(_)));
    let plan = find(|body| matches!(body, RowBody::Plan(_)));
    assert!(!row_starts_at_message_column(&user.body));
    assert!(!row_starts_at_message_column(&assistant.body));
    assert!(
        row_starts_at_message_column(&plan.body),
        "a plan card aligns with the message column, not the transcript edge"
    );
}

#[test]
fn plan_step_label_agrees_with_the_count() {
    assert_eq!(
        plan_step_label(1, tact_catalog::CatalogLocale::En),
        "PLAN / 1 STEP"
    );
    assert_eq!(
        plan_step_label(4, tact_catalog::CatalogLocale::En),
        "PLAN / 4 STEPS"
    );
    assert_eq!(
        plan_step_label(1, tact_catalog::CatalogLocale::Zh),
        "计划 / 1 步"
    );
    assert_eq!(
        plan_status_label(true, tact_catalog::CatalogLocale::Zh),
        "执行中"
    );
    assert_eq!(
        plan_status_label(false, tact_catalog::CatalogLocale::En),
        "COMPLETE"
    );
}

#[test]
fn new_activity_only_tracks_unseen_running_content() {
    assert!(!next_new_activity(false, true, true, false, true, false));
    assert!(next_new_activity(false, true, true, true, true, false));
    assert!(next_new_activity(false, false, false, true, true, false));
    assert!(!next_new_activity(false, false, true, true, true, false));
    assert!(!next_new_activity(true, true, true, true, false, false));
    assert!(!next_new_activity(true, true, true, true, true, true));
    assert!(next_new_activity(true, true, true, false, true, false));
}

#[test]
fn tool_only_plans_yield_to_the_tool_rows() {
    let base = tact_desktop_core::fixtures::demo_transcript();
    // Rewrite the demo plan with `steps` and report whether its card yields
    // to the run's tool group, all else unchanged.
    let plan_yields = |steps: [tact_desktop_core::PlanStep; 2]| {
        let rows = base
            .iter()
            .map(|row| {
                let mut row = (**row).clone();
                if matches!(row.body, RowBody::Plan(_)) {
                    row.body = RowBody::Plan(tact_desktop_core::PlanRow {
                        title: Arc::from("Execution plan"),
                        steps: Arc::from(steps.clone()),
                    });
                }
                Arc::new(row)
            })
            .collect::<Vec<_>>();
        let plan_id = rows
            .iter()
            .find(|row| matches!(row.body, RowBody::Plan(_)))
            .expect("plan row")
            .id;
        let yielded = yielded_plans(&rows);
        yielded.contains(&plan_id)
    };
    let step =
        |tool_id: Option<&str>, label: &str, status: RowStatus| tact_desktop_core::PlanStep {
            tool_id: tool_id.map(Arc::from),
            label: Arc::from(label),
            status,
            detail: Some(Arc::from("shell")),
        };

    assert!(
        plan_yields([
            step(Some("tool-4"), "Run the store tests", RowStatus::Success),
            step(Some("tool-5"), "Edit the store", RowStatus::Running),
        ]),
        "a multi-step plan that only repeats tool rows must not draw a second card"
    );
    assert!(
        !plan_yields([
            step(None, "Inspect the store", RowStatus::Success),
            step(Some("tool-4"), "Run the tests", RowStatus::Running),
        ]),
        "a conceptual step keeps the plan card"
    );
}

#[test]
fn commentary_assistant_text_joins_the_process_group() {
    use tact_desktop_core::transcript::AssistantRow;
    let assistant = |phase| {
        RowBody::Assistant(AssistantRow {
            markdown: Arc::from("note"),
            status: RowStatus::Success,
            suggestions: Arc::from([]),
            phase,
        })
    };
    assert!(is_process_row(&assistant(Some(MessagePhase::Commentary))));
    assert!(!is_process_row(&assistant(Some(MessagePhase::FinalAnswer))));
    assert!(!is_process_row(&assistant(None)));
}

#[gpui::test]
fn hidden_tool_plans_do_not_split_the_activity_group(cx: &mut TestAppContext) {
    use tact_desktop_core::{
        PlanRow, PlanStep, ToolBody, ToolGroupItem, ToolGroupRow, ToolMetaView, ToolOutputView,
        ToolRow,
        transcript::{AssistantRow, ThinkingRow},
    };

    fn row(
        id: u64,
        loop_id: Option<tact_desktop_core::LoopId>,
        body: RowBody,
    ) -> Arc<TranscriptRow> {
        Arc::new(TranscriptRow {
            id: RowId::new(id),
            message_ordinal: None,
            ordinal: id,
            loop_id,
            time: None,
            body,
        })
    }

    fn thinking() -> RowBody {
        RowBody::Thinking(ThinkingRow {
            markdown: Arc::from("thinking"),
            status: RowStatus::Success,
            duration_ms: None,
        })
    }

    fn tool_plan(tool_id: &str) -> RowBody {
        RowBody::Plan(PlanRow {
            title: Arc::from("plan"),
            steps: Arc::from([PlanStep {
                tool_id: Some(Arc::from(tool_id)),
                label: Arc::from("run"),
                status: RowStatus::Success,
                detail: None,
            }]),
        })
    }

    fn tool_group(loop_id: tact_desktop_core::LoopId, id: u64, tool_id: &str) -> RowBody {
        RowBody::ToolGroup(ToolGroupRow {
            loop_id,
            items: Arc::from([ToolGroupItem::Tool(ToolRow {
                id: RowId::new(id + 100),
                tool_id: Arc::from(tool_id),
                name: Arc::from("bash"),
                arg_summary: Arc::from("echo hi"),
                arg_full: None,
                status: RowStatus::Success,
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

    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(1200.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let demo = tact_desktop_core::fixtures::demo_transcript();
            let loop_id = demo
                .iter()
                .find_map(|row| match &row.body {
                    RowBody::ToolGroup(group) => Some(group.loop_id),
                    _ => None,
                })
                .expect("demo tool group");
            let rows = vec![
                row(0, Some(loop_id), thinking()),
                row(1, Some(loop_id), tool_plan("tool-1")),
                row(2, Some(loop_id), tool_group(loop_id, 2, "tool-1")),
                row(3, Some(loop_id), thinking()),
                row(4, Some(loop_id), tool_plan("tool-2")),
                row(5, Some(loop_id), tool_group(loop_id, 5, "tool-2")),
                row(
                    6,
                    Some(loop_id),
                    RowBody::Assistant(AssistantRow {
                        markdown: Arc::from("answer"),
                        status: RowStatus::Success,
                        suggestions: Arc::from(Vec::<Arc<str>>::new()),
                        phase: None,
                    }),
                ),
            ];
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = TranscriptView::from_rows(rows);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
        window.draw(cx).clear(cx);
    });

    let layout = window.update(|_, cx| {
        root.read(cx)
            .transcript_scroller
            .read(cx)
            .process_layout
            .clone()
    });
    assert_eq!(
        layout.groups.len(),
        1,
        "hidden tool plans must not split the activity group"
    );
    let groups = &layout.groups;
    assert_eq!(groups[0].thoughts, 2);
    assert_eq!(groups[0].commands, 2);

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn commentary_text_joins_the_activity_group_but_the_answer_stays_out(cx: &mut TestAppContext) {
    use tact_desktop_core::{
        ToolBody, ToolGroupItem, ToolGroupRow, ToolMetaView, ToolOutputView, ToolRow,
        transcript::{AssistantRow, ThinkingRow},
    };

    fn row(id: u64, body: RowBody) -> Arc<TranscriptRow> {
        Arc::new(TranscriptRow {
            id: RowId::new(id),
            message_ordinal: None,
            ordinal: id,
            loop_id: None,
            time: None,
            body,
        })
    }

    fn assistant(text: &str, phase: MessagePhase) -> RowBody {
        RowBody::Assistant(AssistantRow {
            markdown: Arc::from(text),
            status: RowStatus::Success,
            suggestions: Arc::from([]),
            phase: Some(phase),
        })
    }

    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let loop_id = tact_desktop_core::fixtures::demo_transcript()
                .iter()
                .find_map(|row| match &row.body {
                    RowBody::ToolGroup(group) => Some(group.loop_id),
                    _ => None,
                })
                .expect("demo tool group");
            let rows = vec![
                row(
                    0,
                    RowBody::Thinking(ThinkingRow {
                        markdown: Arc::from("plan"),
                        status: RowStatus::Success,
                        duration_ms: None,
                    }),
                ),
                row(1, assistant("checking the store", MessagePhase::Commentary)),
                row(
                    2,
                    RowBody::ToolGroup(ToolGroupRow {
                        loop_id,
                        items: Arc::from([ToolGroupItem::Tool(ToolRow {
                            id: RowId::new(12),
                            tool_id: Arc::from("tool-1"),
                            name: Arc::from("bash"),
                            arg_summary: Arc::from("echo hi"),
                            arg_full: None,
                            status: RowStatus::Success,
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
                    }),
                ),
                row(3, assistant("done", MessagePhase::FinalAnswer)),
            ];
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = TranscriptView::from_rows(rows);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
        window.draw(cx).clear(cx);
    });

    let layout = window.update(|_, cx| {
        root.read(cx)
            .transcript_scroller
            .read(cx)
            .process_layout
            .clone()
    });
    let (groups, roles) = (&layout.groups, &layout.roles);
    assert_eq!(groups.len(), 1, "commentary must stay in one process group");
    assert_eq!(groups[0].thoughts, 1);
    assert_eq!(groups[0].commands, 1);
    assert_eq!(
        roles[1],
        ProcessRowRole::Hidden(0),
        "the narration row is part of the group"
    );
    assert_eq!(
        roles[3],
        ProcessRowRole::Normal,
        "the final answer stays outside the group"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn the_process_summary_label_switches_from_live_to_counts() {
    let group = ProcessGroup {
        first_index: 0,
        end_index: 2,
        first_row: RowId::new(0),
        first_ordinal: 0,
        commands: 4,
        files_read: 0,
        files_changed: 0,
        skills: 0,
        other_tools: 0,
        thoughts: 3,
        active: true,
    };
    assert_eq!(
        process_summary_label(
            &group,
            Some("Running · edit_file bridge.rs"),
            Some("2s"),
            tact_catalog::CatalogLocale::En,
        ),
        "2s · Running · edit_file bridge.rs"
    );
    let mut settled = group.clone();
    settled.active = false;
    assert_eq!(
        process_summary_label(&settled, None, Some("2s"), tact_catalog::CatalogLocale::En),
        "2s · 3 thoughts, ran 4 commands"
    );
}

#[gpui::test]
fn the_process_summary_clock_survives_a_tool_batch_boundary(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(1400.)));
    let loop_id = tact_desktop_core::fixtures::demo_transcript()
        .iter()
        .find_map(|row| match &row.body {
            RowBody::ToolGroup(group) => Some(group.loop_id),
            _ => None,
        })
        .expect("demo tool group");

    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Running;
            snapshot.runtime.current_phase = tact_desktop_core::RunPhase::RunningTools;
            snapshot.transcript = TranscriptView::from_rows(vec![
                summary_row(0, summary_thinking(RowStatus::Running)),
                summary_row(1, summary_tool_group(loop_id, RowStatus::Pending)),
            ]);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
        window.draw(cx).clear(cx);
    });
    let started_at = window
        .update(|_, cx| {
            root.read(cx)
                .transcript_scroller
                .read(cx)
                .group_started
                .get(&RowId::new(0))
                .copied()
        })
        .expect("an active group gets a clock");

    // The model is between requests: no row runs until the next thinking
    // chunk arrives, so the group goes idle for a moment.
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Running;
            snapshot.transcript = TranscriptView::from_rows(vec![
                summary_row(0, summary_thinking(RowStatus::Success)),
                summary_row(1, summary_tool_group(loop_id, RowStatus::Success)),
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
        Some(started_at),
        "an idle gap must not restart the group's clock"
    );

    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Running;
            snapshot.runtime.current_phase = tact_desktop_core::RunPhase::Thinking;
            snapshot.transcript = TranscriptView::from_rows(vec![
                summary_row(0, summary_thinking(RowStatus::Success)),
                summary_row(1, summary_tool_group(loop_id, RowStatus::Success)),
                summary_row(2, summary_thinking(RowStatus::Running)),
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
        Some(started_at),
        "the clock keeps its original start when the group wakes up again"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn every_transcript_row_kind_renders(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(2600.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            snapshot.inspector = tact_desktop_core::fixtures::demo_inspector();
            snapshot.session.phase = SessionPhase::Running;
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache
                .mark_all_dirty(&this.snapshot.transcript);
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| state.reset(count, cx));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.update(|_, cx| root.read(cx).transcript_cache.rows_ref().len()) >= 9,
        "the virtualized transcript must build the visible row kinds"
    );
    for selector in [
        "transcript-row-user-0",
        "transcript-row-thinking-2",
        "transcript-row-plan-13",
        "transcript-row-tool-group-3",
        "transcript-row-assistant-7",
        "transcript-row-diff-8",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "row {selector} did not render"
        );
    }
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.scroller
                .update(cx, |state, cx| state.scroll_to_item(12, cx));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    for selector in [
        "transcript-row-notice-9",
        "transcript-row-hook-status-10",
        "transcript-row-error-11",
        "transcript-row-gate-12",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "row {selector} did not render after scrolling to the tail"
        );
    }
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn tool_only_plan_rows_do_not_render_above_their_tool_group(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(2600.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let demo = tact_desktop_core::fixtures::demo_transcript();
            let rows = demo
                .iter()
                .map(|row| {
                    let mut next = (**row).clone();
                    if let RowBody::Plan(plan) = &row.body {
                        next.body = RowBody::Plan(tact_desktop_core::PlanRow {
                            title: plan.title.clone(),
                            steps: Arc::from([
                                tact_desktop_core::PlanStep {
                                    tool_id: Some(Arc::from("tool-4")),
                                    label: Arc::from("Run the store tests"),
                                    status: RowStatus::Success,
                                    detail: Some(Arc::from("shell")),
                                },
                                tact_desktop_core::PlanStep {
                                    tool_id: Some(Arc::from("tool-5")),
                                    label: Arc::from("Edit the store"),
                                    status: RowStatus::Running,
                                    detail: Some(Arc::from("edit")),
                                },
                            ]),
                        });
                    }
                    Arc::new(next)
                })
                .collect::<Vec<_>>();
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = TranscriptView::from_rows(rows);
            snapshot.session.phase = SessionPhase::Running;
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache
                .mark_all_dirty(&this.snapshot.transcript);
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| state.reset(count, cx));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("transcript-row-plan-13").is_none(),
        "a tool-only plan must not render above the same tool rows"
    );
    assert!(
        window.debug_bounds("transcript-row-tool-group-3").is_some(),
        "the execution group remains the canonical tool surface"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn model_menu_scrolls_past_its_first_screenful(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            snapshot.composer.models = (0..28)
                .map(|index| Arc::from(format!("model-{index:02}")))
                .collect::<Vec<_>>()
                .into();
            snapshot.composer.model = Arc::from("model-00");
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.scroller
                .update(cx, |state, cx| state.scroll_to_item(2, cx));
        });
    });
    draw(window);
    let trigger = window
        .debug_bounds("prompt-bar-model-trigger")
        .expect("model trigger renders");
    window.simulate_click(trigger.center(), gpui::Modifiers::default());
    draw(window);
    let menu = window
        .debug_bounds("prompt-bar-model-picker")
        .expect("model menu opens");
    assert!(
        menu.size.height <= px(270.) && menu.bottom() <= trigger.top(),
        "the menu stays capped and flips above the composer: menu={menu:?}, trigger={trigger:?}"
    );
    let transcript_before = window
        .debug_bounds("transcript-row-thinking-2")
        .expect("transcript row behind the menu");
    let model_list = window
        .debug_bounds("prompt-bar-model-list")
        .expect("model rows render");
    let wheel_at = point(model_list.origin.x + px(20.), model_list.origin.y + px(20.));
    let transcript_view = window
        .debug_bounds("desktop-transcript")
        .expect("transcript viewport renders");
    assert!(
        transcript_view.contains(&wheel_at),
        "the wheel must land over the transcript for the isolation check to mean \
         anything: viewport={transcript_view:?}, wheel={wheel_at:?}"
    );
    assert!(
        window.debug_bounds("prompt-bar-model-search").is_some(),
        "a model list longer than eight rows needs its own search"
    );
    window.simulate_event(gpui::ScrollWheelEvent {
        position: wheel_at,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-2000.))),
        ..Default::default()
    });
    draw(window);
    assert!(
        window
            .debug_bounds("prompt-bar-model-option-model-00")
            .is_none(),
        "row scrolling must window out rows above the viewport"
    );
    assert!(
        window
            .debug_bounds("prompt-bar-model-option-model-27")
            .is_some(),
        "the last model remains visible after row scrolling"
    );
    let search = window
        .debug_bounds("prompt-bar-model-search")
        .expect("model search field");
    window.simulate_click(search.center(), gpui::Modifiers::default());
    window.simulate_input("27");
    draw(window);
    assert!(
        window
            .debug_bounds("prompt-bar-model-option-model-27")
            .is_some()
            && window
                .debug_bounds("prompt-bar-model-option-model-00")
                .is_none(),
        "typing in the model search must filter the row window"
    );
    let last_after = window
        .debug_bounds("prompt-bar-model-option-model-27")
        .expect("the filtered model row");
    let transcript_after = window
        .debug_bounds("transcript-row-thinking-2")
        .expect("transcript row after scrolling");
    assert_eq!(
        transcript_after.origin.y, transcript_before.origin.y,
        "the wheel over the menu must not scroll the transcript behind it"
    );
    window.simulate_click(last_after.center(), gpui::Modifiers::default());
    draw(window);
    assert!(
        window.debug_bounds("prompt-bar-model-picker").is_none(),
        "an option reached by scrolling must still be clickable"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}
