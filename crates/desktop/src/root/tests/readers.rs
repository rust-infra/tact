use super::*;

#[gpui::test]
fn reader_single_click_does_not_select_text(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(900.)));
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.open_overlay(Overlay::Reader(ReaderState::new(
                "Selectable reader",
                "Alpha beta gamma\n\nDelta epsilon",
            )));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let content = window
        .debug_bounds("selection-actions-surface")
        .expect("reader selection surface");
    let position = point(content.origin.x + px(40.), content.origin.y + px(16.));
    window.simulate_event(gpui::MouseDownEvent {
        position,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 1,
        first_mouse: true,
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    let (held_selected, held_has_selection) = window.update(|window, cx| {
        (
            gpui_base::TextSelection::selected_text(window, cx),
            gpui_base::TextSelection::has_selection(window, cx),
        )
    });
    assert!(
        held_selected.is_empty() && !held_has_selection,
        "pressing the mouse without moving must not start a selection: {held_selected:?}"
    );
    window.simulate_event(gpui::MouseUpEvent {
        position,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 1,
    });
    window.update(|window, cx| window.draw(cx).clear(cx));
    let (selected, has_selection) = window.update(|window, cx| {
        (
            gpui_base::TextSelection::selected_text(window, cx),
            gpui_base::TextSelection::has_selection(window, cx),
        )
    });
    assert!(
        !has_selection,
        "a single click must not leave a selection state"
    );
    assert!(
        selected.is_empty(),
        "a single click must not create a text selection: {selected:?}"
    );
    let reader_selection = window.update(|_, cx| {
        let Overlay::Reader(reader) = root.read(cx).overlay.as_ref()? else {
            return None;
        };
        reader
            .selection
            .as_ref()
            .map(|selection| selection.read(cx).selected_text(cx).to_string())
    });
    assert_eq!(
        reader_selection.as_deref(),
        Some(""),
        "the shared selection surface must also remain empty"
    );
    window.simulate_event(gpui::MouseDownEvent {
        position,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    window.simulate_event(gpui::MouseUpEvent {
        position,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
    });
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    let selected = window.update(gpui_base::TextSelection::selected_text);
    let reader_selection = window.update(|_, cx| {
        let Overlay::Reader(reader) = root.read(cx).overlay.as_ref()? else {
            return None;
        };
        reader
            .selection
            .as_ref()
            .map(|selection| selection.read(cx).selected_text(cx).to_string())
    });
    assert!(
        !selected.trim().is_empty()
            || reader_selection
                .as_ref()
                .is_some_and(|text| !text.is_empty()),
        "a double click must select the word under the pointer: window={selected:?}, surface={reader_selection:?}"
    );
    let clear_position = position;
    window.simulate_event(gpui::MouseDownEvent {
        position: clear_position,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 1,
        first_mouse: true,
    });
    window.simulate_event(gpui::MouseUpEvent {
        position: clear_position,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 1,
    });
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    let selected = window.update(gpui_base::TextSelection::selected_text);
    let reader_selection = window.update(|_, cx| {
        let Overlay::Reader(reader) = root.read(cx).overlay.as_ref()? else {
            return None;
        };
        reader
            .selection
            .as_ref()
            .map(|selection| selection.read(cx).selected_text(cx).to_string())
    });
    assert!(
        selected.is_empty() && reader_selection.as_deref() == Some(""),
        "a later single click must clear the selection: window={selected:?}, surface={reader_selection:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn thinking_expands_inline_without_a_reader(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    let transcript = tact_desktop_core::fixtures::demo_transcript();
    let alpha = SessionId("thinking-alpha".into());
    let beta = SessionId("thinking-beta".into());
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            set_transcript_session(this, "thinking-alpha", 80, &transcript, cx);
            this.scroller
                .update(cx, |state, cx| state.scroll_to_item(2, cx));
        });
        window.draw(cx).clear(cx);
    });
    let row = window
        .debug_bounds("transcript-row-thinking-2")
        .expect("thinking row");
    // The disclosure toggle sits at the row's leading edge, just inside
    // the Thinking component's header padding.
    let toggle = gpui::point(row.origin.x + px(24.), row.origin.y + px(12.));
    window.simulate_click(toggle, gpui::Modifiers::default());
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    window.update(|_, cx| {
        let root = root.read(cx);
        assert!(
            root.transcript_cache
                .expanded_thinking_ref()
                .contains(&(alpha.clone(), RowId::new(2))),
            "the thought expands in place"
        );
        assert!(
            root.overlay.is_none(),
            "expanding a thought must not open a reader"
        );
    });
    let (alpha_view, alpha_row) = window.update(|_, cx| {
        let root = root.read(cx);
        let view = root
            .transcript_cache
            .rows_ref()
            .get(&(alpha.clone(), RowId::new(2)))
            .expect("alpha thinking view")
            .clone();
        (view.entity_id(), view.read(cx).row.clone())
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            set_transcript_session(this, "thinking-beta", 81, &transcript, cx);
            this.scroller
                .update(cx, |state, cx| state.scroll_to_item(2, cx));
        });
        window.draw(cx).clear(cx);
    });
    window.update(|_, cx| {
        let root = root.read(cx);
        let beta_view = root
            .transcript_cache
            .rows_ref()
            .get(&(beta, RowId::new(2)))
            .expect("beta thinking view");
        assert!(
            !beta_view.read(cx).thinking_open,
            "one session's disclosure must not expand another session"
        );
        assert!(
            root.transcript_cache
                .rows_ref()
                .get(&(alpha.clone(), RowId::new(2)))
                .expect("alpha thinking view after switch")
                .read(cx)
                .thinking_open,
            "switching away must preserve the open thought"
        );
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            set_transcript_session(this, "thinking-alpha", 82, &transcript, cx);
            this.scroller
                .update(cx, |state, cx| state.scroll_to_item(2, cx));
        });
        window.draw(cx).clear(cx);
    });
    window.update(|_, cx| {
        let root = root.read(cx);
        let view = root
            .transcript_cache
            .rows_ref()
            .get(&(alpha.clone(), RowId::new(2)))
            .expect("alpha thinking view after return");
        assert_eq!(
            view.entity_id(),
            alpha_view,
            "the expanded row must be the cached view"
        );
        assert!(
            Arc::ptr_eq(&view.read(cx).row, &alpha_row),
            "returning with unchanged content must not rebuild the row"
        );
        assert!(
            view.read(cx).thinking_open,
            "the session's expansion state must survive the round trip"
        );
    });
    window.simulate_click(toggle, gpui::Modifiers::default());
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    window.update(|_, cx| {
        let root = root.read(cx);
        assert!(
            !root
                .transcript_cache
                .expanded_thinking_ref()
                .contains(&(alpha, RowId::new(2))),
            "a second click collapses the thought"
        );
    });
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn the_reader_message_sits_on_the_right(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::TranscriptView::from_rows(vec![Arc::new(
                tact_desktop_core::TranscriptRow {
                    id: RowId::new(0),
                    message_ordinal: None,
                    ordinal: 0,
                    loop_id: None,
                    time: None,
                    body: tact_desktop_core::RowBody::User(
                        tact_desktop_core::transcript::UserRow {
                            text: Arc::from("hi"),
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
    let row = window
        .debug_bounds("transcript-row-user-0")
        .expect("user row");
    let bubble = window.debug_bounds("user-message-0").expect("user bubble");
    let trailing = (row.origin.x + row.size.width) - (bubble.origin.x + bubble.size.width);
    assert!(
        trailing > px(40.) && trailing < px(80.),
        "the bubble must hug the trailing edge beside the mark, {trailing:?} away"
    );
    assert!(
        bubble.origin.x > row.origin.x + row.size.width / 2.,
        "a short message stays on the right half"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[gpui::test]
fn transcript_readers_mount_their_typed_surfaces(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.transcript = tact_desktop_core::fixtures::demo_reader_transcript();
            this.snapshot = Arc::new(snapshot);
            this.open_transcript_reader_for_test(ReaderRef::ToolOutput(RowId::new(1)), cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("reader-ansi").is_some(),
        "ANSI tool output must use the coloured reader"
    );
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.open_transcript_reader_for_test(ReaderRef::ToolOutput(RowId::new(2)), cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("reader-search").is_some(),
        "web-search output must mount SearchResults"
    );
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.open_transcript_reader_for_test(ReaderRef::Diff(RowId::new(3)), cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("reader-diff-table").is_some(),
        "a multi-file patch must mount DiffTable"
    );
    // `scoped_diff_id` prefixes the table-id length (11 for "reader-diff").
    let accept = window
        .debug_bounds("diff-table-accept-11:reader-difffile-0")
        .expect("accept action for the first file");
    window.simulate_click(accept.center(), gpui::Modifiers::default());
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    window.update(|_, cx| {
        let decision = root.read(cx).overlay.as_ref().and_then(|overlay| {
            let Overlay::Reader(reader) = overlay else {
                return None;
            };
            reader.decisions.first().copied()
        });
        assert_eq!(decision, Some(DiffProposalState::Accepted));
    });
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            this.open_transcript_reader_for_test(ReaderRef::ToolOutput(RowId::new(5)), cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        window.debug_bounds("reader-artifact-panel").is_some(),
        "a written file must mount ArtifactPanel"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn read_image_output_keeps_metadata_and_exposes_the_file_path() {
    let tool = ToolRow {
        id: RowId::new(1),
        tool_id: "image-1".into(),
        name: "read_image".into(),
        arg_summary: "charts/crop_bottom.png".into(),
        arg_full: None,
        status: RowStatus::Success,
        body: ToolBody::None,
        output: ToolOutputView {
            preview: Arc::from(""),
            detail: Some(
                "<path>/home/rg/Work/charts/crop_bottom.png</path>\n\
                 <type>image</type>\n\
                 <content>\n\
                 image/jpeg image, 1280x354 px, 39578 bytes\n\
                 </content>"
                    .into(),
            ),
            truncated: false,
        },
        meta: ToolMetaView::default(),
        subagent: None,
        expanded: true,
        keep_live: false,
        destructive: false,
        duration_ms: None,
    };

    let envelope = tool.output.detail.as_deref().expect("read_image detail");
    let image = read_image_output(envelope).expect("read_image envelope");
    assert_eq!(
        image.path,
        PathBuf::from("/home/rg/Work/charts/crop_bottom.png")
    );
    assert_eq!(
        image.summary,
        "`/home/rg/Work/charts/crop_bottom.png` · image/jpeg · 1280x354 px · 39578 bytes"
    );
    assert_eq!(
        tool_body_markdown(&tool, tact_catalog::CatalogLocale::En),
        image.summary
    );
    assert!(read_image_output("not an image envelope").is_none());
}

/// A queued prompt keeps the files it was submitted with. The image is the
/// one attachment a reader has to *see* to know it survived the queue:
/// text alone would look identical whether or not the picture is still
/// there.
#[gpui::test]
fn a_queued_prompt_shows_its_image_attachment(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(840.)));
    let image = data_dir.join("queued-shot.png");
    std::fs::write(&image, [0x89, b'P', b'N', b'G']).expect("write a placeholder image");
    let text_file = data_dir.join("notes.txt");
    std::fs::write(&text_file, b"notes").expect("write a placeholder file");

    window.update(|_, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.composer.queue = Arc::from([tact_desktop_core::QueuedPromptView {
                id: 0,
                text: Arc::from("describe these"),
                attachments: Arc::from([image.clone(), text_file.clone()]),
            }]);
            this.set_snapshot_for_capture(Arc::new(snapshot), cx);
            this.queue_expanded = true;
            cx.notify();
        });
    });
    draw(window);

    assert!(
        window
            .debug_bounds("queue-attachment-queued-shot.png")
            .is_some(),
        "the queued image must be visible, not dropped on the way through the queue"
    );
    assert!(
        window.debug_bounds("queue-attachment-notes.txt").is_some(),
        "a non-image attachment must show as a file chip"
    );

    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

/// The background-task modal scrolls its whole body: a long output tail is
/// reachable to the last line, while the header and the footer stay put and
/// the footer is never pushed past the rounded frame.
#[gpui::test]
fn the_background_reader_modal_scrolls_its_whole_body(cx: &mut TestAppContext) {
    let (root, window, shutdown, data_dir) = probe_root(cx);
    window.simulate_resize(size(px(1280.), px(900.)));
    let mut long = String::new();
    for line in 1..=120 {
        long.push_str(&format!(
            "line {line}: output the task wrote before it finished\n"
        ));
    }
    window.update(|window, cx| {
        root.update(cx, |this, cx| {
            let mut snapshot = (*this.snapshot).clone();
            snapshot.inspector.background = Arc::from([tact_desktop_core::BackgroundTaskView {
                id: Arc::from("long-background"),
                command: Arc::from("cargo test --workspace"),
                status: tact_desktop_core::BackgroundTaskStatusSnapshot::Completed,
                started_at: 0,
                finished_at: Some(1),
                output_tail: Arc::from(long.as_str()),
                output_path: Some(Arc::from("/tmp/long-background.log")),
            }]);
            this.snapshot = Arc::new(snapshot);
            this.open_transcript_reader_for_test(
                ReaderRef::Background("long-background".into()),
                cx,
            );
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    let modal = window.debug_bounds("reader-overlay").expect("reader modal");
    let header = window.debug_bounds("reader-header").expect("reader header");
    let body = window
        .debug_bounds("background-reader-body")
        .expect("scrollable body");
    let footer = window
        .debug_bounds("background-reader-footer")
        .expect("reader footer");
    let output = window
        .debug_bounds("background-output-scroll")
        .expect("output block");

    // The scroll viewport is the strip between the header and the footer.
    let viewport_top = header.origin.y + header.size.height;
    let viewport_height = footer.origin.y - viewport_top;
    assert!(
        body.size.height > viewport_height,
        "the fixture really is taller than the viewport: viewport={viewport_height:?}, body={body:?}"
    );
    assert!(
        body.origin.y >= viewport_top - px(1.),
        "the body starts under the header: header={header:?}, body={body:?}"
    );
    assert!(
        footer.origin.y + footer.size.height <= modal.origin.y + modal.size.height + px(1.),
        "the footer stays inside the modal: footer={footer:?}, modal={modal:?}"
    );

    // A wheel tick over the body scrolls the output while the footer stays.
    let at = gpui::point(modal.center().x, viewport_top + viewport_height / 2.);
    window.simulate_mouse_move(at, None, gpui::Modifiers::default());
    window.simulate_event(gpui::ScrollWheelEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-700.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    window.run_until_parked();
    window.update(|window, cx| window.draw(cx).clear(cx));
    let output_after = window
        .debug_bounds("background-output-scroll")
        .expect("output block after scroll");
    let footer_after = window
        .debug_bounds("background-reader-footer")
        .expect("footer after scroll");
    assert!(
        output.origin.y - output_after.origin.y > px(100.),
        "the wheel must scroll the modal body: before={output:?}, after={output_after:?}"
    );
    assert!(
        (footer.origin.y - footer_after.origin.y).abs() <= px(1.),
        "the footer stays put while the body scrolls: before={footer:?}, after={footer_after:?}"
    );
    shutdown.shutdown_blocking().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}
