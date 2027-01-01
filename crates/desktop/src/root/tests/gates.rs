use super::*;

#[gpui::test]
fn pending_gate_rows_are_never_hidden_by_a_process_summary(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(1200.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let demo = tact_desktop_core::fixtures::demo_transcript();
            let rows = demo
                .iter()
                .filter(|row| matches!(row.ordinal, 2 | 3))
                .map(|row| {
                    let mut row = (**row).clone();
                    if let RowBody::ToolGroup(group) = &mut row.body {
                        let mut items = group.items.to_vec();
                        for item in &mut items {
                            if let ToolGroupItem::Tool(tool) = item {
                                tool.status = RowStatus::Success;
                            }
                        }
                        group.items = Arc::from(items);
                    }
                    Arc::new(row)
                })
                .collect::<Vec<_>>();
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::TranscriptView::from_rows(rows);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.scroller
                .update(cx, |state, cx| state.scroll_to_item(0, cx));
        });
        window.draw(cx).clear(cx);
    });
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window
            .debug_bounds("transcript-process-summary-2")
            .is_some(),
        "the thinking and tool rows share one timed summary"
    );
    let layout = window.update(|_, cx| {
        root.read(cx)
            .transcript_scroller
            .read(cx)
            .process_layout
            .clone()
    });
    let (groups, roles) = (&layout.groups, &layout.roles);
    assert_eq!(groups.len(), 1);
    assert!(
        groups[0].active,
        "the pending gate keeps the block's clock running"
    );
    assert_eq!(groups[0].commands, 1);
    assert_eq!(groups[0].files_changed, 1);
    assert_eq!(
        roles[1],
        ProcessRowRole::Normal,
        "the actionable gate row stays outside the fold"
    );
    assert!(
        window.debug_bounds("transcript-row-tool-group-3").is_some(),
        "a pending approval must never be folded behind that summary"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn permission_picker_has_a_keyboard_focus_target(cx: &mut TestAppContext) {
    struct PermissionHarness {
        root: Entity<DesktopRoot>,
    }

    impl Render for PermissionHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.root
                .update(cx, |root, cx| root.render_permission_picker(cx))
        }
    }

    let data_dir = probe_dir("permission-focus");
    let config = DesktopConfig::load(data_dir.clone()).unwrap();
    install_test_config(&config);
    let (controller, _events) = DesktopController::start(config).unwrap();
    let shutdown = controller.clone();
    let (_, window) = cx.add_window_view(move |window, cx| {
        gpui_component::init(cx);
        crate::theme::apply(DesktopTheme::Tact, Appearance::Light, Some(window), cx);
        let root = cx.new(|cx| DesktopRoot::new_for_test(controller, window, cx));
        PermissionHarness { root }
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    window.update(|window, cx| window.focus_next(cx));
    assert!(window.update(|window, cx| window.focused(cx).is_some()));
    assert!(
        window.debug_bounds("permission-picker-menu").is_none(),
        "the permission choices must start collapsed"
    );
    let trigger = window
        .debug_bounds("permission-picker")
        .expect("permission picker trigger");
    window.simulate_click(trigger.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    let menu = window
        .debug_bounds("permission-picker-menu")
        .expect("clicking the permission trigger must open the anchored menu");
    let viewport = window.update(|window, _| window.viewport_size());
    assert!(
        menu.origin.y >= px(0.0) && menu.origin.y + menu.size.height <= viewport.height,
        "permission menu must fit above the composer trigger: menu={menu:?}, viewport={viewport:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn inline_permission_gate_answers_with_the_clicked_option(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let gate = tact_desktop_core::fixtures::demo_gate();
    let request_id = gate.request_id.0;
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            snapshot.pending_gates = Arc::from([gate.clone()]);
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache
                .mark_all_dirty(&this.snapshot.transcript);
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| {
                state.reset(count, cx);
                state.scroll_to_item(count.saturating_sub(1), cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("gate-inline-12").is_some(),
        "a pending permission gate renders inline in the transcript"
    );
    let submitted = window.update(|_, cx| root.read(cx).submitted_gates.contains(&request_id));
    assert!(!submitted, "rendering the gate must not answer it");

    let deny = window.debug_bounds("gate-option-2").expect("deny option");
    window.simulate_click(deny.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    let submitted = window.update(|_, cx| root.read(cx).submitted_gates.contains(&request_id));
    assert!(submitted, "clicking an option answers the gate");
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn a_long_gate_command_preview_stays_bounded(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let script = (0..60)
        .map(|line| format!("echo line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let rows = tact_desktop_core::fixtures::demo_transcript()
        .iter()
        .map(|row| {
            let mut row = (**row).clone();
            if let RowBody::ToolGroup(group) = &mut row.body {
                let mut items = group.items.to_vec();
                let mut tool_id = None;
                if let Some(ToolGroupItem::Tool(tool)) = items.first_mut() {
                    tool.arg_summary = Arc::from("bash · long script");
                    tool.arg_full = Some(Arc::from(script.as_str()));
                    tool_id = Some(tool.tool_id.clone());
                }
                if let Some(tool_id) = tool_id
                    && let Some(ToolGroupItem::Gate(gate)) = items
                        .iter_mut()
                        .find(|item| matches!(item, ToolGroupItem::Gate(_)))
                {
                    gate.origin = tact_desktop_core::GateOrigin::Tool { tool_id };
                    gate.prompt = Arc::from("Allow Tact to run this script?");
                }
                group.items = Arc::from(items);
            }
            Arc::new(row)
        })
        .collect::<Vec<_>>();
    let transcript = TranscriptView::from_rows(rows);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = transcript;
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
        window.draw(cx).clear(cx);
    });
    let preview = window
        .debug_bounds("gate-command-preview")
        .expect("the gate repeats the command it asks about");
    assert!(
        preview.size.height <= px(GATE_COMMAND_MAX_HEIGHT),
        "the command preview is bounded so the decision stays in view: {:.1}px",
        preview.size.height.as_f32()
    );
    assert!(
        preview.size.height >= px(100.),
        "the bounded preview still shows the command: {:.1}px",
        preview.size.height.as_f32()
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn a_multiline_gate_prompt_keeps_the_banner_one_line(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let mut gate = tact_desktop_core::fixtures::demo_gate();
    gate.prompt = Arc::from("Run command: python3 - <<'PY'\nimport json\nprint('x')\nPY");
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            snapshot.pending_gates = Arc::from([gate.clone()]);
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache
                .mark_all_dirty(&this.snapshot.transcript);
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| {
                state.reset(count, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    let banner = window.debug_bounds("gate-banner").expect("gate banner");
    assert!(
        banner.size.height <= px(60.),
        "a command prompt stays one line in the banner: {:.1}px",
        banner.size.height.as_f32()
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// The pending-decision strip docks onto the task card below it: one shell,
/// hairline seam, no gutter between the two.
#[gpui::test]
fn the_gate_banner_docks_onto_the_task_card(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    let gate = tact_desktop_core::fixtures::demo_gate();
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.inspector = tact_desktop_core::fixtures::demo_inspector();
            snapshot.pending_gates = Arc::from([gate.clone()]);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.sticky_tasks_collapsed = false;
        });
        window.draw(cx).clear(cx);
    });
    let banner = window.debug_bounds("gate-banner").expect("gate banner");
    let card = window
        .debug_bounds("sticky-task-card")
        .expect("sticky task card");
    assert_eq!(
        card.origin.y,
        banner.bottom(),
        "the strip must dock flush onto the task card: banner={banner:?}, card={card:?}"
    );
    assert_eq!(
        card.origin.x, banner.origin.x,
        "both fill the composer's column: banner={banner:?}, card={card:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn gate_review_focuses_the_primary_allow_option(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let gate = tact_desktop_core::fixtures::demo_gate();
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            snapshot.pending_gates = Arc::from([gate.clone()]);
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache
                .mark_all_dirty(&this.snapshot.transcript);
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| {
                state.reset(count, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    let review = window.debug_bounds("review-gate").expect("review button");
    window.simulate_click(review.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    let (focused, primary) = window.update(|window, cx| {
        let root = root.read(cx);
        let row = root
            .snapshot
            .transcript
            .iter()
            .find(|row| matches!(row.body, RowBody::Gate(_)))
            .expect("gate row");
        let session_id = root.transcript_session_id();
        let view = root
            .transcript_cache
            .rows_ref()
            .get(&(session_id, row.id))
            .expect("row view");
        (window.focused(cx), view.read(cx).gate_focus.clone())
    });
    assert_eq!(
        focused.as_ref(),
        Some(&primary),
        "Review must focus the primary allow option without answering the gate"
    );
    let submitted = window.update(|_, cx| root.read(cx).submitted_gates.contains(&12));
    assert!(!submitted, "focusing the allow option must not submit it");
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn multi_select_questions_keep_the_toggle_surface(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let mut gate = tact_desktop_core::fixtures::demo_gate();
    gate.purpose = tact_desktop_core::UiRequestPurpose::Question;
    gate.kind = GateKind::MultiSelect;
    gate.selection = GateSelection::Multiple(Vec::new());
    gate.options = Arc::from([Arc::from("first"), Arc::from("second")]);
    let request_id = gate.request_id.0;
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let rows = tact_desktop_core::fixtures::demo_transcript()
                .iter()
                .map(|row| {
                    let mut row = (**row).clone();
                    if row.id.value() == request_id {
                        row.body = RowBody::Gate(gate.clone());
                    }
                    Arc::new(row)
                })
                .collect::<Vec<_>>();
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::TranscriptView::from_rows(rows);
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache
                .mark_all_dirty(&this.snapshot.transcript);
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| {
                state.reset(count, cx);
                state.scroll_to_item(count.saturating_sub(1), cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("gate-multi-12").is_some(),
        "a multi-select question keeps its toggle surface"
    );
    assert!(
        window.debug_bounds("gate-inline-12").is_none(),
        "a multi-select question is not a one-click permission decision"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn read_only_subagent_rows_hide_suggestions_retry_and_gate_actions(cx: &mut TestAppContext) {
    struct ReadOnlyTranscriptProbe {
        root: Entity<DesktopRoot>,
    }

    impl Render for ReadOnlyTranscriptProbe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let root = self.root.read(cx);
            let snapshot = root.snapshot.clone();
            let weak = self.root.downgrade();
            let transcript = tact_desktop_core::fixtures::demo_transcript();
            let rows = [7_u64, 11, 12]
                .into_iter()
                .filter_map(|index| transcript.iter().find(|row| row.ordinal == index).cloned())
                .collect::<Vec<_>>();
            v_flex().size_full().children(rows.into_iter().map(|row| {
                transcript_row_element(
                    &row,
                    &snapshot,
                    weak.clone(),
                    None,
                    RowViewState {
                        read_only: true,
                        gate_focus: None,
                        thinking_open: false,
                        plan_yields: false,
                        copied: false,
                        feedback: None,
                        row_view: None,
                    },
                )
            }))
        }
    }

    let data_dir = probe_dir("subagent-read-only");
    let config = DesktopConfig::load(data_dir.clone()).unwrap();
    install_test_config(&config);
    let (controller, _events) = DesktopController::start(config).unwrap();
    let shutdown = controller.clone();
    let (_, window) = cx.add_window_view(move |window, cx| {
        gpui_component::init(cx);
        crate::theme::apply(DesktopTheme::Tact, Appearance::Light, Some(window), cx);
        let root = cx.new(|cx| DesktopRoot::new_for_test(controller, window, cx));
        ReadOnlyTranscriptProbe { root }
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(window.debug_bounds("suggestion-0").is_none());
    assert!(window.debug_bounds("retry-error-11").is_none());
    assert!(window.debug_bounds("gate-read-only-12").is_some());
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn permission_gate_summaries_use_localized_decisions() {
    let options: Vec<Arc<str>> = vec!["Allow once".into(), "Deny".into(), "Always allow".into()];
    assert_eq!(
        gate_option_label(
            tact_desktop_core::UiRequestPurpose::Permission,
            &options,
            0,
            tact_catalog::CatalogLocale::Zh,
        ),
        Some("已批准")
    );
    assert_eq!(
        gate_option_label(
            tact_desktop_core::UiRequestPurpose::Permission,
            &options,
            1,
            tact_catalog::CatalogLocale::Zh,
        ),
        Some("已拒绝")
    );
    assert_eq!(
        gate_option_label(
            tact_desktop_core::UiRequestPurpose::Permission,
            &options,
            2,
            tact_catalog::CatalogLocale::Zh,
        ),
        Some("始终允许")
    );
}

#[gpui::test]
fn escape_denies_the_pending_gate(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.pending_gates = Arc::from([tact_desktop_core::fixtures::demo_gate()]);
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| this.dismiss_topmost(window, cx));
    });
    let (overlay_closed, submitted) = window.update(|_, cx| {
        let root = root.read(cx);
        (root.overlay.is_none(), root.submitted_gates.contains(&12))
    });
    assert!(
        overlay_closed,
        "a pending gate no longer opens a dialog to close"
    );
    assert!(submitted, "escape must deny the pending gate");

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn gate_prompt_command_reads_the_quoted_command() {
    assert_eq!(
        gate_prompt_command("Allow Tact to run `cargo test --workspace`?").as_deref(),
        Some("cargo test --workspace")
    );
    assert_eq!(gate_prompt_command("Allow this action?"), None);
    assert_eq!(gate_prompt_command("Run `  `?"), None);
}

#[test]
fn gate_help_matches_the_tool_kind() {
    use tact_desktop_core::CatalogLocale::{En, Zh};
    assert!(
        gate_description(En, Some("bash"))
            .unwrap()
            .contains("command")
    );
    assert!(
        gate_description(En, Some("worktree_run"))
            .unwrap()
            .contains("command")
    );
    assert!(
        gate_description(En, Some("background_run"))
            .unwrap()
            .contains("command")
    );
    assert!(
        gate_description(En, Some("ask_user"))
            .unwrap()
            .contains("question")
    );
    assert!(
        gate_description(En, Some("spawn_subagent"))
            .unwrap()
            .contains("subagent")
    );
    assert_eq!(gate_description(En, Some("read_file")), None);
    assert_eq!(gate_description(En, None), None);
    assert!(gate_description(Zh, Some("ask_user")).is_some());
}

#[test]
fn answers_only_keeps_pending_gates_and_errors() {
    use tact_desktop_core::{ToolGroupItem, ToolGroupRow, transcript::ErrorRow};
    let gate = tact_desktop_core::fixtures::demo_gate();
    assert!(answers_only_visible(&RowBody::Gate(gate.clone())));
    let loop_id = tact_desktop_core::fixtures::demo_transcript()
        .iter()
        .find_map(|row| match &row.body {
            RowBody::ToolGroup(group) => Some(group.loop_id),
            _ => None,
        })
        .expect("demo tool group");
    assert!(answers_only_visible(&RowBody::ToolGroup(ToolGroupRow {
        loop_id,
        items: Arc::from([ToolGroupItem::Gate(gate)]),
        summary: Arc::from("permission"),
        collapsed: false,
        collapse_override: None,
    })));
    assert!(answers_only_visible(&RowBody::Error(ErrorRow {
        message: Arc::from("boom"),
        retryable: false,
    })));
}

#[gpui::test]
fn answers_only_hides_process_rows_and_keeps_the_answer(cx: &mut TestAppContext) {
    use tact_desktop_core::{
        ToolBody, ToolGroupItem, ToolGroupRow, ToolMetaView, ToolOutputView, ToolRow,
        transcript::{AssistantRow, ThinkingRow, UserRow},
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
            let rows = vec![
                row(
                    0,
                    RowBody::User(UserRow {
                        text: Arc::from("question"),
                        attachments: Arc::from([]),
                    }),
                ),
                row(
                    1,
                    RowBody::Thinking(ThinkingRow {
                        markdown: Arc::from("plan"),
                        status: RowStatus::Success,
                        duration_ms: None,
                    }),
                ),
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
                row(
                    3,
                    RowBody::Assistant(AssistantRow {
                        markdown: Arc::from("checking"),
                        status: RowStatus::Success,
                        suggestions: Arc::from([]),
                        phase: Some(MessagePhase::Commentary),
                    }),
                ),
                row(
                    4,
                    RowBody::Assistant(AssistantRow {
                        markdown: Arc::from("answer"),
                        status: RowStatus::Success,
                        suggestions: Arc::from([]),
                        phase: Some(MessagePhase::FinalAnswer),
                    }),
                ),
            ];
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = TranscriptView::from_rows(rows);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
        window.draw(cx).clear(cx);
    });

    let toggle = window
        .debug_bounds("run-tab-answers-only")
        .expect("answers-only toggle");
    window.simulate_click(toggle.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        window.debug_bounds("transcript-row-user-0").is_some(),
        "the user's question stays"
    );
    assert!(
        window.debug_bounds("transcript-row-assistant-4").is_some(),
        "the final answer stays"
    );
    assert!(
        window.debug_bounds("transcript-row-thinking-1").is_none()
            && window.debug_bounds("transcript-row-tool-group-2").is_none()
            && window.debug_bounds("transcript-row-assistant-3").is_none(),
        "process rows are hidden"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}
