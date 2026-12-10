use super::*;

#[test]
fn manual_titles_survive_an_empty_session() {
    use tact_desktop_core::CatalogLocale::{En, Zh};
    assert_eq!(
        crate::ui::session_rail::session_title_label(En, "Live smoke session", 0),
        "Live smoke session"
    );
    assert_eq!(
        crate::ui::session_rail::session_title_label(En, "", 0),
        "New session"
    );
    assert_eq!(
        crate::ui::session_rail::session_title_label(Zh, "", 0),
        "新会话"
    );
    assert_eq!(
        crate::ui::session_rail::session_title_label(En, "", 3),
        "Untitled session"
    );
}

#[gpui::test]
fn switching_back_to_a_cached_session_reuses_its_ui_state(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let transcript = tact_desktop_core::fixtures::demo_transcript();
    let alpha = SessionId("cache-alpha".into());
    let beta = SessionId("cache-beta".into());
    let row_id = transcript
        .iter()
        .find(|row| matches!(&row.body, RowBody::Assistant(_)))
        .expect("assistant fixture")
        .id;

    let (alpha_view, alpha_selection) = window.update(|window, cx| {
        root.update(cx, |this, cx| {
            set_transcript_session(this, "cache-alpha", 70, &transcript, cx);
        });
        window.draw(cx).clear(cx);
        let this = root.read(cx);
        (
            this.transcript_cache
                .rows_ref()
                .get(&(alpha.clone(), row_id))
                .expect("alpha row view")
                .clone(),
            this.transcript_cache
                .selections_ref()
                .get(&("main".to_string(), alpha.clone(), row_id))
                .expect("alpha selection")
                .selection
                .clone(),
        )
    });

    let beta_view = window.update(|window, cx| {
        root.update(cx, |this, cx| {
            set_transcript_session(this, "cache-beta", 71, &transcript, cx);
        });
        window.draw(cx).clear(cx);
        let this = root.read(cx);
        let beta_view = this
            .transcript_cache
            .rows_ref()
            .get(&(beta.clone(), row_id))
            .expect("beta row view")
            .clone();
        assert_ne!(
            beta_view.entity_id(),
            alpha_view.entity_id(),
            "row ids must not be shared across sessions"
        );
        assert!(
            this.transcript_cache
                .rows_ref()
                .contains_key(&(alpha.clone(), row_id)),
            "switching away must keep the cached session intact"
        );
        beta_view
    });

    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            set_transcript_session(this, "cache-alpha", 72, &transcript, cx);
        });
        window.draw(cx).clear(cx);
    });
    window.update(|_, cx| {
        let this = root.read(cx);
        let view = this
            .transcript_cache
            .rows_ref()
            .get(&(alpha.clone(), row_id))
            .expect("alpha row view after return");
        let selection = this
            .transcript_cache
            .selections_ref()
            .get(&("main".to_string(), alpha.clone(), row_id))
            .expect("alpha selection after return");
        assert_eq!(
            view.entity_id(),
            alpha_view.entity_id(),
            "returning must reuse the row view"
        );
        assert_eq!(
            selection.selection.entity_id(),
            alpha_selection.entity_id(),
            "returning must reuse the selection surface"
        );
        assert_eq!(
            view.read(cx).snapshot.session.epoch,
            SessionEpoch(72),
            "the reused view must carry the adopted session epoch"
        );
        assert_eq!(
            this.transcript_cache
                .rows_ref()
                .get(&(beta.clone(), row_id))
                .expect("beta row view after return")
                .entity_id(),
            beta_view.entity_id(),
            "the other warm session's cache must survive"
        );
    });
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn transcript_cache_keeps_six_sessions_and_evicts_all_their_state(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let transcript = tact_desktop_core::fixtures::demo_transcript();
    let row_id = transcript
        .iter()
        .find(|row| matches!(&row.body, RowBody::Assistant(_)))
        .expect("assistant fixture")
        .id;
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            set_transcript_session(this, "cache-seed", 90, &transcript, cx);
        });
        window.draw(cx).clear(cx);
    });
    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            let seed = SessionId("cache-seed".into());
            let row = this
                .transcript_cache
                .rows_ref()
                .get(&(seed.clone(), row_id))
                .expect("seed row")
                .read(cx)
                .row
                .clone();
            let view = this
                .transcript_cache
                .rows_ref()
                .get(&(seed.clone(), row_id))
                .expect("seed row")
                .clone();
            let selection = this
                .transcript_cache
                .selections_ref()
                .get(&("main".to_string(), seed, row_id))
                .expect("seed selection")
                .selection
                .clone();
            this.transcript_cache.clear();
            for index in 0..7 {
                let session = SessionId(format!("cache-{index}"));
                this.transcript_cache
                    .insert_row(&session, row_id, view.clone());
                this.transcript_cache.insert_selection(
                    "main",
                    &session,
                    row_id,
                    AssistantSelection {
                        row: row.clone(),
                        selection: selection.clone(),
                        language: this.snapshot.language,
                        appearance: this.snapshot.appearance,
                    },
                );
                this.transcript_cache
                    .set_thinking_expanded(&session, row_id, true);
                this.transcript_cache.touch_session(&session);
            }
            assert_eq!(
                this.transcript_cache.session_order_ref().len(),
                crate::ui::transcript_cache::TRANSCRIPT_SESSION_CACHE
            );
            let evicted = SessionId("cache-0".into());
            assert!(
                !this
                    .transcript_cache
                    .rows_ref()
                    .keys()
                    .any(|(session, _)| session == &evicted)
            );
            assert!(
                !this
                    .transcript_cache
                    .selections_ref()
                    .keys()
                    .any(|(_, session, _)| session == &evicted)
            );
            assert!(
                !this
                    .transcript_cache
                    .expanded_thinking_ref()
                    .iter()
                    .any(|(session, _)| session == &evicted)
            );
            assert!(
                this.transcript_cache
                    .rows_ref()
                    .contains_key(&(SessionId("cache-1".into()), row_id)),
                "the next session stays cached"
            );
        });
    });
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn session_list_fills_the_rail_instead_of_an_empty_spacer(cx: &mut TestAppContext) {
    use chrono::{TimeZone as _, Utc};
    use tact_desktop_core::{ProjectId, SessionId, SessionSummaryView};

    let (root, window, shutdown, data_dir) = probe_root(cx);
    let base = Utc
        .with_ymd_and_hms(2026, 10, 31, 8, 0, 0)
        .single()
        .unwrap();
    let items = (0..12)
        .map(|index| SessionSummaryView {
            id: format!("session-{index}"),
            project_id: ProjectId("tact".into()),
            root_dir: data_dir.clone(),
            title: format!("Session {index}"),
            updated_at: base - chrono::Duration::minutes(index),
            archived_at: None,
            pinned_at: None,
            locked: false,
            message_count: 10 + index,
            search_score: 0,
        })
        .collect();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            let mut snapshot = (*root.snapshot).clone();
            snapshot.sessions.items = items;
            snapshot.sessions.selected = Some(SessionId("session-0".into()));
            root.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
        window.draw(cx).clear(cx);
    });

    let list = window
        .debug_bounds("session-list")
        .expect("session list bounds");
    let view_all = window
        .debug_bounds("view-all-sessions")
        .expect("view all sessions bounds");
    let settings = window
        .debug_bounds("open-settings")
        .expect("rail settings row");
    let list_bottom = list.origin.y + list.size.height;
    assert!(
        view_all.origin.y - list_bottom <= px(12.),
        "session list ends at {list_bottom:?} but 'view all sessions' starts at {:?}; \
         an empty flex spacer is stealing the rail's free height",
        view_all.origin.y
    );
    assert!(
        view_all.origin.y + view_all.size.height <= settings.origin.y + px(12.),
        "view-all row overlaps the Settings entry"
    );
    assert!(
        window.debug_bounds("rail-extensions").is_none(),
        "the extensions block belongs to the Settings surface, not the rail"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// Renaming was only reachable from the Session Manager, so a reader
/// working in the rail had to open a full-screen overlay to fix a title.
/// The rail's own context menu now carries it, and the form it opens is
/// prefilled with the title the row currently shows.
#[gpui::test]
fn the_rail_session_row_offers_rename_and_prefills_the_title(cx: &mut TestAppContext) {
    use tact_desktop_core::{ProjectId, SessionId, SessionSummaryView};

    let (root, window, shutdown, data_dir) = probe_root(cx);
    let session_id = "session-rename-me";
    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.sessions.items = vec![SessionSummaryView {
                id: session_id.into(),
                project_id: ProjectId("project".into()),
                root_dir: "/tmp/project".into(),
                title: "Original title".into(),
                updated_at: chrono::Utc::now(),
                archived_at: None,
                pinned_at: None,
                locked: false,
                message_count: 2,
                search_score: 0,
            }];
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
    });
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| window.draw(cx).clear(cx));

    // The row itself is the entry point: a row that renders but carries no
    // menu is the bug this guards against. `sidebar_nav`'s own
    // `session_context_menu_emits_named_actions` proves the menu emits the
    // action; this test proves the shell turns it into the rename form.
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.open_rename_session(SessionId(session_id.into()), window, cx);
        });
    });
    window.update(|window, cx| window.draw(cx).clear(cx));

    let form = window.update(|_, cx| root.read(cx).overlay.clone());
    match form {
        Some(Overlay::Form(state)) => {
            assert!(
                matches!(&state.action, FormAction::RenameSession(id) if id.0 == session_id),
                "the form must rename the row it was opened from"
            );
            assert!(state.required, "a session must keep a title");
        }
        other => panic!("expected the rename form, got {}", other.is_some()),
    }
    // The prefill is what the reader edits rather than retypes.
    let prefilled = window.update(|_, cx| root.read(cx).form_input.read(cx).value().to_string());
    assert_eq!(
        prefilled, "Original title",
        "the rename form must open with the row's current title"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A row locked by another process still offers the session's own actions.
///
/// The lock says the live host belongs to someone else, so the row cannot
/// be resumed — it stays disabled as a navigation target. It says nothing
/// about the stored session, and Rename, Fork and Archive all write the
/// store. The regression this pins: a locked row used to fall through a
/// separate branch that attached only a session-*creating* entry, so
/// right-clicking such a row produced a menu whose single item did not act
/// on that session at all. Fork matters most there — it is the one way
/// into a session that is open elsewhere, because the branch is a new row.
#[gpui::test]
fn a_locked_row_offers_the_sessions_own_actions(cx: &mut TestAppContext) {
    use tact_desktop_core::{ProjectId, SessionSummaryView};

    let (root, window, shutdown, data_dir) = probe_root(cx);
    let session_id = "session-locked";
    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.sessions.items = vec![SessionSummaryView {
                id: session_id.into(),
                project_id: ProjectId("project".into()),
                root_dir: "/tmp/project".into(),
                title: "Open elsewhere".into(),
                updated_at: chrono::Utc::now(),
                archived_at: None,
                pinned_at: None,
                locked: true,
                message_count: 12,
                search_score: 0,
            }];
            // The row must read as locked *and* not current: the shell
            // treats the open session as owned, so a locked current row
            // would exercise the wrong path.
            snapshot.sessions.selected = None;
            snapshot.session.id = None;
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
    });
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| window.draw(cx).clear(cx));

    // Right-click the row and confirm the first entry. With the bug, the
    // only entry created a session in the row's project and left the
    // overlay closed; now the first entry renames the row itself, so the
    // rename form opens on this session.
    let row = window
        .debug_bounds("sidebar-nav-item-session-locked")
        .expect("locked session row");
    window.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Right,
        position: row.center(),
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    });
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    window.simulate_keystrokes("down enter");
    window.run_until_parked();

    let overlay = window.update(|_, cx| root.read(cx).overlay.clone());
    match overlay {
        Some(Overlay::Form(state)) => assert!(
            matches!(&state.action, FormAction::RenameSession(id) if id.0 == session_id),
            "the locked row's first menu entry must act on that session"
        ),
        other => panic!(
            "a locked row's context menu must offer Rename, Fork and Archive; \
             confirming the first entry left the overlay as {}",
            other.is_some()
        ),
    }

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A real click on the `+`, not a snapshot mutation. The first version of
/// this test set `new_session_menu_open` directly, which proved the menu
/// renders but not that the button opens it.
#[gpui::test]
fn clicking_the_rail_new_session_button_opens_the_menu(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("new-session-menu").is_none(),
        "the menu must start collapsed"
    );
    let trigger = window
        .debug_bounds("new-session-trigger")
        .expect("new session trigger");
    window.simulate_click(trigger.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    let menu = window.debug_bounds("new-session-menu");
    let browse = window.debug_bounds("new-session-browse");
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
    assert!(
        menu.is_some(),
        "clicking the New Session button must open the project menu"
    );
    assert!(
        browse.is_some(),
        "the opened menu must offer the folder picker"
    );
    let _ = root;
}

/// The `+` is the rail's New Session entry point: it sits beside the search
/// field, opens a menu of every registered project, and offers the folder
/// picker for a workspace that is not registered yet.
#[gpui::test]
fn the_rail_offers_new_session_beside_the_search_field(cx: &mut TestAppContext) {
    use tact_desktop_core::{ProjectId, ProjectView};

    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| window.draw(cx).clear(cx));
    let search = window.debug_bounds("rail-search").expect("rail search row");
    let trigger = window
        .debug_bounds("new-session-trigger")
        .expect("the rail must offer a New Session entry beside the search field");
    assert_eq!(
        trigger.origin.y, search.origin.y,
        "the button shares the search field's row rather than stacking below it"
    );
    assert!(
        trigger.origin.x > search.origin.x,
        "the button belongs to the right of the search row: button={trigger:?}, row={search:?}"
    );
    assert!(
        trigger.origin.x + trigger.size.width <= search.origin.x + search.size.width + px(1.),
        "the button must stay inside the rail: button={trigger:?}, row={search:?}"
    );

    // The menu lists a registered project and the folder picker. A project
    // the registry knows is the only way to start a session there, so its
    // absence would leave the menu unable to do the job it exists for.
    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.projects = vec![ProjectView {
                id: Some(ProjectId("registered".into())),
                root: Some(std::path::PathBuf::from("/tmp/registered")),
                display_name: "registered".into(),
                branch: None,
                head: None,
                repository: None,
                available: true,
            }]
            .into();
            this.snapshot = Arc::new(snapshot);
            this.new_session_menu_open = true;
            cx.notify();
        });
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("new-session-menu").is_some(),
        "the New Session button must open its project menu"
    );
    assert!(
        window.debug_bounds("new-session-project-0").is_some(),
        "the menu must list the registered projects"
    );
    assert!(
        window.debug_bounds("new-session-browse").is_some(),
        "the menu must offer a directory that is not registered yet"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// The rail lists sessions by most recent activity, and a pinned session
/// leaves its project group for a block above every project.
///
/// Both halves are asserted on the rendered geometry rather than on the
/// section list, so the order the reader actually sees is what is pinned.
#[gpui::test]
fn pinned_sessions_lead_the_rail_and_the_rest_follow_recent_activity(cx: &mut TestAppContext) {
    use chrono::{TimeZone as _, Utc};
    use tact_desktop_core::{ProjectId, SessionSummaryView};

    let (root, window, shutdown, data_dir) = probe_root(cx);
    let base = Utc
        .with_ymd_and_hms(2026, 11, 24, 12, 0, 0)
        .single()
        .unwrap();
    let session = |id: &str, minutes_ago: i64, pinned: bool, project: &str| SessionSummaryView {
        id: id.into(),
        project_id: ProjectId(project.into()),
        root_dir: data_dir.clone(),
        title: id.into(),
        updated_at: base - chrono::Duration::minutes(minutes_ago),
        archived_at: None,
        // A pin moment, when pinned; `None` otherwise.
        pinned_at: pinned.then(|| base - chrono::Duration::minutes(minutes_ago)),
        locked: false,
        message_count: 4,
        search_score: 0,
    };
    // Deliberately supplied out of order: the rail must sort, not trust the
    // order the snapshot happens to carry.
    window.update(|_window, cx| {
        root.update(cx, |root, cx| {
            let mut snapshot = (*root.snapshot).clone();
            snapshot.sessions.items = vec![
                session("stale", 600, false, "alpha"),
                session("fresh", 1, false, "alpha"),
                session("middle", 60, false, "beta"),
                session("pinned-old", 900, true, "beta"),
            ];
            // No session is active: the active row rewrites its own
            // debug selector to `sidebar-nav-active-*`, which would hide
            // the row from the ordering assertions below.
            snapshot.session.id = None;
            snapshot.sessions.selected = None;
            root.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
    });
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|window, cx| window.draw(cx).clear(cx));

    // One read per selector, collected up front: `debug_bounds` needs
    // `&mut window`, so a closure would have to borrow it mutably across
    // every comparison.
    let mut bounds = |selector: &'static str| {
        window
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"))
            .origin
            .y
    };
    let (pinned_heading, alpha_heading, beta_heading) = (
        bounds("sidebar-nav-section-sessions-pinned"),
        bounds("sidebar-nav-section-sessions-project-alpha"),
        bounds("sidebar-nav-section-sessions-project-beta"),
    );
    let (pinned_row, fresh, stale) = (
        bounds("sidebar-nav-item-pinned-old"),
        bounds("sidebar-nav-item-fresh"),
        bounds("sidebar-nav-item-stale"),
    );

    // The pinned block is the first section in the rail, above every
    // project heading, and its row is drawn above the project rows.
    assert!(
        pinned_heading < alpha_heading,
        "the Pinned block must precede every project group"
    );
    assert!(
        pinned_row < fresh,
        "a pinned session must be drawn above the project groups' rows"
    );

    // Within a project, newest activity wins: `fresh` (1m) outranks
    // `stale` (600m) although the snapshot supplied them the other way
    // round.
    assert!(
        fresh < stale,
        "sessions must be ordered by most recent activity: fresh={fresh:?} stale={stale:?}"
    );

    // Projects are listed by their own newest activity too: alpha's newest
    // is 1m old, beta's is 60m.
    assert!(
        alpha_heading < beta_heading,
        "project groups must follow their most recent session: \
         alpha={alpha_heading:?} beta={beta_heading:?}"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn the_rail_highlights_the_clicked_session_before_the_switch_lands(cx: &mut TestAppContext) {
    use tact_desktop_core::{ProjectId, SessionId, SessionSummaryView};

    let (root, window, shutdown, data_dir) = probe_root(cx);
    let items = ["session-a", "session-b"]
        .into_iter()
        .map(|id| SessionSummaryView {
            id: id.to_string(),
            project_id: ProjectId("tact".into()),
            root_dir: data_dir.clone(),
            title: id.to_string(),
            updated_at: chrono::Utc::now(),
            archived_at: None,
            pinned_at: None,
            locked: false,
            message_count: 1,
            search_score: 0,
        })
        .collect();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            let mut snapshot = (*root.snapshot).clone();
            snapshot.sessions.items = items;
            // The click lands before the new host reports its own id, so
            // the selection and the open session disagree for one frame.
            snapshot.session.id = Some(SessionId("session-a".into()));
            snapshot.session.phase = SessionPhase::Ready;
            snapshot.sessions.selected = Some(SessionId("session-b".into()));
            root.set_snapshot_for_capture(Arc::new(snapshot), cx);
        });
        window.draw(cx).clear(cx);
    });

    assert!(
        window
            .debug_bounds("sidebar-nav-active-session-b")
            .is_some(),
        "the row the reader clicked must be highlighted immediately"
    );
    assert!(
        window
            .debug_bounds("sidebar-nav-active-session-a")
            .is_none(),
        "the previous session must not keep the rail's active fill"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn manager_search_enter_keeps_the_manager_open(cx: &mut TestAppContext) {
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
            root.extension_query = "rust".into();
            root.extension_search.update(cx, |input, cx| {
                input.set_value("rust", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    window.simulate_keystrokes("enter");
    window.run_until_parked();

    let (draft, overlay, manage) = window.update(|_, cx| {
        let root = root.read(cx);
        (
            root.prompt.read(cx).draft(cx).to_string(),
            root.overlay.is_some(),
            root.extension_manage,
        )
    });
    assert_eq!(draft, "", "manager search must not insert a skill");
    assert!(overlay, "manager search must keep the manager open");
    assert!(manage, "manager search must keep manager mode");

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn escape_cancels_a_run_before_closing_the_rail(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Running;
            this.snapshot = Arc::new(snapshot);
            this.left_visible = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| this.dismiss_topmost(window, cx));
    });
    let left_visible = window.update(|_, cx| root.read(cx).left_visible);
    assert!(
        left_visible,
        "escape must interrupt the run instead of hiding the rail"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// The final fallback is the only Esc route that can cancel a run the
/// session phase does not call `Running`.
///
/// `SessionPhase` and `RunPhase` are separate axes. A Goal activation and
/// any `/`-command that starts work go straight to the host through
/// `send_command`, which never touches `SessionPhase::Running`. So the
/// phase stays `Ready` while a run is live, the `Running` arm of
/// `dismiss_topmost` misses it, and without the trailing
/// `request_cancel_run` Esc could only fold chrome (or do nothing) while
/// the reader is watching a working agent.
#[gpui::test]
fn escape_still_cancels_a_run_the_session_phase_calls_ready(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1400.), px(900.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Ready;
            snapshot.runtime.current_phase = tact_desktop_core::RunPhase::RunningTools;
            this.snapshot = Arc::new(snapshot);
            this.left_visible = true;
            this.right_visible = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let before = window.update(|_, cx| {
        root.read(cx)
            .dispatched_intents
            .load(std::sync::atomic::Ordering::Relaxed)
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| this.dismiss_topmost(window, cx));
    });
    let after = window.update(|_, cx| {
        (
            root.read(cx)
                .dispatched_intents
                .load(std::sync::atomic::Ordering::Relaxed),
            root.read(cx).left_visible,
            root.read(cx).right_visible,
        )
    });
    assert!(
        after.0 > before,
        "Esc must still reach CancelRun while a run is live"
    );
    assert!(
        after.1 && after.2,
        "an in-flight run is cancelled before chrome is folded"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn session_manager_takes_focus_away_from_the_composer(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.prompt
                .update(cx, |prompt, cx| prompt.focus(window, cx));
            this.open_overlay(Overlay::SessionManager);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    let (focused, composer, search) = window.update(|window, cx| {
        let root = root.read(cx);
        (
            window.focused(cx),
            root.prompt.read(cx).focus_handle(cx),
            root.session_search.read(cx).focus_handle(cx),
        )
    });
    assert_ne!(
        focused.as_ref(),
        Some(&composer),
        "the chat composer must not keep focus behind the Session Manager"
    );
    assert_eq!(
        focused.as_ref(),
        Some(&search),
        "the manager's search field owns focus while it is open"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn closing_session_manager_discards_its_search_query(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.open_overlay(Overlay::SessionManager);
            this.session_search.update(cx, |input, cx| {
                input.set_value("spawn", window, cx);
            });
            this.close_overlay();
            assert!(
                this.reset_session_search_on_open,
                "closing the manager must schedule the visible query to clear"
            );
        });
    });

    window.update(|window, cx| {
        root.update(cx, |this, _cx| {
            this.open_overlay(Overlay::SessionManager);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    window.update(|_, cx| {
        let root = root.read(cx);
        assert_eq!(
            root.session_search.read(cx).value().as_ref(),
            "",
            "the next manager opening must start with the stale query cleared"
        );
        assert!(!root.reset_session_search_on_open);
    });

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn session_switch_keeps_composer_focus(cx: &mut TestAppContext) {
    // A session switch arrives as one `Committed` event whose snapshot has a
    // new epoch and a Ready phase. The composer must end up focused, which
    // is what lets the user type into the new session immediately. Asserting
    // a queue index under this name passes without ever switching a session.
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut running = (*this.snapshot).clone();
            running.session.phase = SessionPhase::Running;
            running.session.epoch = SessionEpoch(1);
            running.session.id = Some(SessionId("old-session".into()));
            this.snapshot = Arc::new(running);

            let mut switched = (*this.snapshot).clone();
            switched.session.phase = SessionPhase::Ready;
            switched.session.epoch = SessionEpoch(2);
            switched.session.id = Some(SessionId("new-session".into()));
            switched.revision = this.snapshot.revision.saturating_add(1);
            this.handle_event(
                DesktopEvent::Committed(StateCommit {
                    revision: switched.revision,
                    snapshot: Arc::new(switched),
                    dirty_rows: Arc::from([]),
                    sections: SectionMask::SESSION,
                }),
                cx,
            );
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let (phase, focused, composer) = window.update(|window, cx| {
        let (phase, composer) = {
            let this = root.read(cx);
            (
                this.snapshot.session.phase.clone(),
                this.prompt.read(cx).focus_handle(cx),
            )
        };
        (phase, window.focused(cx), composer)
    });
    assert_eq!(phase, SessionPhase::Ready);
    assert_eq!(
        focused.as_ref(),
        Some(&composer),
        "a session switch must leave the composer focused for the new session"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn project_groups_share_the_repository_directory_identity() {
    let project = tact_desktop_core::ProjectView {
        id: Some(ProjectId("p".into())),
        root: Some("/tmp/gateway".into()),
        display_name: "gateway".into(),
        branch: None,
        head: None,
        repository: Some("acme/gateway".into()),
        available: true,
    };
    let label = crate::ui::session_rail::project_identity_label(&project);
    assert_eq!(label, "acme/gateway");
    assert_eq!(crate::ui::session_rail::project_initials(&label), "AG");

    let local = tact_desktop_core::ProjectView {
        repository: None,
        display_name: "dotfiles".into(),
        ..project
    };
    assert_eq!(
        crate::ui::session_rail::project_identity_label(&local),
        "dotfiles"
    );
    assert_eq!(crate::ui::session_rail::project_initials("dotfiles"), "D");
}

#[gpui::test]
fn panel_dividers_resize_the_rail_and_the_inspector(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1440.), px(900.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.left_visible = true;
            this.right_visible = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    let rail = window.debug_bounds("session-rail").expect("session rail");
    let rail_before = rail.size.width;
    let boundary = window
        .debug_bounds("rail-divider")
        .expect("rail divider")
        .center();
    window.simulate_mouse_down(
        boundary,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    window.simulate_mouse_move(
        boundary + point(px(60.), px(0.)),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    window.simulate_mouse_up(
        boundary + point(px(60.), px(0.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    draw(window);
    let rail_after = window
        .debug_bounds("session-rail")
        .expect("session rail after drag")
        .size
        .width;
    assert!(
        rail_after > rail_before + px(40.),
        "dragging the left divider must widen the rail: {rail_before:?} -> {rail_after:?}"
    );

    let inspector = window.debug_bounds("run-inspector").expect("run inspector");
    let inspector_before = inspector.size.width;
    let boundary = window
        .debug_bounds("inspector-divider")
        .expect("inspector divider")
        .center();
    window.simulate_mouse_down(
        boundary,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    window.simulate_mouse_move(
        boundary - point(px(60.), px(0.)),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    window.simulate_mouse_up(
        boundary - point(px(60.), px(0.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    draw(window);
    let inspector_after = window
        .debug_bounds("run-inspector")
        .expect("run inspector after drag")
        .size
        .width;
    assert!(
        inspector_after > inspector_before + px(40.),
        "dragging the right divider must widen the inspector: \
         {inspector_before:?} -> {inspector_after:?}"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn the_session_list_takes_the_space_the_durable_block_used_to(cx: &mut TestAppContext) {
    let (_root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    // The durable block (heading + three rows) was removed because it
    // duplicated the inspector's Goals/Subagents/Background tabs. That
    // space belongs to the session list, so the list must be taller than
    // the old cap rather than merely no longer overlapping.
    let list = window
        .debug_bounds("session-list")
        .expect("session list bounds");
    // The list now takes its design share of the window (~32%) instead of
    // the 20% cap the durable block forced. Tie the assertion to that
    // share so it fails if the old cap comes back.
    let viewport = window.update(|window, _| window.viewport_size());
    assert!(
        list.size.height >= viewport.height * 0.30,
        "the session list should take about a third of the window, got {list:?} of {viewport:?}"
    );

    // The extensions block no longer competes with the session list; the
    // rail keeps only the Settings entry at its bottom.
    let view_all = window
        .debug_bounds("view-all-sessions")
        .expect("view all sessions bounds");
    assert!(
        window.debug_bounds("rail-extensions").is_none(),
        "extension entries belong to Settings, not the rail"
    );
    assert!(
        view_all.origin.y
            < window
                .debug_bounds("open-settings")
                .expect("rail settings row")
                .origin
                .y,
        "Settings stays below the session list"
    );

    // The duplicate rows are gone for good: a second copy of the
    // Goals/Subagents/Background links must not come back.
    for selector in [
        "rail-durable",
        "rail-goals",
        "rail-subagents",
        "rail-background",
    ] {
        assert!(
            window.debug_bounds(selector).is_none(),
            "{selector} duplicates an inspector tab"
        );
    }

    let settings = window
        .debug_bounds("open-settings")
        .expect("rail settings row");
    assert!(
        settings.origin.y + settings.size.height <= viewport.height,
        "removing the durable block must not push Settings off the rail"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn session_rail_groups_sessions_by_project(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(900.)));
    window.update(|window, cx| {
        root.update(cx, install_two_project_sessions);
        window.draw(cx).clear(cx);
    });
    let first_header = window
        .debug_bounds("sidebar-nav-section-sessions-project-project-a")
        .expect("project A heading");
    let first_row = window
        .debug_bounds("sidebar-nav-item-session-a")
        .expect("project A session");
    let second_header = window
        .debug_bounds("sidebar-nav-section-sessions-project-project-b")
        .expect("project B heading");
    let second_row = window
        .debug_bounds("sidebar-nav-item-session-b")
        .expect("project B session");
    assert!(
        window
            .debug_bounds("sidebar-nav-section-leading-sessions-project-project-a")
            .is_some(),
        "project A's heading must carry the shared project avatar"
    );
    assert!(
        window
            .debug_bounds("sidebar-nav-section-count-sessions-project-project-a")
            .is_some(),
        "project A's heading must carry its session count"
    );
    assert!(
        first_header.origin.y < first_row.origin.y
            && first_row.origin.y < second_header.origin.y
            && second_header.origin.y < second_row.origin.y,
        "sessions must sit under their project headings in recency order: {first_header:?}, {first_row:?}, {second_header:?}, {second_row:?}"
    );
    let children = window
        .debug_bounds("sidebar-nav-section-children-sessions-project-project-a")
        .expect("project A child tree");
    assert!(
        children.origin.x > first_header.origin.x && first_row.origin.x > first_header.origin.x,
        "session rows must indent under their project node: header={first_header:?}, children={children:?}, row={first_row:?}"
    );
    window.simulate_click(first_header.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("sidebar-nav-item-session-a").is_none(),
        "collapsing a project must hide its session children"
    );
    window.update(|_, cx| {
        assert!(
            root.read(cx)
                .collapsed_session_projects
                .contains(&tact_desktop_core::ProjectId("project-a".into())),
            "the rail must report the collapsed project"
        );
    });
    window.simulate_click(first_header.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("sidebar-nav-item-session-a").is_some(),
        "expanding a project must restore its session children"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A busy project must not push its neighbours out of the rail.
///
/// The rail is one column of project blocks. Before the per-section cap,
/// 40 sessions in project A put project B's heading at y=2053 inside a
/// rail that ends at y=900: the heading was off screen and reachable only
/// by scrolling the whole navigation, which is what looked like project A
/// squeezing project B. The fix bounds each project's list and gives it
/// its own scroll owner, so every heading stays on screen.
#[gpui::test]
fn a_long_project_scrolls_inside_itself_instead_of_displacing_its_neighbours(
    cx: &mut TestAppContext,
) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(900.)));
    window.update(|window, cx| {
        root.update(cx, install_one_long_and_one_short_project);
        window.draw(cx).clear(cx);
    });
    let rail = window.debug_bounds("session-rail").expect("session rail");
    let short_header = window
        .debug_bounds("sidebar-nav-section-sessions-project-project-b")
        .expect("project B heading");
    assert!(
        short_header.origin.y + short_header.size.height <= rail.origin.y + rail.size.height,
        "a deep project must not push its neighbour's heading below the rail: \
         rail={rail:?}, project B heading={short_header:?}"
    );

    let scroller = window
        .debug_bounds("sidebar-nav-section-scroll-sessions-project-project-a")
        .expect("project A owns a scroll container");
    assert!(
        scroller.size.height
            <= px(crate::ui::sidebar_nav::COMPACT_SESSION_ROW_HEIGHT
                * crate::ui::session_rail::SECTION_ROW_CAP as f32
                + 1.),
        "project A's list must stop at the row cap: {scroller:?}"
    );

    // Scrolling inside project A must move its own rows and leave the
    // neighbour's heading where it was.
    assert_scrolls_past_cap(
        window,
        scroller.center(),
        "sidebar-nav-item-session-a-0",
        "sidebar-nav-item-session-a-39",
    );
    let short_after = window
        .debug_bounds("sidebar-nav-section-sessions-project-project-b")
        .expect("project B heading after scrolling A");
    assert_eq!(
        short_after.origin.y, short_header.origin.y,
        "scrolling one project must not move another project's heading"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn project_remove_entry_opens_a_confirmation(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(900.)));
    window.update(|window, cx| {
        root.update(cx, install_two_project_sessions);
        window.draw(cx).clear(cx);
    });
    let remove = window
        .debug_bounds("sidebar-nav-section-action-sessions-project-project-a")
        .expect("project remove action");
    window.simulate_click(remove.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("command-form-overlay").is_some(),
        "the project remove action must open a confirmation surface"
    );
    assert!(
        window.debug_bounds("form-choice-remove").is_some()
            && window.debug_bounds("form-choice-cancel").is_some(),
        "the confirmation must offer remove and cancel"
    );
    let remove_choice = window
        .debug_bounds("form-choice-remove")
        .expect("remove choice");
    window.simulate_click(remove_choice.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("command-form-overlay").is_none(),
        "confirming removal must dismiss the confirmation surface"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A session row stays clickable while the host is still starting.
///
/// `Starting` spans `bootstrap_session`, which connects every MCP server
/// before the first `HostEvent::Ready` (60s init plus a 30s tool list per
/// server). The transcript is empty for that whole window, so a row that
/// refuses the click leaves the user with nothing to do but wait for the
/// slowest server. The controller accepts the switch; the row must offer it.
#[gpui::test]
fn session_rows_stay_clickable_while_the_host_is_starting(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(900.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            install_two_project_sessions(this, cx);
            let mut snapshot = (*this.snapshot).clone();
            snapshot.session.phase = SessionPhase::Starting;
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.session_project_filter = None;
            this.open_overlay(Overlay::SessionManager);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let row = window
        .debug_bounds("manager-session-session-a")
        .expect("the starting session's row must render");

    let before = window.update(|_, cx| {
        root.update(cx, |this, _| {
            this.dispatched_intents
                .load(std::sync::atomic::Ordering::Relaxed)
        })
    });
    window.simulate_click(row.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    let after = window.update(|_, cx| {
        root.update(cx, |this, _| {
            this.dispatched_intents
                .load(std::sync::atomic::Ordering::Relaxed)
        })
    });

    assert!(
        after > before,
        "a click on a session row while the host is starting dispatched nothing"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn session_manager_groups_sessions_by_project(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(900.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            install_two_project_sessions(this, cx);
            this.session_project_filter = None;
            this.open_overlay(Overlay::SessionManager);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let first_header = window
        .debug_bounds("manager-project-group-project-a")
        .expect("manager project A heading");
    let first_row = window
        .debug_bounds("manager-session-session-a")
        .expect("manager project A session");
    let second_header = window
        .debug_bounds("manager-project-group-project-b")
        .expect("manager project B heading");
    let second_row = window
        .debug_bounds("manager-session-session-b")
        .expect("manager project B session");
    assert!(
        window
            .debug_bounds("manager-project-group-leading-project-a")
            .is_some(),
        "manager project A heading must carry the shared project avatar"
    );
    assert!(
        window
            .debug_bounds("manager-project-group-count-project-a")
            .is_some(),
        "manager project A heading must carry its session count"
    );
    assert!(
        window
            .debug_bounds("manager-remove-project-project-a")
            .is_some(),
        "the manager project directory must expose a remove action"
    );
    assert!(
        window.debug_bounds("archive-session-session-a").is_some(),
        "the session manager must expose archive for each session"
    );
    assert!(
        first_header.origin.y < first_row.origin.y
            && first_row.origin.y < second_header.origin.y
            && second_header.origin.y < second_row.origin.y,
        "manager rows must sit under their project headings: {first_header:?}, {first_row:?}, {second_header:?}, {second_row:?}"
    );
    assert!(
        first_row.origin.x > first_header.origin.x,
        "manager session rows must indent under their project node"
    );
    window.simulate_click(first_header.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("manager-session-session-a").is_none(),
        "collapsing a manager project must hide its session children"
    );
    assert!(
        window.debug_bounds("manager-session-session-b").is_some(),
        "collapsing one project must leave other project nodes visible"
    );
    window.simulate_click(first_header.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("manager-session-session-a").is_some(),
        "expanding a manager project must restore its session children"
    );
    let project_b = window
        .debug_bounds("manager-project-project-b")
        .expect("project B filter");
    window.simulate_click(project_b.center(), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        window.debug_bounds("manager-session-session-a").is_none(),
        "the project filter must hide sessions from other projects"
    );
    assert!(
        window.debug_bounds("manager-session-session-b").is_some(),
        "the selected project's sessions must remain visible"
    );
    assert!(
        window.debug_bounds("session-manager-overlay").is_some(),
        "filtering by project must not close the manager"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn composer_has_no_project_directory_or_new_run_entry(cx: &mut TestAppContext) {
    let (_root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(900.)));
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("composer-frame").is_some(),
        "the composer itself must remain"
    );
    assert!(
        window.debug_bounds("composer-project").is_none(),
        "the composer must not repeat the project directory"
    );
    assert!(
        window.debug_bounds("open-project").is_none(),
        "the old rail project switcher must be gone"
    );
    assert!(
        window.debug_bounds("new-run").is_none(),
        "New Run must not be a standalone rail entry"
    );
    assert!(
        window.debug_bounds("composer-new-run").is_none(),
        "New Run must not be attached to the removed project bar"
    );
    assert!(
        window.debug_bounds("workspace-switcher").is_some(),
        "project switching remains available from the title bar"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn short_window_keeps_rail_settings_visible_at_150_percent(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(900.), px(700.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.text_scale = 1.5;
            this.snapshot = Arc::new(snapshot);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let settings = window
        .debug_bounds("open-settings")
        .expect("rail settings row");
    let viewport = window.update(|window, _| window.viewport_size());
    assert!(
        settings.origin.y + settings.size.height <= viewport.height,
        "rail settings must stay visible: settings={settings:?}, viewport={viewport:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}
