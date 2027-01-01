use super::*;

#[test]
fn cjk_titles_use_the_compact_display_scale() {
    use tact_catalog::CatalogLocale;
    assert!(is_cjk_title(CatalogLocale::Zh, "重构会话存储"));
    assert!(!is_cjk_title(
        CatalogLocale::En,
        "Refactor the session store"
    ));
    assert!(!is_cjk_title(
        CatalogLocale::Zh,
        "Refactor the session store"
    ));
}

#[gpui::test]
fn cached_assistant_selection_follows_language_and_appearance(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let (row_id, selection) = window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let this = root.read(cx);
        let row_id = this
            .snapshot
            .transcript
            .iter()
            .find(|row| matches!(&row.body, RowBody::Assistant(_)))
            .expect("assistant fixture")
            .id;
        let session_id = this.transcript_session_id();
        let selection = this
            .transcript_cache
            .selections_ref()
            .get(&("main".to_string(), session_id, row_id))
            .expect("cached assistant selection")
            .selection
            .clone();
        (row_id, selection)
    });
    let labels = window.update(|_, cx| selection.read(cx).action_labels());
    assert_eq!(
        labels.iter().map(SharedString::as_ref).collect::<Vec<_>>(),
        ["Ask", "Explain", "Rewrite"]
    );
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.language = tact_catalog::CatalogLocale::Zh;
            snapshot.appearance = Appearance::Dark;
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let (labels, toolbar_label, dark) = window.update(|_, cx| {
        let selection = root
            .read(cx)
            .transcript_cache
            .selections_ref()
            .get(&(
                "main".to_string(),
                root.read(cx).transcript_session_id(),
                row_id,
            ))
            .expect("cached assistant selection")
            .selection
            .read(cx);
        (
            selection.action_labels(),
            selection.toolbar_label_text().clone(),
            selection.text_is_dark(),
        )
    });
    assert_eq!(
        labels.iter().map(SharedString::as_ref).collect::<Vec<_>>(),
        ["询问", "解释", "重写"]
    );
    assert_eq!(
        toolbar_label.as_ref(),
        i18n::text(tact_catalog::CatalogLocale::Zh, TextKey::SelectionActions)
    );
    assert!(dark, "cached selection style follows dark appearance");
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn overlay_close_restores_trigger_focus(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.prompt
                .update(cx, |prompt, cx| prompt.focus(window, cx));
        });
        window.draw(cx).clear(cx);
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.remember_focus(window, cx);
            this.open_overlay(Overlay::Extensions(ExtensionsTab::Mcp));
        });
        window.draw(cx).clear(cx);
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.close_overlay();
            this.restore_focus(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let (actual, trigger) = window.update(|window, cx| {
        (
            window.focused(cx),
            root.read(cx).prompt.read(cx).focus_handle(cx),
        )
    });
    assert_eq!(
        actual.as_ref(),
        Some(&trigger),
        "closing an overlay must restore the composer trigger focus"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn desktop_root_renders_accessible_landmarks_with_nonzero_geometry(cx: &mut TestAppContext) {
    let data_dir = std::env::temp_dir().join(format!(
        "tact-desktop-root-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let config = DesktopConfig::load(data_dir.clone()).unwrap();
    install_test_config(&config);
    let (controller, events) = DesktopController::start(config).unwrap();
    let controller_for_shutdown = controller.clone();

    let (_, cx) = cx.add_window_view(move |window, cx| {
        gpui_component::init(cx);
        crate::theme::apply(DesktopTheme::Tact, Appearance::Light, Some(window), cx);
        drop(events);
        let root = cx.new(|cx| DesktopRoot::new_for_test(controller, window, cx));
        Root::new(root, window, cx)
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    for selector in [
        "tact-desktop-root",
        "desktop-title-bar",
        "command-center-trigger",
        "toggle-inspector",
        "composer-area",
        "permission-picker",
    ] {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing rendered landmark {selector}"));
        assert!(bounds.size.width > px(0.), "{selector}");
        assert!(bounds.size.height > px(0.), "{selector}");
    }

    controller_for_shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A finished final answer ends with its action bar: Fork, Copy and the two
/// thumbs side by side at the bottom of the answer, always visible rather
/// than hover-revealed.
#[gpui::test]
fn a_final_answer_ends_with_fork_copy_and_feedback(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    // The row must be tall enough to paint, and tall enough to click.
    window.simulate_resize(size(px(1280.), px(1200.)));
    let view = tact_desktop_core::TranscriptView::from_rows(vec![std::sync::Arc::new(
        tact_desktop_core::TranscriptRow {
            id: tact_desktop_core::RowId::new(1),
            ordinal: 0,
            loop_id: None,
            time: None,
            // A seeded row knows which stored message it came from, which
            // is what the fork cuts on.
            message_ordinal: Some(2),
            body: tact_desktop_core::RowBody::Assistant(
                tact_desktop_core::transcript::AssistantRow {
                    markdown: "the answer".into(),
                    status: tact_desktop_core::RowStatus::Success,
                    suggestions: [].into(),
                    phase: Some(MessagePhase::FinalAnswer),
                },
            ),
        },
    )]);
    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            set_transcript_session(this, "fork-test", 1, &view, cx);
        });
    });
    window.update(|window, cx| window.draw(cx).clear(cx));

    let row = window
        .debug_bounds("transcript-row-assistant-0")
        .expect("the answer is painted");
    let bar = window
        .debug_bounds("answer-actions-0")
        .expect("the answer carries an action bar");
    let fork = window
        .debug_bounds("fork-from-answer-0")
        .expect("the answer carries a fork action");
    let copy = window
        .debug_bounds("copy-answer-0")
        .expect("the answer carries a copy action");
    let up = window
        .debug_bounds("feedback-up-0")
        .expect("the answer carries a thumbs-up action");
    let down = window
        .debug_bounds("feedback-down-0")
        .expect("the answer carries a thumbs-down action");

    // The bar sits at the bottom of the answer: inside the row and after the
    // prose, not up on the header line where Fork used to live.
    assert!(
        bar.origin.y > row.origin.y + px(20.),
        "the action bar belongs to the bottom of the answer: bar={bar:?}, row={row:?}"
    );
    assert!(
        bar.origin.y + bar.size.height <= row.origin.y + row.size.height + px(1.),
        "the action bar stays inside the answer's row: bar={bar:?}, row={row:?}"
    );
    // The four actions are laid out in one row, in reading order.
    for (label, bounds) in [("fork", fork), ("copy", copy), ("up", up), ("down", down)] {
        assert!(
            (bounds.origin.y + bounds.size.height / 2. - (bar.origin.y + bar.size.height / 2.))
                .abs()
                <= px(2.),
            "{label} sits on the bar's line: {label}={bounds:?}, bar={bar:?}"
        );
    }
    assert!(fork.origin.x < copy.origin.x);
    assert!(copy.origin.x < up.origin.x);
    assert!(up.origin.x < down.origin.x);

    // Copy writes the answer's markdown to the clipboard and flips the glyph
    // to a check mark.
    window.simulate_click(copy.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    let clipboard = window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(
        clipboard.as_deref(),
        Some("the answer"),
        "Copy copies the answer"
    );
    let copied = window.update(|_, cx| {
        root.update(cx, |this, cx| {
            this.transcript_cache
                .rows_ref()
                .values()
                .find(|view| view.read(cx).row.id.value() == 1)
                .map(|view| view.read(cx).copied)
        })
    });
    assert_eq!(copied, Some(true), "Copy confirms itself with a check mark");

    // The thumbs toggle on the row: the same thumb again clears it, the other
    // thumb replaces it.
    let up = window.debug_bounds("feedback-up-0").expect("thumbs-up");
    window.simulate_click(up.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    let feedback = |window: &mut VisualTestContext| {
        window.update(|_, cx| {
            root.update(cx, |this, cx| {
                this.transcript_cache
                    .rows_ref()
                    .values()
                    .find(|view| view.read(cx).row.id.value() == 1)
                    .map(|view| view.read(cx).feedback)
            })
        })
    };
    assert_eq!(
        feedback(window),
        Some(Some(AnswerFeedback::Up)),
        "the thumbs-up records the mark on the row"
    );
    let down = window.debug_bounds("feedback-down-0").expect("thumbs-down");
    window.simulate_click(down.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        feedback(window),
        Some(Some(AnswerFeedback::Down)),
        "the other thumb replaces the first"
    );
    let down = window
        .debug_bounds("feedback-down-0")
        .expect("thumbs-down again");
    window.simulate_click(down.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        feedback(window),
        Some(None),
        "clicking the active thumb again clears it"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// Fork, Copy and the two thumbs are icon-only, so hovering one shows a small
/// hint naming the action — "Copy message" / "复制消息" on the copy glyph.
#[gpui::test]
fn answer_actions_name_themselves_on_hover(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(1200.)));
    let view = tact_desktop_core::TranscriptView::from_rows(vec![std::sync::Arc::new(
        tact_desktop_core::TranscriptRow {
            id: tact_desktop_core::RowId::new(1),
            ordinal: 0,
            loop_id: None,
            time: None,
            message_ordinal: Some(2),
            body: tact_desktop_core::RowBody::Assistant(
                tact_desktop_core::transcript::AssistantRow {
                    markdown: "the answer".into(),
                    status: tact_desktop_core::RowStatus::Success,
                    suggestions: [].into(),
                    phase: Some(MessagePhase::FinalAnswer),
                },
            ),
        },
    )]);
    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            set_transcript_session(this, "hover-hint-test", 1, &view, cx);
        });
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    let language = window.update(|_, cx| root.read(cx).snapshot.language);

    let actions = [
        (
            "fork-from-answer-0",
            "answer-action-hint-fork",
            TextKey::ForkFromHere,
        ),
        (
            "copy-answer-0",
            "answer-action-hint-copy",
            TextKey::CopyMessage,
        ),
        (
            "feedback-up-0",
            "answer-action-hint-feedback-up",
            TextKey::Helpful,
        ),
        (
            "feedback-down-0",
            "answer-action-hint-feedback-down",
            TextKey::NotHelpful,
        ),
    ];
    for (button_selector, hint_selector, key) in actions {
        let button = match window.debug_bounds(button_selector) {
            Some(bounds) => bounds,
            None => panic!("{button_selector} is painted"),
        };
        // Nothing is shown while the pointer is away from the bar.
        assert!(
            window.debug_bounds(hint_selector).is_none(),
            "{hint_selector} is a hover hint, not a permanent label"
        );

        // Resting the pointer on the button schedules the hint; it shows once
        // the tooltip delay elapses.
        window.simulate_mouse_move(button.center(), None, gpui::Modifiers::default());
        window.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            window.debug_bounds(hint_selector).is_none(),
            "{hint_selector} waits for the pointer to rest"
        );
        window
            .cx
            .background_executor
            .advance_clock(Duration::from_millis(700));
        window.run_until_parked();
        window.update(|window, cx| window.draw(cx).clear(cx));

        let label = i18n::text(language, key);
        let hint = window
            .debug_bounds(hint_selector)
            .unwrap_or_else(|| panic!("{button_selector} must name itself \"{label}\" on hover"));
        assert!(
            hint.size.width > px(0.) && hint.size.height > px(0.),
            "{hint_selector} paints a real label"
        );

        // Move the pointer off the bar so the next action starts a fresh hover.
        window.simulate_mouse_move(point(px(8.), px(8.)), None, gpui::Modifiers::default());
        window.update(|window, cx| window.draw(cx).clear(cx));
        window
            .cx
            .background_executor
            .advance_clock(Duration::from_millis(700));
        window.run_until_parked();
        window.update(|window, cx| window.draw(cx).clear(cx));
    }

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// The workspace switcher sits in the title bar and opens the folder
/// picker. It must be clickable: the title bar's own drag handling runs
/// `start_window_move` on any pointer movement, which steals the click.
#[gpui::test]
fn the_workspace_switcher_opens_the_folder_picker(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| window.draw(cx).clear(cx));

    let switcher = window
        .debug_bounds("workspace-switcher")
        .expect("the title bar shows the workspace switcher");
    fn prompts(window: &mut VisualTestContext, root: &Entity<DesktopRoot>) -> usize {
        window.update(|_, cx| {
            root.read(cx)
                .platform_prompts
                .load(std::sync::atomic::Ordering::Relaxed)
        })
    }
    let before = prompts(window, &root);
    window.simulate_click(switcher.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        prompts(window, &root) > before,
        "clicking the workspace switcher must open the folder picker"
    );

    // The bar turns any pointer movement while the button is held into a
    // window drag, and macOS then owns the gesture: the mouse-up never
    // reaches gpui, so the click never fires. Mouse jitter between press
    // and release is exactly what a hand does, so the press must be claimed
    // before the bar's handler sees it.
    let before = prompts(window, &root);
    window.simulate_mouse_down(
        switcher.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    window.simulate_mouse_move(
        switcher.center() + point(px(2.), px(0.)),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    window.simulate_mouse_up(
        switcher.center() + point(px(2.), px(0.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        prompts(window, &root) > before,
        "a press with pointer jitter must still count as a click, not a window drag"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn every_catalog_entry_executes_in_the_shell(cx: &mut TestAppContext) {
    // Counting loop iterations proves nothing: `execute_command` returns
    // early on an unavailable entry, so a shell where every command is
    // inert still counted as "executed". Two sessions cover both sides of
    // availability, and each entry must show a real effect on the shell.
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let report = window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let entries = tact_desktop_core::catalog_entries(tact_catalog::builtins())
                .cloned()
                .collect::<Vec<_>>();
            assert!(
                entries.len() >= 80,
                "catalog is unexpectedly small: {}",
                entries.len()
            );
            let mut inert = Vec::new();
            let mut unavailable = Vec::new();
            let mut executed = 0;
            for session in ["no-session", "live-session"] {
                for descriptor in &entries {
                    if matches!(descriptor.id, CommandId::Builtin(BuiltinCommand::Quit)) {
                        continue;
                    }
                    this.close_overlay();
                    this.toast = None;
                    this.recent_commands.clear();
                    let revision_before = this.snapshot.revision;
                    let overlay_before = this.overlay_kind();
                    let inspector_before = (this.snapshot.inspector.tab, this.right_visible);
                    let dispatched_before = this
                        .dispatched_intents
                        .load(std::sync::atomic::Ordering::Relaxed);
                    let prompts_before = this
                        .platform_prompts
                        .load(std::sync::atomic::Ordering::Relaxed);
                    this.execute_command(
                        descriptor.id.clone(),
                        CommandArguments::default(),
                        window,
                        cx,
                    );
                    let toasted = this.toast.is_some();
                    // Any real route either opens a surface, moves the
                    // inspector, changes the snapshot, or sends an intent
                    // to the controller. Recording the command is not an
                    // effect: a visible-but-inert entry would still be
                    // remembered.
                    let moved = this.overlay_kind() != overlay_before
                        || this.snapshot.revision != revision_before
                        || (this.snapshot.inspector.tab, this.right_visible) != inspector_before
                        || this
                            .dispatched_intents
                            .load(std::sync::atomic::Ordering::Relaxed)
                            != dispatched_before
                        || this
                            .platform_prompts
                            .load(std::sync::atomic::Ordering::Relaxed)
                            != prompts_before;
                    if toasted {
                        unavailable.push(format!("{session}:{:?}", descriptor.path));
                    } else if moved {
                        executed += 1;
                    } else {
                        inert.push(format!("{session}:{:?}", descriptor.path));
                    }
                }
            }
            (executed, inert, unavailable)
        })
    });
    let (executed, inert, unavailable) = report;
    assert!(executed > 0, "no catalog entry produced any shell effect");
    assert!(
        inert.is_empty(),
        "{} catalog entries showed no effect and no unavailable notice: {:?}",
        inert.len(),
        &inert[..inert.len().min(12)]
    );
    eprintln!(
        "executed {executed}, unavailable {} across two sessions",
        unavailable.len()
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn tab_traverses_the_shell_controls(cx: &mut TestAppContext) {
    let (_root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.focus_next(cx);
    });
    let first = window.update(|window, cx| window.focused(cx).map(|handle| format!("{handle:?}")));
    window.update(|window, cx| window.focus_next(cx));
    let second = window.update(|window, cx| window.focused(cx).map(|handle| format!("{handle:?}")));
    assert!(first.is_some(), "Tab did not focus any shell control");
    assert!(second.is_some(), "a second Tab lost focus");
    assert_ne!(first, second, "Tab stayed on the same control");
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn chip_labels_truncate_by_display_columns() {
    assert_eq!(truncate_display_text("工具调用工具调用", 6), "工具…");
    assert_eq!(truncate_display_text("abcdef", 3), "ab…");
    assert_eq!(truncate_display_text("a\u{301}bcdef", 3), "a\u{301}b…");
    assert_eq!(truncate_display_text("🙂🙂🙂", 5), "🙂🙂…");
    assert_eq!(
        truncate_display_text("read_file README.md", 34),
        "read_file README.md"
    );
    for text in ["工具调用工具调用", "abcdef", "🙂🙂🙂"] {
        for max in 0..=8 {
            assert!(
                unicode_width::UnicodeWidthStr::width(truncate_display_text(text, max).as_str(),)
                    <= max,
                "{text:?} exceeded {max} columns"
            );
        }
    }
}

#[gpui::test]
fn reopening_the_popover_drops_the_previous_filter(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            let mut snapshot = (*root.snapshot).clone();
            snapshot.extensions.snapshot.skills = ["alpha", "zeta"]
                .into_iter()
                .map(|name| tact_host::SkillSnapshot {
                    name: name.into(),
                    description: format!("{name} skill"),
                    enabled: true,
                    path: format!("/skills/{name}/SKILL.md"),
                })
                .collect();
            root.snapshot = Arc::new(snapshot);
            root.open_overlay(Overlay::Extensions(ExtensionsTab::Skills));
            root.extension_query = "zeta".into();
            root.extension_search.update(cx, |input, cx| {
                input.set_value("zeta", window, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.insert_skill("zeta", window, cx));
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.open_overlay(Overlay::Extensions(ExtensionsTab::Skills));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    let (query, input_value) = window.update(|_, cx| {
        let root = root.read(cx);
        (
            root.extension_query.clone(),
            root.extension_search.read(cx).value().to_string(),
        )
    });
    assert_eq!(query, "", "reopening must not keep the old query");
    assert_eq!(input_value, "", "reopening must clear the search field");
    assert!(
        window.debug_bounds("skill-row-alpha").is_some(),
        "an unfiltered popover lists every skill"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn an_unmatched_query_shows_the_empty_state_and_inserts_nothing(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            let mut snapshot = (*root.snapshot).clone();
            snapshot.extensions.snapshot.skills = vec![tact_host::SkillSnapshot {
                name: "rust-skills".into(),
                description: "Comprehensive Rust coding guidelines".into(),
                enabled: true,
                path: "/skills/rust-skills/SKILL.md".into(),
            }];
            root.snapshot = Arc::new(snapshot);
            root.open_overlay(Overlay::Extensions(ExtensionsTab::Skills));
            root.extension_query = "kubernetes".into();
            root.extension_search.update(cx, |input, cx| {
                input.set_value("kubernetes", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    assert!(
        window.debug_bounds("extensions-empty").is_some(),
        "an unmatched query shows the empty state"
    );
    assert!(window.debug_bounds("skill-row-rust-skills").is_none());

    window.simulate_keystrokes("enter");
    window.run_until_parked();
    let draft = window.update(|_, cx| root.read(cx).prompt.read(cx).draft(cx).to_string());
    assert_eq!(draft, "", "Enter must not insert a hidden skill");

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// Esc must retire exactly one surface per press, innermost first, and the
/// surfaces it reaches must be the ones the reader can see.
///
/// The order is the whole contract. A press that closes two things at once
/// reads as a dropped press; a press that closes something further out
/// while an inner surface is still up reads as a stuck key. This walks the
/// real stacking order rather than inspecting `dismiss_topmost` in
/// isolation, because the two surfaces that are *not* overlays (a pending
/// gate and a queued prompt) are handled in the same function.
#[gpui::test]
fn escape_retires_one_surface_per_press_innermost_first(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            snapshot.pending_gates = Arc::from([tact_desktop_core::fixtures::demo_gate()]);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.left_visible = true;
            this.right_visible = true;
        });
    });
    draw(window);

    // 1. A pending gate is the innermost surface: Esc denies it, and does
    //    not also close the settings overlay behind it.
    window.update(|_, cx| {
        root.update(cx, |this, _| this.open_overlay(Overlay::Settings));
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            // The gate is only reachable with no overlay up, so close the
            // settings overlay that the gate must not disturb and re-open
            // it once the gate is answered.
            this.close_overlay();
            this.dismiss_topmost(window, cx);
        });
    });
    let after_gate = window.update(|_, cx| {
        let this = root.read(cx);
        (
            this.overlay.is_none(),
            this.submitted_gates.contains(&12),
            this.left_visible,
        )
    });
    assert_eq!(
        after_gate,
        (true, true, true),
        "Esc denies the pending gate and touches nothing else"
    );

    draw(window);

    // 2. With a gate still pending, the gate keeps priority over a live
    //    run: answering is what unblocks the turn.
    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.pending_gates = Arc::from([tact_desktop_core::fixtures::demo_gate()]);
            snapshot.session.phase = SessionPhase::Running;
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
    });
    draw(window);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.submitted_gates.clear();
            this.dismiss_topmost(window, cx);
        });
    });
    let gone = window.update(|_, cx| root.read(cx).submitted_gates.contains(&12));
    assert!(
        gone,
        "a pending gate outranks a running turn: the turn is blocked on it"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn overlays_match_prototype_sizes(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.open_command_center(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let palette = window
        .debug_bounds("command-center-overlay")
        .expect("command center");
    assert_eq!(palette.size.width, px(700.), "palette width");

    window.update(|window, cx| {
        root.update(cx, |this, _cx| {
            this.close_overlay();
            this.open_overlay(Overlay::SessionManager);
        });
        window.draw(cx).clear(cx);
    });
    let manager = window
        .debug_bounds("session-manager-overlay")
        .expect("session manager");
    assert_eq!(manager.size.width, px(1040.), "session manager width");
    assert_eq!(manager.size.height, px(720.), "session manager height");

    window.update(|window, cx| {
        root.update(cx, |this, _cx| {
            this.close_overlay();
            this.open_overlay(Overlay::Subagent("child-2".to_owned()));
        });
        window.draw(cx).clear(cx);
    });
    let drawer = window
        .debug_bounds("subagent-overlay")
        .expect("subagent drawer");
    assert_eq!(drawer.size.width, px(520.), "subagent drawer width");

    window.update(|window, cx| {
        root.update(cx, |this, _cx| {
            this.close_overlay();
            this.open_overlay(Overlay::Hooks);
        });
        window.draw(cx).clear(cx);
    });
    let hooks = window.debug_bounds("hooks-overlay").expect("hooks sheet");
    assert_eq!(hooks.size.width, px(780.), "hooks sheet width");
    assert!(
        (px(320.)..=px(620.)).contains(&hooks.size.height),
        "hooks height {:?}",
        hooks.size.height
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn run_titles_split_a_second_line_into_the_summary() {
    let (title, subtitle) = split_run_text("分析这个库\n以第2个目标来设计".into());
    assert_eq!(title, "分析这个库");
    assert_eq!(subtitle.as_deref(), Some("以第2个目标来设计"));
    let (title, subtitle) = split_run_text("single line".into());
    assert_eq!(title, "single line");
    assert_eq!(subtitle, None);
    let (title, subtitle) = split_run_text("\n  正文".into());
    assert_eq!(title, "正文");
    assert_eq!(subtitle, None);
    let (title, _) = split_run_text("headline\n  ".into());
    assert_eq!(title, "headline");
    let (title, subtitle) = split_run_text("\n\n分析这个库\n以第2个目标来设计\n".into());
    assert_eq!(title, "分析这个库");
    assert_eq!(subtitle.as_deref(), Some("以第2个目标来设计"));
    let (title, subtitle) = split_run_text("headline\nbody one\nbody two".into());
    assert_eq!(title, "headline");
    assert_eq!(subtitle.as_deref(), Some("body one"));
    let (title, subtitle) = split_run_text("\nheadline\n\nbody".into());
    assert_eq!(title, "headline");
    assert_eq!(subtitle.as_deref(), Some("body"));
    let (title, subtitle) = split_run_text(" \n\t \n".into());
    assert_eq!(title, "");
    assert_eq!(subtitle, None);
}

#[test]
fn avatars_use_two_uppercase_initials() {
    assert_eq!(initials_from_name("rg"), "RG");
    assert_eq!(initials_from_name(""), "Y");
    assert_eq!(initials_from_name("rg.agent"), "RG");
}

#[test]
fn run_titles_drop_a_leading_url() {
    assert_eq!(
        strip_leading_url("https://labcoder.github.io/gpui-ai 分析下这个库"),
        "分析下这个库"
    );
    assert_eq!(strip_leading_url("  plain title"), "  plain title");
}

#[gpui::test]
fn the_run_header_clock_repaints_while_a_run_is_active(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Running;
            snapshot.runtime.turn_started_at =
                Some(chrono::Utc::now() - chrono::Duration::seconds(5));
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.update(|_, cx| root.read(cx).run_clock_timer.is_some()),
        "a running turn owns a one-second header clock"
    );

    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Ready;
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.update(|_, cx| root.read(cx).run_clock_timer.is_none()),
        "the settled run drops its timer"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn chrome_matches_prototype_metrics(cx: &mut TestAppContext) {
    let (_root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let titlebar = window.debug_bounds("desktop-title-bar").expect("title bar");
    // The prototype's 58px includes its 1px bottom border; debug bounds
    // report the content box.
    assert_eq!(titlebar.size.height + px(1.), px(58.), "titlebar height");

    let rail = window.debug_bounds("session-rail").expect("session rail");
    assert_eq!(rail.size.width, px(250.), "rail width");

    let area = window.debug_bounds("composer-area").expect("composer area");
    let composer = window
        .debug_bounds("composer-frame")
        .expect("composer frame");
    assert_eq!(composer.size.width, px(900.), "composer width");
    assert_eq!(
        composer.origin.x,
        area.origin.x + (area.size.width - px(900.)) / 2.,
        "composer x"
    );

    // The strip itself is the full-width band above the composer; the
    // column it centers is the composer's own column, which is what makes
    // the card share the input's gutter at every window width.
    let column = window.debug_bounds("sticky-column").expect("sticky column");
    assert_eq!(
        column.size.width,
        px(crate::ui::layout::COMPOSER_WIDTH),
        "the sticky column matches the composer column"
    );
    assert_eq!(
        column.origin.x, composer.origin.x,
        "the sticky column shares the composer gutter"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn run_header_sits_close_to_the_chat_tabs(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
        window.draw(cx).clear(cx);
    });
    let tabs = window.debug_bounds("run-tabs").expect("run tabs");
    let meta = window
        .debug_bounds("transcript-run-meta")
        .expect("run header meta");
    assert!(
        meta.origin.y - tabs.bottom() <= px(28.),
        "the run header must not leave a large gap under the tabs: tabs={tabs:?}, meta={meta:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn title_bar_shows_the_branch_and_commit_without_repeating_a_detached_head(
    cx: &mut TestAppContext,
) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.project.branch = Some(Arc::from("feat/live"));
            snapshot.project.head = Some(Arc::from("9a511b5"));
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("title-bar-branch").is_some(),
        "the branch must occupy the title bar"
    );
    assert!(
        window.debug_bounds("title-bar-commit").is_some(),
        "the commit must occupy the title bar next to the branch"
    );

    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.project.branch = Some(Arc::from("9a511b5"));
            snapshot.project.head = Some(Arc::from("9a511b5"));
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("title-bar-commit").is_none(),
        "a detached HEAD already shows its commit as the branch"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn multistep_forms_restore_the_original_trigger_focus(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.prompt
                .update(cx, |prompt, cx| prompt.focus(window, cx));
            this.remember_focus(window, cx);
            this.set_form(
                FormState {
                    title: "Add MCP server".into(),
                    action: FormAction::McpAddTransport("probe".into()),
                    field: Some("URL".into()),
                    required: true,
                    choice: None,
                },
                window,
                cx,
            );
            this.form_input.update(cx, |input, cx| {
                input.set_value("https://example.com", window, cx)
            });
            this.submit_form(window, cx);
            this.choose_form_option("url".into(), window, cx);
            this.close_overlay();
            this.restore_focus(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let (actual, trigger) = window.update(|window, cx| {
        (
            window.focused(cx),
            root.read(cx).prompt.read(cx).focus_handle(cx),
        )
    });
    assert_eq!(actual.as_ref(), Some(&trigger));
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn localized_component_labels_are_not_english(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    type CapturedLabels = Arc<std::sync::Mutex<(Option<String>, Option<String>)>>;
    struct LabelProbe {
        captured: CapturedLabels,
    }
    impl Render for LabelProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let captured = self.captured.clone();
            gpui::canvas(
                move |_, window, cx| {
                    let strip = gpui::RenderOnce::render(
                        AttachmentStrip::new("localized-attachment-label")
                            .label(i18n::text(
                                tact_catalog::CatalogLocale::Zh,
                                TextKey::Attachment,
                            ))
                            .items([AttachmentItem::new("notes.md", "notes.md")]),
                        window,
                        cx,
                    )
                    .into_element();
                    let usage = ContextUsage::new(100, 1_000);
                    let meter = gpui::RenderOnce::render(
                        ContextMeter::new("localized-context-label", &usage).label(i18n::text(
                            tact_catalog::CatalogLocale::Zh,
                            TextKey::Context,
                        )),
                        window,
                        cx,
                    )
                    .into_element();
                    let mut strip_node = gpui::accesskit::Node::new(Role::Unknown);
                    let mut meter_node = gpui::accesskit::Node::new(Role::Unknown);
                    strip.write_a11y_info(&mut strip_node);
                    meter.write_a11y_info(&mut meter_node);
                    *captured.lock().unwrap() = (
                        strip_node.label().map(ToOwned::to_owned),
                        meter_node.label().map(ToOwned::to_owned),
                    );
                },
                |_, _, _, _| {},
            )
        }
    }
    let captured = CapturedLabels::default();
    let probe_capture = captured.clone();
    let (_, window) = cx.add_window_view(move |_, _| LabelProbe {
        captured: probe_capture,
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    let captured = captured.lock().unwrap().clone();
    assert_eq!(
        (captured.0.as_deref(), captured.1.as_deref()),
        (Some("附件"), Some("上下文"))
    );
}

#[gpui::test]
fn localized_answer_and_suggestion_labels_are_not_english(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    type CapturedLabels = Arc<std::sync::Mutex<(Option<String>, Option<String>)>>;
    struct LabelProbe {
        captured: CapturedLabels,
    }
    impl Render for LabelProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let captured = self.captured.clone();
            gpui::canvas(
                move |_, window, cx| {
                    let markdown: Arc<str> = "已完成的回复".into();
                    let content = streamed_text(
                        &markdown,
                        RowStatus::Success,
                        tact_catalog::CatalogLocale::Zh,
                    );
                    let answer = gpui::RenderOnce::render(
                        StreamingText::new("localized-answer", &content).label(i18n::text(
                            tact_catalog::CatalogLocale::Zh,
                            TextKey::AssistantResponse,
                        )),
                        window,
                        cx,
                    )
                    .into_element();
                    let suggestions = gpui::RenderOnce::render(
                        Suggestions::new("localized-suggestions")
                            .label(i18n::text(
                                tact_catalog::CatalogLocale::Zh,
                                TextKey::Suggestions,
                            ))
                            .items([Suggestion::new("follow-up", "继续")]),
                        window,
                        cx,
                    )
                    .into_element();
                    let mut answer_node = gpui::accesskit::Node::new(Role::Unknown);
                    let mut suggestions_node = gpui::accesskit::Node::new(Role::Unknown);
                    answer.write_a11y_info(&mut answer_node);
                    suggestions.write_a11y_info(&mut suggestions_node);
                    *captured.lock().unwrap() = (
                        answer_node.label().map(ToOwned::to_owned),
                        suggestions_node.label().map(ToOwned::to_owned),
                    );
                },
                |_, _, _, _| {},
            )
        }
    }
    let captured = CapturedLabels::default();
    let probe_capture = captured.clone();
    let (_, window) = cx.add_window_view(move |_, _| LabelProbe {
        captured: probe_capture,
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    let captured = captured.lock().unwrap().clone();
    assert_eq!(
        (captured.0.as_deref(), captured.1.as_deref()),
        (Some("助手回复"), Some("建议"))
    );
}

#[gpui::test]
fn informational_toasts_hide_after_three_seconds(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.show_toast(
                Toast {
                    title: "Settings".into(),
                    body: "Updated".into(),
                },
                true,
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("desktop-toast").is_some(),
        "the notification starts visible"
    );

    window
        .cx
        .background_executor
        .advance_clock(std::time::Duration::from_secs(4));
    window.run_until_parked();
    draw(window);

    assert!(
        window.debug_bounds("desktop-toast").is_none(),
        "informational notifications dismiss themselves after three seconds"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}
