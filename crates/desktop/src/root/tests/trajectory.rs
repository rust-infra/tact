use super::*;

#[gpui::test]
fn trajectory_page_lays_out_every_record(cx: &mut TestAppContext) {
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
    let rows = window.update(|_, cx| {
        let view = root.read(cx).trajectory_view();
        root.read(cx).trajectory_list_rows(&view).len()
    });
    assert!(rows > 0);
    let first = window
        .debug_bounds("trajectory-row-1")
        .expect("a ledger row");
    let record = window
        .debug_bounds("trajectory-record-1")
        .expect("a ledger record");
    assert!(first.size.height >= px(20.), "the row has body height");
    assert!(
        record.origin.x >= first.origin.x && record.origin.y >= first.origin.y,
        "the record sits inside its row"
    );
    assert!(
        record.origin.y + record.size.height <= first.origin.y + first.size.height,
        "the record fits inside its row"
    );
    assert!(window.debug_bounds("trajectory-overview").is_some());
    // The detail column is collapsed until something is selected, so the
    // ledger keeps the full width while the reader scans.
    assert!(window.debug_bounds("trajectory-detail").is_none());

    // Selecting a record opens the detail panel with that record's own
    // input, output and timing — never another record's.
    let (id, input) = window.update(|_, cx| {
        let view = root.read(cx).trajectory_view();
        let record = view
            .records()
            .iter()
            .find(|record| record.input.is_some())
            .expect("a record with an input body")
            .clone();
        (
            record.id,
            record.input.as_deref().unwrap_or_default().to_string(),
        )
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| this.capture_select_trajectory_record(id, cx));
        window.draw(cx).clear(cx);
    });
    assert!(window.debug_bounds("trajectory-detail").is_some());
    let shown = window.update(|_, cx| {
        let view = root.read(cx).trajectory_view();
        let record = root.read(cx).trajectory_selected_record(&view);
        record.and_then(|record| record.input.as_deref().map(str::to_string))
    });
    assert_eq!(shown.as_deref(), Some(input.as_str()));
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn the_detail_tabs_switch_between_one_records_facets(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_trajectory(cx);
    // Select a tool record: it has a name, an input, an output and a slot.
    let id = window.update(|_, cx| {
        let view = root.read(cx).trajectory_view();
        view.records()
            .iter()
            .find(|record| {
                record.tool_name.is_some() && record.input.is_some() && record.output.is_some()
            })
            .expect("a tool record with every facet")
            .id
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| this.capture_select_trajectory_record(id, cx));
        window.draw(cx).clear(cx);
    });

    // Every tab is mounted and named, so the reader can find them.
    for tab in TrajectoryDetailTab::ALL {
        assert!(
            window.debug_bounds(tab.selector()).is_some(),
            "the {} tab is mounted",
            tab.selector()
        );
    }

    // The panel opens on Summary; the other bodies are not painted yet.
    assert!(window.debug_bounds("trajectory-tab-body-summary").is_some());
    assert!(window.debug_bounds("trajectory-tab-body-payload").is_none());
    assert!(window.debug_bounds("trajectory-tab-body-result").is_none());

    // Switching to Payload mounts that body and unmounts Summary.
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.capture_set_trajectory_tab(TrajectoryDetailTab::Payload, cx)
        });
        window.draw(cx).clear(cx);
    });
    assert!(window.debug_bounds("trajectory-tab-body-payload").is_some());
    assert!(window.debug_bounds("trajectory-tab-body-summary").is_none());

    for tab in [
        TrajectoryDetailTab::Result,
        TrajectoryDetailTab::Schema,
        TrajectoryDetailTab::Timing,
    ] {
        window.update(|window, cx| {
            root.update(cx, |this, cx| this.capture_set_trajectory_tab(tab, cx));
            window.draw(cx).clear(cx);
        });
        let selector = match tab {
            TrajectoryDetailTab::Result => "trajectory-tab-body-result",
            TrajectoryDetailTab::Schema => "trajectory-tab-body-schema",
            TrajectoryDetailTab::Timing => "trajectory-tab-body-timing",
            _ => unreachable!(),
        };
        assert!(
            window.debug_bounds(selector).is_some(),
            "{selector} is mounted"
        );
    }

    // Closing collapses the whole panel.
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.trajectory_pane.clear_selection();
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(window.debug_bounds("trajectory-detail").is_none());
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn the_stats_bar_shows_only_figures_the_transcript_can_back(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_trajectory(cx);
    // The demo transcript reports no token usage, so the bar must show the
    // turns/steps count it can back and nothing else — no `0 tok/s`, no
    // `Cache hit 0%`, no `0%` context meter.
    assert!(window.debug_bounds("trajectory-stats").is_some());
    // The bar is built from the catalog, so the counted-noun label must be
    // the lower-case `turns` the reference uses, not the summary bar's
    // capitalised column heading.
    let labels = crate::ui::trajectory::StatsLabels {
        turn: "turn",
        turns: i18n::text(tact_catalog::CatalogLocale::En, TextKey::TurnsUnit),
        step: "step",
        steps: i18n::text(tact_catalog::CatalogLocale::En, TextKey::Steps),
        tokens: i18n::text(tact_catalog::CatalogLocale::En, TextKey::Tokens),
        cache_hit: i18n::text(tact_catalog::CatalogLocale::En, TextKey::CacheHit),
    };
    assert_eq!(
        labels.turns, "turns",
        "the footer counts, it does not label"
    );
    let (summary, line) = window.update(|_, cx| {
        let view = root.read(cx).trajectory_view();
        let summary = view.summary();
        let line = crate::ui::trajectory::StatsLine::new(summary, labels);
        (summary, line)
    });
    assert!(summary.turns > 0, "the fixture has turns");
    assert_eq!(summary.input_tokens, 0, "the fixture reports no usage");
    assert!(line.turns.is_some(), "turns are shown");
    assert_eq!(line.rate, None, "no duration basis, so no rate");
    assert_eq!(line.tokens, None, "no usage, so no token total");
    assert_eq!(line.cache, None, "no cache counters, so no cache share");
    assert_eq!(line.context, None, "no window, so no context meter");

    // With usage reported, every figure appears — so the omissions above
    // are about the missing evidence, not a bar that renders nothing.
    let full = crate::ui::trajectory::StatsLine::new(
        tact_desktop_core::TrajectorySummary {
            turns: 21,
            records: 1_082,
            measured: 1,
            measured_ms: 50_111,
            input_tokens: 338_000_000,
            cache_hit_tokens: 99,
            cache_miss_tokens: 1,
            context_window: Some(200_000),
            context_used: 100_000,
            ..tact_desktop_core::TrajectorySummary::default()
        },
        crate::ui::trajectory::StatsLabels {
            turn: "turn",
            turns: "turns",
            step: "step",
            steps: "steps",
            tokens: "tok",
            cache_hit: "Cache hit",
        },
    );
    assert_eq!(full.turns.as_deref(), Some("21 turns 1082 steps"));
    assert_eq!(full.tokens.as_deref(), Some("338M tok"));
    assert_eq!(full.cache.as_deref(), Some("Cache hit 99%"));
    assert_eq!(full.context.as_deref(), Some("50%"));
    assert!(full.rate.is_some(), "a measured duration gives a rate");
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn clicking_an_overview_block_selects_the_record_under_it(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_trajectory(cx);
    let bounds = window
        .debug_bounds("trajectory-overview-plot")
        .expect("the overview plot");
    let (origin, width, count) = window.update(|_, cx| {
        let (origin, width) = root.read(cx).trajectory_track.get();
        (origin, width, root.read(cx).trajectory_view().len())
    });
    assert!(width > 0. && count > 0);
    // Click the middle of the fifth column: the overview's own projection
    // decides which record that is, and the page must select exactly it.
    let slot = width / count as f32;
    let x = px(origin + crate::ui::trajectory::LABELS_WIDTH + slot * 4. + slot / 2.);
    let y = px(f32::from(bounds.origin.y) + 4.);
    window.simulate_click(gpui::point(x, y), gpui::Modifiers::default());
    window.update(|window, cx| window.draw(cx).clear(cx));
    let expected = window.update(|_, cx| {
        let view = root.read(cx).trajectory_view();
        view.record(4).map(|record| record.id)
    });
    let selected = window.update(|_, cx| root.read(cx).trajectory_pane.selected());
    assert_eq!(
        selected, expected,
        "the clicked block is the selected record"
    );
    assert!(window.debug_bounds("trajectory-detail").is_some());
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn the_ledger_search_filters_records_and_the_overview(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_trajectory(cx);
    let all = window.update(|_, cx| {
        let view = root.read(cx).trajectory_view();
        root.read(cx).trajectory_list_rows(&view).len()
    });
    assert!(all > 1);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.capture_set_trajectory_query("cargo fmt", window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let (filtered, view_len) = window.update(|_, cx| {
        let view = root.read(cx).trajectory_view();
        (root.read(cx).trajectory_list_rows(&view).len(), view.len())
    });
    assert!(
        filtered > 0 && filtered < all,
        "the query narrows the ledger"
    );
    // The overview dims rather than drops the records the query excluded,
    // so the run's shape is still visible while searching.
    assert_eq!(
        window.update(|_, cx| root.read(cx).trajectory_view().len()),
        view_len
    );
    // A query with no matches says so instead of showing an empty ledger.
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.capture_set_trajectory_query("zzzz-nothing", window, cx);
        });
        window.draw(cx).clear(cx);
    });
    assert_eq!(
        window.update(|_, cx| {
            let view = root.read(cx).trajectory_view();
            root.read(cx).trajectory_list_rows(&view).len()
        }),
        0
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn the_run_tabs_switch_back_to_the_chat_page(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_trajectory(cx);
    assert!(window.debug_bounds("trajectory-page").is_some());
    assert!(window.debug_bounds("desktop-transcript").is_none());
    window.update(|window, cx| {
        root.update(cx, |this, cx| this.capture_set_run_tab(RunTab::Chat, cx));
        window.draw(cx).clear(cx);
    });
    assert!(window.debug_bounds("trajectory-page").is_none());
    assert!(window.debug_bounds("desktop-transcript").is_some());
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// The two surfaces that live *inside* a page, not above it, must still be
/// reachable with Esc.
///
/// The queue panel and the trajectory detail panel are neither overlays
/// nor gates, so `dismiss_topmost` never sees them: pressing Esc with
/// either open falls through to the rail, the inspector or the run. Both
/// are dismissible only by clicking their own toggle, which is how a panel
/// can end up covering the transcript with no obvious way out.
#[gpui::test]
fn escape_closes_the_queue_and_trajectory_detail_panels(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_transcript();
            snapshot.composer.queue = Arc::from([tact_desktop_core::QueuedPromptView {
                id: 0,
                text: Arc::from("queued prompt"),
                attachments: Arc::from([]),
            }]);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.left_visible = true;
            this.right_visible = true;
            this.queue_expanded = true;
        });
    });
    draw(window);
    assert!(
        window.debug_bounds("queue-item-composer-queue-0").is_some(),
        "the queue panel is open before the press"
    );

    window.update(|window, cx| {
        root.update(cx, |this, cx| this.dismiss_topmost(window, cx));
    });
    let (queue_open, rail_open, inspector_open) = window.update(|_, cx| {
        let this = root.read(cx);
        (this.queue_expanded, this.left_visible, this.right_visible)
    });
    assert!(!queue_open, "Esc must close the queue panel it is showing");
    assert!(
        rail_open && inspector_open,
        "closing the queue panel must not also collapse navigation chrome"
    );

    // Same question for the trajectory detail panel, which is drawn inside
    // the Trajectory page.
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.capture_set_run_tab(RunTab::Trajectory, cx);
            let id = this.trajectory_view().record(0).map(|record| record.id);
            if let Some(id) = id {
                let view = this.trajectory_view();
                this.trajectory_pane.select(id, &view);
            }
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let detail_open = window.debug_bounds("trajectory-detail").is_some();
    assert!(detail_open, "the detail panel is open before the press");

    window.update(|window, cx| {
        root.update(cx, |this, cx| this.dismiss_topmost(window, cx));
    });
    let detail_still_open = window.debug_bounds("trajectory-detail").is_some();
    assert!(
        !detail_still_open,
        "Esc must close the trajectory detail panel it is showing"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}
