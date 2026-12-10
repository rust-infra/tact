use super::*;

#[test]
fn hook_context_preview_keeps_a_title_and_two_plain_lines() {
    let markdown = "# **Auto Memory — session context**\n\n\
                    The fenced block below is reference data.\n\n\
                    ## Recent sessions (5)\n\
                    - Codex checkpoint: tool lifecycle";
    let title = hook_context_title(markdown, "plugin auto-memory-tact");
    let summary = hook_context_summary(markdown, &title);
    assert_eq!(title, "Auto Memory — session context");
    assert!(summary.contains("reference data"));
    assert!(summary.contains("Codex checkpoint"));
    assert!(!summary.contains("**"));
    assert!(!summary.contains("##"));
}

#[gpui::test]
fn plugin_context_card_stays_compact_and_opens_the_reader(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(1800.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            snapshot.session.phase = SessionPhase::Running;
            this.snapshot = Arc::new(snapshot);
            this.transcript_cache
                .mark_all_dirty(&this.snapshot.transcript);
            let count = this.snapshot.transcript.len();
            this.scroller.update(cx, |state, cx| {
                state.reset(count, cx);
                state.scroll_to_item(1, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let card = window
        .debug_bounds("transcript-row-hook-context-1")
        .expect("plugin context card");
    assert!(
        card.size.height <= px(80.),
        "plugin context should stay compact: {card:?}"
    );
    window.simulate_click(card.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    let reader = window.update(|_, cx| {
        let Overlay::Reader(reader) = root.read(cx).overlay.as_ref()? else {
            return None;
        };
        Some((reader.title.to_string(), reader.markdown.to_string()))
    });
    let (title, markdown) = reader.expect("plugin context reader");
    assert!(title.contains("plugin auto-memory-tact"));
    assert!(markdown.contains("No active tasks"));
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn extension_subcommands_open_their_manager(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let cases = [
        (BuiltinCommand::Mcp, ExtensionsTab::Mcp),
        (BuiltinCommand::Plugin, ExtensionsTab::Plugins),
        (BuiltinCommand::Skill, ExtensionsTab::Skills),
    ];
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.project.id = Some(ProjectId("extension-project".into()));
            snapshot.session.id = Some(SessionId("extension-session".into()));
            this.snapshot = Arc::new(snapshot);
            for (root, expected) in cases {
                this.close_overlay();
                this.execute_command(
                    CommandId::BuiltinPath {
                        root,
                        path: vec![root.name(), "list"],
                    },
                    CommandArguments::default(),
                    window,
                    cx,
                );
                assert!(
                    matches!(
                        this.overlay,
                        Some(Overlay::Extensions(tab)) if tab == expected
                    ),
                    "{root:?} subcommand did not open its manager"
                );
            }
            this.close_overlay();
            this.execute_command(
                CommandId::BuiltinPath {
                    root: BuiltinCommand::Hooks,
                    path: vec!["hooks", "list"],
                },
                CommandArguments::default(),
                window,
                cx,
            );
            assert!(
                matches!(this.overlay, Some(Overlay::Hooks)),
                "hooks subcommand did not open the hooks sheet"
            );
        });
    });
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn extension_manage_search_filters_visible_rows(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.surface = Some(SurfaceSnapshot::McpServers(vec![
                tact_protocol::McpServerSnapshot {
                    name: "filesystem".into(),
                    transport: "stdio".into(),
                    source: "test".into(),
                    status: tact_desktop_core::McpServerStatusSnapshot::NotConnected,
                },
                tact_protocol::McpServerSnapshot {
                    name: "github".into(),
                    transport: "http".into(),
                    source: "test".into(),
                    status: tact_desktop_core::McpServerStatusSnapshot::NotConnected,
                },
            ]));
            this.snapshot = Arc::new(snapshot);
            this.open_overlay(Overlay::Extensions(ExtensionsTab::Mcp));
            this.extension_manage = true;
            // Opening resets the popover filter, so a test that wants a
            // filtered manager must type into it after it opens.
            this.extension_query = "filesystem".into();
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let count = window.update(|_, cx| {
        root.read(cx)
            .extensions_table
            .read(cx)
            .filters()
            .iter()
            .find(|filter| filter.id() == "mcp")
            .expect("MCP filter")
            .count()
    });
    assert_eq!(count, 1);
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn extensions_overlays_match_prototype_sizes(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| {
        root.update(cx, |this, _cx| {
            this.open_overlay(Overlay::Extensions(ExtensionsTab::Mcp));
            this.extension_manage = false;
        });
        window.draw(cx).clear(cx);
    });
    let popover = window
        .debug_bounds("extensions-overlay")
        .expect("extensions popover");
    assert_eq!(popover.size.width, px(520.), "popover width");

    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.extension_manage = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let manager = window
        .debug_bounds("extensions-overlay")
        .expect("extensions manager");
    assert_eq!(manager.size.width, px(780.), "manager width");
    assert!(
        (px(320.)..=px(620.)).contains(&manager.size.height),
        "manager height {:?}",
        manager.size.height
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn extensions_popover_is_centered_in_the_window(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|_, cx| cx.set_reduce_motion(true));
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| {
        root.update(cx, |this, _cx| {
            this.open_overlay(Overlay::Extensions(ExtensionsTab::Skills));
            this.extension_manage = false;
        });
        window.draw(cx).clear(cx);
    });
    let popover = window
        .debug_bounds("extensions-overlay")
        .expect("extensions popover");
    let viewport = window.update(|window, _| window.viewport_size());
    let expected_x = (f32::from(viewport.width) - f32::from(popover.size.width)) / 2.0;
    let expected_y = (f32::from(viewport.height) - f32::from(popover.size.height)) / 2.0;
    assert!(
        (f32::from(popover.origin.x) - expected_x).abs() <= 1.0,
        "popover x {} must center at {expected_x}",
        f32::from(popover.origin.x)
    );
    assert!(
        (f32::from(popover.origin.y) - expected_y).abs() <= 1.0,
        "popover y {} must center at {expected_y}",
        f32::from(popover.origin.y)
    );

    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.extension_manage = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let manager = window
        .debug_bounds("extensions-overlay")
        .expect("extensions manager");
    let expected_x = (f32::from(viewport.width) - f32::from(manager.size.width)) / 2.0;
    let expected_y = (f32::from(viewport.height) - f32::from(manager.size.height)) / 2.0;
    assert!(
        (f32::from(manager.origin.x) - expected_x).abs() <= 1.0,
        "manager x {} must center at {expected_x}",
        f32::from(manager.origin.x)
    );
    assert!(
        (f32::from(manager.origin.y) - expected_y).abs() <= 1.0,
        "manager y {} must center at {expected_y}",
        f32::from(manager.origin.y)
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn pressing_enter_on_a_searched_skill_inserts_it_into_the_composer(cx: &mut TestAppContext) {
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
            root.extension_manage = false;
            root.extension_query = "rust".into();
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.extension_search.update(cx, |input, cx| {
                input.set_value("rust", window, cx);
                input.focus(window, cx);
            });
        });
    });

    window.simulate_keystrokes("enter");

    let (draft, overlay) = window.update(|_, cx| {
        let root = root.read(cx);
        (
            root.prompt.read(cx).draft(cx).to_string(),
            root.overlay.is_some(),
        )
    });
    assert_eq!(draft, "/skill rust-skills ");
    assert!(!overlay, "inserting a skill closes the extensions popover");

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn popover_search_enter_with_no_query_does_not_insert_a_skill(cx: &mut TestAppContext) {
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
            root.extension_manage = false;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.extension_search
                .update(cx, |input, cx| input.focus(window, cx));
        });
    });

    window.simulate_keystrokes("enter");

    let (draft, overlay) = window.update(|_, cx| {
        let root = root.read(cx);
        (
            root.prompt.read(cx).draft(cx).to_string(),
            root.overlay.is_some(),
        )
    });
    assert_eq!(draft, "", "an empty search must not insert a skill");
    assert!(overlay, "an empty search Enter keeps the popover open");

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn enter_inserts_only_a_skill_the_list_shows(cx: &mut TestAppContext) {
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
            root.extension_manage = false;
            root.extension_query = "guidelines".into();
            root.extension_search.update(cx, |input, cx| {
                input.set_value("guidelines", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    assert!(
        window.debug_bounds("skill-row-rust-skills").is_some(),
        "a description match must still render its row"
    );

    window.simulate_keystrokes("enter");
    window.run_until_parked();
    let draft = window.update(|_, cx| root.read(cx).prompt.read(cx).draft(cx).to_string());
    assert_eq!(draft, "/skill rust-skills ");

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn inserting_a_skill_never_toggles_it(cx: &mut TestAppContext) {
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
            root.extension_manage = false;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    let row = window
        .debug_bounds("skill-row-rust-skills")
        .expect("skill row");
    window.simulate_click(row.center(), gpui::Modifiers::default());
    window.run_until_parked();

    let (draft, enabled) = window.update(|_, cx| {
        let root = root.read(cx);
        (
            root.prompt.read(cx).draft(cx).to_string(),
            root.snapshot
                .extensions
                .snapshot
                .skills
                .first()
                .map(|skill| skill.enabled)
                .unwrap_or(false),
        )
    });
    assert_eq!(draft, "/skill rust-skills ");
    assert!(enabled, "inserting a skill must not disable it");

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn popover_skills_sort_alphabetically_without_a_query(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            let mut snapshot = (*root.snapshot).clone();
            snapshot.extensions.snapshot.skills = ["zeta", "alpha"]
                .into_iter()
                .map(|name| tact_host::SkillSnapshot {
                    name: name.into(),
                    description: format!("{name} description"),
                    enabled: true,
                    path: format!("/skills/{name}/SKILL.md"),
                })
                .collect();
            root.snapshot = Arc::new(snapshot);
            root.open_overlay(Overlay::Extensions(ExtensionsTab::Skills));
            root.extension_manage = false;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    let alpha = window
        .debug_bounds("skill-row-alpha")
        .expect("alpha skill row");
    let zeta = window
        .debug_bounds("skill-row-zeta")
        .expect("zeta skill row");
    assert!(
        alpha.origin.y < zeta.origin.y,
        "alpha {alpha:?} must render before zeta {zeta:?}"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn clicking_a_skill_row_inserts_it_into_the_composer(cx: &mut TestAppContext) {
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
            root.extension_manage = false;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    let row = window
        .debug_bounds("skill-row-rust-skills")
        .expect("skill row");
    window.simulate_click(row.center(), gpui::Modifiers::default());
    window.run_until_parked();

    let (draft, overlay) = window.update(|_, cx| {
        let root = root.read(cx);
        (
            root.prompt.read(cx).draft(cx).to_string(),
            root.overlay.is_some(),
        )
    });
    assert_eq!(draft, "/skill rust-skills ");
    assert!(!overlay, "inserting a skill closes the extensions popover");

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn manager_skill_activation_toggles_instead_of_inserting(cx: &mut TestAppContext) {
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
            root.extension_manage = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    let action = window
        .debug_bounds("filter-table-open-skill|toggle|rust-skills")
        .expect("skill toggle action");
    window.simulate_click(action.center(), gpui::Modifiers::default());
    window.run_until_parked();

    let (draft, overlay, manage) = window.update(|_, cx| {
        let root = root.read(cx);
        (
            root.prompt.read(cx).draft(cx).to_string(),
            root.overlay.is_some(),
            root.extension_manage,
        )
    });
    assert_eq!(draft, "", "the manager must not insert a skill");
    assert!(overlay, "the manager must stay open");
    assert!(manage, "the manager must stay in manager mode");

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn popover_skill_toggle_does_not_insert(cx: &mut TestAppContext) {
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
            root.extension_manage = false;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    let toggle = window
        .debug_bounds("skill-toggle-rust-skills")
        .expect("skill toggle");
    window.simulate_click(toggle.center(), gpui::Modifiers::default());
    window.run_until_parked();

    let (draft, overlay) = window.update(|_, cx| {
        let root = root.read(cx);
        (
            root.prompt.read(cx).draft(cx).to_string(),
            root.overlay.is_some(),
        )
    });
    assert_eq!(draft, "", "the inline toggle must not insert the skill");
    assert!(overlay, "toggling keeps the popover open");

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn popover_skill_toggle_stays_inside_the_popover_with_a_long_description(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            let mut snapshot = (*root.snapshot).clone();
            snapshot.extensions.snapshot.skills = vec![tact_host::SkillSnapshot {
                name: "rust-skills".into(),
                description:
                    "Comprehensive Rust coding guidelines with a deliberately long tail that used to push the inline toggle out of the popover"
                        .into(),
                enabled: true,
                path: "/skills/rust-skills/SKILL.md".into(),
            }];
            root.snapshot = Arc::new(snapshot);
            root.open_overlay(Overlay::Extensions(ExtensionsTab::Skills));
            root.extension_manage = false;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    let popover = window
        .debug_bounds("extensions-overlay")
        .expect("extensions popover");
    let toggle = window
        .debug_bounds("skill-toggle-rust-skills")
        .expect("skill toggle");
    assert!(
        toggle.origin.x + toggle.size.width <= popover.origin.x + popover.size.width,
        "skill toggle {:?} must stay inside popover {:?}",
        toggle,
        popover
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn hook_sources_with_pending_items_stay_untrusted() {
    use tact_desktop_core::HookItemSnapshot;
    let item = |source: &str, command: &str| HookItemSnapshot {
        source: source.to_string(),
        event: "post_tool".into(),
        matcher: None,
        command: command.to_string(),
    };
    let trusted = [item("a", "fmt")];
    let pending = [item("a", "check"), item("b", "notify")];
    let sources = group_hook_sources(&trusted, &pending);
    let a = sources
        .iter()
        .find(|(source, _, _)| source == "a")
        .expect("source a");
    assert!(!a.2, "a source with a pending hook must stay untrusted");
    let b = sources
        .iter()
        .find(|(source, _, _)| source == "b")
        .expect("source b");
    assert!(!b.2);
}

#[test]
fn process_summary_counts_commands_files_and_skills() {
    let group = ProcessGroup {
        first_index: 0,
        end_index: 4,
        first_row: RowId::new(0),
        first_ordinal: 0,
        commands: 25,
        files_read: 12,
        files_changed: 0,
        skills: 1,
        other_tools: 0,
        thoughts: 3,
        active: false,
    };
    assert_eq!(
        process_summary_text(&group, tact_catalog::CatalogLocale::En),
        "3 thoughts, ran 25 commands, read 12 files, ran 1 skill"
    );
    assert_eq!(
        process_summary_text(&group, tact_catalog::CatalogLocale::Zh),
        "3 段思考，运行了 25 条命令，读取了 12 个文件，运行了 1 个 skill"
    );
    let mut without_thoughts = group.clone();
    without_thoughts.thoughts = 0;
    assert_eq!(
        process_summary_text(&without_thoughts, tact_catalog::CatalogLocale::En),
        "Ran 25 commands, read 12 files, ran 1 skill"
    );
    assert_eq!(
        process_summary_text(&without_thoughts, tact_catalog::CatalogLocale::Zh),
        "运行了 25 条命令，读取了 12 个文件，运行了 1 个 skill"
    );
}

#[gpui::test]
fn hooks_list_scrolls_past_its_cap(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.surface = Some(SurfaceSnapshot::Hooks(tact_desktop_core::HookSnapshot {
                trusted: (0..30)
                    .map(|index| tact_desktop_core::HookItemSnapshot {
                        source: format!("source-{index:02}"),
                        event: "post_tool".into(),
                        matcher: None,
                        command: format!("hook {index}"),
                    })
                    .collect(),
                pending: Vec::new(),
            }));
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.open_overlay(Overlay::Hooks);
            cx.notify();
        });
    });
    draw(window);
    let at = window
        .debug_bounds("hook-source-source-00")
        .expect("first hook row renders")
        .center();
    assert_scrolls_past_cap(window, at, "hook-source-source-00", "hook-source-source-29");
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}
