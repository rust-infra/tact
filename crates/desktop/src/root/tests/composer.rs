use super::*;

#[test]
fn voice_button_only_shows_for_a_configured_worker() {
    let voice = |enabled, missing_api_key| VoiceUi {
        enabled,
        missing_api_key,
        listening: false,
        transcribing: false,
    };
    assert!(!voice_button_visible(voice(false, false)));
    assert!(!voice_button_visible(voice(true, true)));
    assert!(voice_button_visible(voice(true, false)));
}

#[gpui::test]
fn accepting_a_slash_command_leaves_the_caret_at_the_end(cx: &mut TestAppContext) {
    let (root, window, _shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.prompt
                .update(cx, |prompt, cx| prompt.set_draft("/the", window, cx));
            root.refresh_slash_overlay("/the", cx);
            let active = root
                .slash_overlay
                .as_ref()
                .expect("the /theme command is a candidate")
                .suggestions
                .iter()
                .position(|suggestion| suggestion.insertion == "/theme")
                .expect("theme is in the catalog");
            root.slash_overlay.as_mut().expect("overlay").active = active;

            root.accept_slash_suggestion(false, window, cx);

            assert_eq!(root.prompt.read(cx).draft(cx).as_ref(), "/theme");
            assert_eq!(root.prompt.read(cx).cursor(cx), "/theme".len());
        });
    });
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn overlay_focus_keeps_composer_inert(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.prompt.update(cx, |prompt, cx| {
                prompt.set_draft("", window, cx);
                prompt.focus(window, cx);
            });
        });
    });
    window.simulate_input("before");
    let before = window.update(|_, cx| root.read(cx).prompt.read(cx).draft(cx).to_string());
    assert_eq!(before, "before");

    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.prompt.update(cx, |prompt, cx| {
                prompt.set_draft("", window, cx);
            });
            this.open_model_picker(SettingId::Model, cx);
        });
        window.draw(cx).clear(cx);
    });
    window.simulate_input("leak");
    assert!(window.update(|_, cx| root.read(cx).prompt.read(cx).draft(cx).is_empty()));

    window.update(|window, cx| {
        root.update(cx, |this, _| {
            this.close_overlay();
            this.open_overlay(Overlay::Extensions(ExtensionsTab::Mcp));
        });
        window.draw(cx).clear(cx);
    });
    window.simulate_input("git");
    let (draft, query) = window.update(|_, cx| {
        let root = root.read(cx);
        (
            root.prompt.read(cx).draft(cx).to_string(),
            root.extension_query.clone(),
        )
    });
    assert!(draft.is_empty());
    assert_eq!(query, "git");

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn tab_cycles_inside_an_overlay_focus_trap(cx: &mut TestAppContext) {
    let data_dir = probe_dir("overlay-trap");
    let config = DesktopConfig::load(data_dir.clone()).unwrap();
    install_test_config(&config);
    let (controller, _events) = DesktopController::start(config).unwrap();
    let shutdown = controller.clone();
    let root_slot: std::rc::Rc<std::cell::RefCell<Option<Entity<DesktopRoot>>>> =
        Default::default();
    let slot = root_slot.clone();
    let (_, window) = cx.add_window_view(move |window, cx| {
        gpui_component::init(cx);
        crate::theme::apply(DesktopTheme::Tact, Appearance::Light, Some(window), cx);
        let root = cx.new(|cx| DesktopRoot::new_for_test(controller, window, cx));
        *slot.borrow_mut() = Some(root.clone());
        Root::new(root, window, cx)
    });
    let root = root_slot.borrow().clone().expect("desktop root");
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.prompt.update(cx, |prompt, cx| {
                prompt.set_draft("", window, cx);
                prompt.focus(window, cx);
            });
            this.open_overlay(Overlay::Extensions(ExtensionsTab::Mcp));
        });
        window.draw(cx).clear(cx);
    });
    let composer = window.update(|_, cx| root.read(cx).prompt.read(cx).focus_handle(cx));
    for key in ["tab", "tab", "tab", "tab", "tab", "tab", "tab", "shift-tab"] {
        window.simulate_keystrokes(key);
        window.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(
                gpui_base::active_focus_trap(window, cx).is_some(),
                "{key} escaped the overlay focus trap"
            );
            assert_ne!(
                window.focused(cx).as_ref(),
                Some(&composer),
                "{key} moved focus back to the inert composer"
            );
        });
    }
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn snapshot_refreshes_workspace_mentions(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let project = probe_dir("project");
    std::fs::write(project.join("alpha.txt"), "probe").unwrap();
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.project.root = Some(project.clone());
            this.snapshot = Arc::new(snapshot);
            this.sync_prompt_state(cx);
            this.prompt
                .update(cx, |prompt, cx| prompt.focus(window, cx));
        });
    });
    window.simulate_input("@alp");
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(window.debug_bounds("prompt-bar-suggestions").is_some());
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
    let _ = std::fs::remove_dir_all(project);
}

#[gpui::test]
fn follow_up_chips_fill_the_composer_without_submitting(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.composer.suggestions =
                Arc::from([Arc::from("Review the diff"), Arc::from("Run the tests")]);
            this.snapshot = Arc::new(snapshot);
            this.sync_prompt_state(cx);
            this.prompt
                .update(cx, |prompt, cx| prompt.set_draft("", window, cx));
        });
        window.draw(cx).clear(cx);
    });
    let chip = window
        .debug_bounds("composer-follow-up-0")
        .expect("the first next-prompt chip is visible");
    window.simulate_click(chip.center(), gpui::Modifiers::default());
    window.update(|window, cx| {
        assert_eq!(
            root.read(cx).prompt.read(cx).draft(cx).as_ref(),
            "Review the diff"
        );
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("composer-follow-up-0").is_none(),
        "the chips hide once the draft is non-empty"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn effort_picker_opens_and_takes_a_choice(cx: &mut TestAppContext) {
    struct EffortHarness {
        root: Entity<DesktopRoot>,
    }

    impl Render for EffortHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.root
                .update(cx, |root, cx| root.render_effort_picker(cx))
        }
    }

    let data_dir = probe_dir("effort-picker");
    let config = DesktopConfig::load(data_dir.clone()).unwrap();
    install_test_config(&config);
    let (controller, _events) = DesktopController::start(config).unwrap();
    let shutdown = controller.clone();
    let (_, window) = cx.add_window_view(move |window, cx| {
        gpui_component::init(cx);
        crate::theme::apply(DesktopTheme::Tact, Appearance::Light, Some(window), cx);
        let root = cx.new(|cx| DesktopRoot::new_for_test(controller, window, cx));
        EffortHarness { root }
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("effort-picker-menu").is_none(),
        "the effort choices must start collapsed"
    );
    let trigger = window
        .debug_bounds("effort-picker")
        .expect("effort picker trigger");
    window.simulate_click(trigger.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    let menu = window
        .debug_bounds("effort-picker-menu")
        .expect("clicking the effort trigger must open the anchored menu");
    let viewport = window.update(|window, _| window.viewport_size());
    assert!(
        menu.origin.y >= px(0.0) && menu.origin.y + menu.size.height <= viewport.height,
        "effort menu must fit above the composer trigger: menu={menu:?}, viewport={viewport:?}"
    );
    let choice = window
        .debug_bounds("effort-choice-max")
        .expect("the effort menu offers max");
    window.simulate_click(choice.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("effort-picker-menu").is_none(),
        "choosing an effort must close the menu"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn command_center_fits_a_constrained_window(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(600.), px(600.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| this.open_command_center(window, cx));
        window.draw(cx).clear(cx);
    });
    let viewport = window.debug_bounds("tact-desktop-root").unwrap();
    let search = window
        .debug_bounds("command-search-tact-command-center")
        .expect("command center search");
    assert!(search.origin.x >= px(0.));
    assert!(search.origin.x + search.size.width <= viewport.size.width);
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn queued_prompts_start_as_a_count_badge(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.composer.queue = Arc::from([
                tact_desktop_core::QueuedPromptView {
                    id: 0,
                    text: Arc::from("first queued prompt"),
                    attachments: Arc::from([]),
                },
                tact_desktop_core::QueuedPromptView {
                    id: 1,
                    text: Arc::from("second queued prompt"),
                    attachments: Arc::from([]),
                },
            ]);
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("queue-item-composer-queue-0").is_none(),
        "queued prompts should start collapsed behind the count badge"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// The queue badge is a composer accessory, not a second input: it keeps
/// its own text width and shares the composer's left gutter.
#[gpui::test]
fn the_queue_badge_is_a_narrow_accessory_above_the_composer(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.composer.queue = Arc::from([tact_desktop_core::QueuedPromptView {
                id: 0,
                text: Arc::from("first queued prompt"),
                attachments: Arc::from([]),
            }]);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
        window.draw(cx).clear(cx);
    });
    let badge = window
        .debug_bounds("composer-queue-toggle")
        .expect("queue badge");
    let composer = window
        .debug_bounds("composer-frame")
        .expect("composer frame");
    assert!(
        badge.size.width < composer.size.width / 2.,
        "the badge keeps its own text width instead of stretching to the composer: badge={badge:?}, composer={composer:?}"
    );
    assert_eq!(
        badge.origin.x, composer.origin.x,
        "the badge shares the composer's left gutter"
    );
    assert_eq!(
        composer.origin.y - badge.bottom(),
        px(crate::ui::layout::ACCESSORY_GAP),
        "the queue sits one tight gap above the composer: badge={badge:?}, composer={composer:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A window too narrow for the accessory's own width must clamp it, not
/// overflow the composer column.
#[gpui::test]
fn a_narrow_window_clamps_the_accessories_to_the_composer(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(900.), px(700.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.composer.queue = Arc::from([tact_desktop_core::QueuedPromptView {
                id: 0,
                text: Arc::from("first queued prompt"),
                attachments: Arc::from([]),
            }]);
            snapshot.inspector = tact_desktop_core::fixtures::demo_inspector();
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.sticky_tasks_collapsed = false;
        });
        window.draw(cx).clear(cx);
    });
    let composer = window
        .debug_bounds("composer-frame")
        .expect("composer frame");
    let badge = window
        .debug_bounds("composer-queue-toggle")
        .expect("queue badge");
    let card = window
        .debug_bounds("sticky-task-card")
        .expect("sticky task card");
    for (name, bounds) in [("badge", badge), ("sticky card", card)] {
        assert!(
            bounds.size.width <= composer.size.width,
            "the {name} must clamp to the composer, not overflow it: {bounds:?} vs {composer:?}"
        );
        assert!(
            bounds.right() <= composer.right(),
            "the {name} must not extend past the composer's right edge: {bounds:?} vs {composer:?}"
        );
    }
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// An attachment belongs to the prompt that carried it. Leaving the chip
/// behind would silently attach the same image to the next prompt too.
#[gpui::test]
fn submitting_a_prompt_clears_its_attachments(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let image = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/app-icon.png");
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.attachments.push(image.clone());
            this.sync_prompt_attachments(cx);
            this.prompt.update(cx, |prompt, cx| {
                prompt.set_draft("describe this image", window, cx);
                prompt.focus(window, cx);
            });
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("prompt-bar-attachments").is_some(),
        "the pasted image must show a chip before it is submitted"
    );

    window.simulate_keystrokes("enter");
    window.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        window.update(|_, cx| root.read(cx).attachments.is_empty()),
        "the submitted prompt owns the attachment; the composer must not keep it armed"
    );
    assert!(
        window.debug_bounds("prompt-bar-attachments").is_none(),
        "the chip must leave with the submission"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn composer_recalls_input_history_with_arrow_keys(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.composer.history =
                Arc::from([Arc::from("newer prompt"), Arc::from("older prompt")]);
            this.snapshot = Arc::new(snapshot);
            this.prompt.update(cx, |prompt, cx| {
                prompt.set_draft("", window, cx);
                prompt.focus(window, cx);
            });
        });
        window.draw(cx).clear(cx);
    });
    window.simulate_keystrokes("up");
    assert_eq!(
        window.update(|_, cx| root.read(cx).prompt.read(cx).draft(cx).to_string()),
        "newer prompt"
    );
    window.simulate_keystrokes("up");
    assert_eq!(
        window.update(|_, cx| root.read(cx).prompt.read(cx).draft(cx).to_string()),
        "older prompt"
    );
    window.simulate_keystrokes("down");
    assert_eq!(
        window.update(|_, cx| root.read(cx).prompt.read(cx).draft(cx).to_string()),
        "newer prompt"
    );
    window.simulate_keystrokes("down");
    assert_eq!(
        window.update(|_, cx| root.read(cx).prompt.read(cx).draft(cx).to_string()),
        ""
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn command_cards_render_their_output_not_the_command() {
    let tool = ToolRow {
        id: RowId::new(1),
        tool_id: "bash-1".into(),
        name: "bash".into(),
        arg_summary: "cargo test".into(),
        arg_full: Some("cargo test".into()),
        status: RowStatus::Failed,
        body: ToolBody::None,
        output: ToolOutputView {
            preview: "error: missing".into(),
            detail: Some("error: missing crate".into()),
            truncated: false,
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
        "error: missing crate"
    );
}

#[gpui::test]
fn composer_shows_stop_and_send_while_running(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Running;
            this.snapshot = Arc::new(snapshot);
            this.prompt.update(cx, |prompt, cx| {
                prompt.set_progress(ProgressState::Running, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("prompt-bar-stop-control").is_some(),
        "stop control"
    );
    assert!(
        window.debug_bounds("prompt-bar-send-control").is_some(),
        "send control"
    );
    // The control is a spinner, not a static block: a run that has not
    // produced anything yet must still read as in progress.
    assert!(
        window.debug_bounds("prompt-bar-stop-spinner").is_some(),
        "the stop control shows a spinner"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn global_shortcuts_do_not_act_behind_an_overlay(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.left_visible = false;
            this.prompt
                .update(cx, |prompt, cx| prompt.focus(window, cx));
            this.open_overlay(Overlay::SessionManager);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    window.simulate_keystrokes("secondary-b");
    let left_visible = window.update(|_, cx| root.read(cx).left_visible);
    assert!(
        !left_visible,
        "the rail toggle must not act on the page behind the manager"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn voice_transcript_lands_in_the_composer(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.prompt.update(cx, |prompt, cx| {
                prompt.set_draft("", window, cx);
                prompt.focus(window, cx);
            });
            this.voice.enabled = true;
            this.handle_event(
                DesktopEvent::Voice(tact_desktop_core::VoiceEvent::RecordingStarted),
                cx,
            );
            assert!(this.voice.listening);
            this.handle_event(
                DesktopEvent::Voice(tact_desktop_core::VoiceEvent::Transcript(
                    "hello from voice".into(),
                )),
                cx,
            );
            assert!(!this.voice.listening);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let draft = window.update(|_, cx| root.read(cx).prompt.read(cx).draft(cx).to_string());
    assert_eq!(draft, "hello from voice");
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn composer_controls_live_inside_the_prompt_frame(cx: &mut TestAppContext) {
    let (_root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let editor = window
        .debug_bounds("prompt-bar-editor")
        .expect("prompt editor");
    let permission = window
        .debug_bounds("permission-picker")
        .expect("permission picker");
    let composer = window.debug_bounds("composer-area").expect("composer area");
    assert!(
        permission.origin.y >= editor.origin.y + editor.size.height,
        "permission chip sits above the prompt editor: editor={editor:?}, permission={permission:?}"
    );
    assert!(
        permission.origin.y + permission.size.height <= composer.origin.y + composer.size.height,
        "permission chip escapes the composer area: permission={permission:?}, composer={composer:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn command_center_fits_a_short_window(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(600.), px(300.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| this.open_command_center(window, cx));
        window.draw(cx).clear(cx);
    });
    let search = window
        .debug_bounds("command-search-tact-command-center")
        .expect("command center search");
    assert!(
        search.origin.y >= px(0.) && search.origin.y + search.size.height <= px(300.),
        "command center search escapes a 600x300 window: {search:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn the_model_picker_keeps_its_slot_while_the_composer_initialises(cx: &mut TestAppContext) {
    fn trigger_x(
        window: &mut VisualTestContext,
        root: &Entity<DesktopRoot>,
        models: &[&str],
        model: &str,
        phase: SessionPhase,
    ) -> f32 {
        window.update(|_, cx| {
            root.update(cx, |this, cx| {
                let mut snapshot = (*this.snapshot).clone();
                snapshot.composer.models = models
                    .iter()
                    .map(|model| Arc::from(*model))
                    .collect::<Vec<_>>()
                    .into();
                snapshot.composer.model = Arc::from(model);
                snapshot.session.phase = phase;
                this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            });
        });
        draw(window);
        window
            .debug_bounds("prompt-bar-model-trigger")
            .expect("model trigger renders")
            .origin
            .x
            .as_f32()
    }

    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    draw(window);
    let initial = window
        .debug_bounds("prompt-bar-model-trigger")
        .expect("model trigger renders")
        .origin
        .x
        .as_f32();
    let model = "opencode-go/deepseek-v4.1-flash";
    let loaded = trigger_x(window, &root, &[model], model, SessionPhase::Ready);
    let starting = trigger_x(window, &root, &[model], model, SessionPhase::Starting);
    assert_eq!(
        initial, loaded,
        "the model trigger must not move when the model list loads: \
         initial={initial}, loaded={loaded}"
    );
    assert_eq!(
        loaded, starting,
        "the model trigger must not move while the session starts: \
         loaded={loaded}, starting={starting}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn composer_queue_scrolls_past_its_cap(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.composer.queue = (0..30)
                .map(|index| tact_desktop_core::QueuedPromptView {
                    id: index,
                    text: Arc::from(format!("queued prompt {index}")),
                    attachments: Arc::from([]),
                })
                .collect::<Vec<_>>()
                .into();
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.queue_expanded = true;
            cx.notify();
        });
    });
    draw(window);
    let at = window
        .debug_bounds("queue-item-composer-queue-0")
        .expect("first queued row renders")
        .center();
    assert_scrolls_past_cap(
        window,
        at,
        "queue-item-composer-queue-0",
        "queue-item-composer-queue-29",
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn mention_suggestions_scroll_past_their_cap(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let project = probe_dir("mentions");
    for index in 0..30 {
        std::fs::write(project.join(format!("mention-{index:02}.txt")), "probe").unwrap();
    }
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.project.root = Some(project.clone());
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.prompt
                .update(cx, |prompt, cx| prompt.focus(window, cx));
        });
    });
    window.simulate_input("@mention");
    draw(window);
    let at = window
        .debug_bounds("prompt-bar-suggestion-0")
        .expect("first mention row renders")
        .center();
    window.simulate_event(gpui::ScrollWheelEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-2000.))),
        ..Default::default()
    });
    draw(window);
    assert!(
        window.debug_bounds("prompt-bar-suggestion-0").is_none(),
        "row scrolling must window out suggestions above the viewport"
    );
    assert!(
        window.debug_bounds("prompt-bar-suggestion-29").is_some(),
        "the last mention must remain reachable after row scrolling"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
    let _ = std::fs::remove_dir_all(project);
}

/// A multi-line draft — a quoted selection from Ask/Explain/Rewrite, a pasted
/// paragraph — grows the editor through its auto-grow rows and takes the
/// composer frame with it, instead of painting past the frame and over the
/// footer. Past the row cap the editor scrolls inside the frame.
#[gpui::test]
fn a_multi_line_draft_stays_inside_the_composer_frame(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let single_editor = window
        .debug_bounds("prompt-bar-editor")
        .expect("prompt editor");
    let single_frame = window
        .debug_bounds("composer-frame")
        .expect("composer frame");

    let long = "Ask: Advertising/soliciting: any domestic channel promoting a way to buy BTC is itself illegal, which is why you'll mostly encounter grey Telegram/O(K)OTC-style operators — a high-fraud, high-risk category.\n\
                Legal retail way to obtain BTC exposure: none in mainland China.\n\
                If you already hold BTC: self-custody is not itself a listed criminal offence.\n\
                What is actually available\n\
                line five\nline six\nline seven\nline eight";
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.prompt.update(cx, |prompt, cx| {
                prompt.set_draft(long, window, cx);
                prompt.focus(window, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let editor = window
        .debug_bounds("prompt-bar-editor")
        .expect("prompt editor");
    let frame = window
        .debug_bounds("composer-frame")
        .expect("composer frame");
    let send = window
        .debug_bounds("prompt-bar-send-control")
        .expect("send control");

    assert!(
        editor.size.height > single_editor.size.height,
        "the editor grows with its rows: single={single_editor:?}, multi={editor:?}"
    );
    assert!(
        frame.size.height > single_frame.size.height,
        "the composer frame grows with the editor: single={single_frame:?}, multi={frame:?}"
    );
    assert!(
        editor.origin.y + editor.size.height <= frame.origin.y + frame.size.height,
        "the editor stays inside the composer frame: editor={editor:?}, frame={frame:?}"
    );
    assert!(
        send.origin.y >= editor.origin.y + editor.size.height,
        "the footer sits below the grown editor: editor={editor:?}, send={send:?}"
    );
    assert!(
        editor.size.height <= px(5. * 30.),
        "auto-grow caps at five rows so a long draft scrolls: editor={editor:?}"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// The stop control's spinner keeps turning while a run is live, and a
/// queued prompt taking over restarts it: the Ready commit and the queue-flush
/// commit can land in the same frame, so the composer never paints a
/// non-running frame between the two runs.
#[gpui::test]
fn the_running_spinner_keeps_turning_when_a_queued_prompt_takes_over(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Running;
            this.snapshot = Arc::new(snapshot);
            this.prompt.update(cx, |prompt, cx| {
                prompt.set_progress(ProgressState::Running, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("prompt-bar-stop-spinner").is_some(),
        "the running composer paints the stop spinner"
    );
    let start = window.update(|_, cx| root.read(cx).prompt.read(cx).spin_frame);
    window
        .cx
        .background_executor
        .advance_clock(Duration::from_millis(40));
    window.run_until_parked();
    let after_tick = window.update(|_, cx| root.read(cx).prompt.read(cx).spin_frame);
    assert!(
        after_tick > start,
        "the spinner repaints while a run is live: {start} -> {after_tick}"
    );

    // The previous run ends and the queued prompt starts within one frame:
    // the composer goes Pending -> Running without being drawn in between.
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Running;
            this.snapshot = Arc::new(snapshot);
            this.prompt.update(cx, |prompt, cx| {
                prompt.set_progress(ProgressState::Pending, cx);
                prompt.set_progress(ProgressState::Running, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let restarted = window.update(|_, cx| root.read(cx).prompt.read(cx).spin_frame);
    assert_eq!(
        restarted, 0,
        "the queued prompt's run starts a fresh spinner clock"
    );
    window
        .cx
        .background_executor
        .advance_clock(Duration::from_millis(40));
    window.run_until_parked();
    let after = window.update(|_, cx| root.read(cx).prompt.read(cx).spin_frame);
    assert!(
        after > restarted,
        "the queued prompt's spinner keeps turning: {restarted} -> {after}"
    );
    assert!(
        window.debug_bounds("prompt-bar-stop-spinner").is_some(),
        "the queued prompt still shows the spinner"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// In steer mode a busy Enter injects the prompt into the live run, so the
/// composer says so: the placeholder invites steering and the footer explains
/// what Enter does. Follow mode keeps the plain running hint.
#[gpui::test]
fn steer_mode_rewrites_the_composer_hint_while_running(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let language = window.update(|_, cx| root.read(cx).snapshot.language);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Running;
            snapshot.prompt_queue = tact_desktop_core::PromptQueueMode::Steer;
            this.snapshot = Arc::new(snapshot);
            this.sync_prompt_state(cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let (placeholder, footer) = window.update(|_, cx| {
        let prompt = root.read(cx).prompt.read(cx);
        (prompt.placeholder_text(), prompt.footer_status_text())
    });
    assert_eq!(
        placeholder.as_ref(),
        i18n::text(language, TextKey::SteerPlaceholder),
        "steer mode invites steering in the placeholder"
    );
    assert_eq!(
        footer.as_deref(),
        Some(i18n::text(language, TextKey::RunningSteersEscInterrupts)),
        "the footer names what Enter does in steer mode"
    );

    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.prompt_queue = tact_desktop_core::PromptQueueMode::Follow;
            this.snapshot = Arc::new(snapshot);
            this.sync_prompt_state(cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let (placeholder, footer) = window.update(|_, cx| {
        let prompt = root.read(cx).prompt.read(cx);
        (prompt.placeholder_text(), prompt.footer_status_text())
    });
    assert_eq!(
        placeholder.as_ref(),
        prompt_bar_labels(language).placeholder.as_ref(),
        "follow mode keeps the default placeholder"
    );
    assert_eq!(
        footer.as_deref(),
        Some(i18n::text(language, TextKey::RunningEscInterrupts)),
        "follow mode keeps the plain running hint"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}
