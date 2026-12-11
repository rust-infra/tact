//! Behaviour tests for the one typed session log.
//!
//! These are the tests the nine `*Component` modules carried, re-pointed at
//! the interface that matters: `TuiSessionLog::apply` against a real
//! `LogCoordinator`. The old downcast / priority tests are gone with the
//! registry they were testing.

use super::*;
use crate::{
    i18n::Language,
    protocol::{
        AgentUpdate, PlanStep, StepResult, StepStatus, ThinkingChunk, TokenUsageInfo,
        ToolOutputChunk, ToolOutputStream,
    },
};

fn session() -> TuiSessionLog {
    TuiSessionLog::new(Messages::by_language(Language::English), "main")
}

fn log() -> LogCoordinator {
    LogCoordinator::default()
}

fn step_added(s: &mut TuiSessionLog, l: &mut LogCoordinator, tool_id: &str) {
    s.apply(
        &AgentUpdate::StepAdded(PlanStep::new(
            "read",
            "read_file",
            tool_id,
            std::collections::HashMap::<String, String>::new(),
        )),
        l,
    );
}

fn step_started(s: &mut TuiSessionLog, l: &mut LogCoordinator, tool_id: &str) -> SessionEffects {
    s.apply(
        &AgentUpdate::StepStarted {
            idx: 0,
            tool_id: tool_id.into(),
            tool_name: "read_file".into(),
            arg_summary: "main.rs".into(),
            arg_full: "main.rs".into(),
            presentation: ToolPresentationInfo::generic("read_file"),
        },
        l,
    )
}

fn progress(
    s: &mut TuiSessionLog,
    l: &mut LogCoordinator,
    tool_id: &str,
    text: &str,
) -> SessionEffects {
    s.apply(
        &AgentUpdate::ToolProgress {
            run_id: None,
            tool_id: tool_id.into(),
            chunks: vec![ToolOutputChunk {
                stream: ToolOutputStream::Stdout,
                text: text.into(),
            }],
        },
        l,
    )
}

fn finish(
    s: &mut TuiSessionLog,
    l: &mut LogCoordinator,
    tool_id: &str,
    message: &str,
) -> SessionEffects {
    s.apply(
        &AgentUpdate::StepFinished {
            idx: 0,
            run_id: None,
            tool_id: tool_id.into(),
            result: StepResult {
                tool: "read_file".into(),
                arg_summary: "main.rs".into(),
                arg_full: None,
                status: StepStatus::Success,
                message: message.into(),
                detail: None,
                duration_us: Some(1),
                permission_label: None,
                presentation: ToolPresentationInfo::generic("read_file"),
            },
        },
        l,
    )
}

/// The whole point of the collapse: a card's `phys_idx` is real when it is
/// created, so nothing downstream has to guess whether row 0 is "unset".
#[test]
fn a_started_card_owns_its_real_rows_at_creation() {
    let (mut s, mut l) = (session(), log());
    // Two prose rows: the card must land after them, not at row 0.
    l.append_blank(LogItemKind::AssistantMarkdown);
    l.append_blank(LogItemKind::AssistantMarkdown);

    let effects = step_started(&mut s, &mut l, "t1");

    let card = &s.tools().active[0];
    let rows = card.output.visual_rows(false);
    assert_eq!(
        card.phys_idx,
        l.items.len() - rows,
        "card owns the tail rows"
    );
    assert!(card.phys_idx > 0, "a card is never born at row 0");
    assert!(effects.card_rows_changed, "the host must re-pin the tail");
}

/// A queued card flips to running in place: its rows may change height but
/// they never move.
#[test]
fn a_queued_card_flips_to_running_without_moving() {
    let (mut s, mut l) = (session(), log());
    s.apply(
        &AgentUpdate::StepQueued {
            idx: 0,
            tool_id: "t1".into(),
            tool_name: "read_file".into(),
            arg_summary: "main.rs".into(),
            arg_full: "main.rs".into(),
            presentation: ToolPresentationInfo::generic("read_file"),
        },
        &mut l,
    );
    let phys_idx = s.tools().active[0].phys_idx;
    assert_eq!(s.tools().active[0].output.phase, ToolPhase::Queued);

    step_started(&mut s, &mut l, "t1");

    assert_eq!(s.tools().active.len(), 1, "the queued card is reused");
    assert_eq!(s.tools().active[0].phys_idx, phys_idx);
    assert_eq!(s.tools().active[0].output.phase, ToolPhase::Running);
}

/// A restarted `tool_id` is a new invocation: its previous rows go away and
/// the new card takes fresh ones, so the log never keeps a stale card.
#[test]
fn a_restart_releases_the_stale_cards_rows() {
    let (mut s, mut l) = (session(), log());
    step_started(&mut s, &mut l, "t1");
    let before = l.items.len();

    step_started(&mut s, &mut l, "t1");

    assert_eq!(s.tools().active.len(), 1, "the stale card is replaced");
    let rows = s.tools().active[0].output.visual_rows(false);
    assert_eq!(
        l.items.len(),
        before,
        "the new card re-uses exactly the rows the old one released"
    );
    assert_eq!(s.tools().active[0].phys_idx, l.items.len() - rows);
}

/// Live output grows the card in place and reports the shift, so the host's
/// own anchors (code cards, the loading row) move with it.
#[test]
fn live_output_grows_the_card_and_reports_the_shift() {
    let (mut s, mut l) = (session(), log());
    step_started(&mut s, &mut l, "t1");
    let phys_idx = s.tools().active[0].phys_idx;
    let before_rows = s.tools().active[0].output.visual_rows(false);

    let effects = progress(&mut s, &mut l, "t1", "one\ntwo\nthree\nfour\n");

    let after_rows = s.tools().active[0].output.visual_rows(false);
    assert!(after_rows >= before_rows);
    assert_eq!(s.tools().active[0].phys_idx, phys_idx, "the card stays put");
    assert_eq!(
        l.items.len(),
        phys_idx + after_rows,
        "the log grew by exactly the card's growth"
    );
    if after_rows > before_rows {
        assert_eq!(
            effects.row_shifts,
            vec![RowShift {
                at: phys_idx + before_rows,
                delta: (after_rows - before_rows) as isize,
            }],
            "the host is told where the rows went in"
        );
    }
}

/// Finalizing keeps the anchor and resizes to the finished card's height.
#[test]
fn finalize_keeps_the_anchor_and_resizes_the_rows() {
    let (mut s, mut l) = (session(), log());
    step_started(&mut s, &mut l, "t1");
    let phys_idx = s.tools().active[0].phys_idx;

    finish(&mut s, &mut l, "t1", "done");

    assert!(s.tools().active.is_empty());
    let block = &s.tools().blocks[0];
    assert_eq!(block.phys_idx, phys_idx, "the finished card keeps its rows");
    assert_eq!(
        l.items.len(),
        phys_idx + block.output.visual_rows(false),
        "the log holds exactly the finished card's rows"
    );
}

/// A finalize with no live card (a restart) allocates rows instead of
/// resizing — the case the old outbox flagged as `had_active: false`.
#[test]
fn a_finalize_without_a_live_card_allocates_rows() {
    let (mut s, mut l) = (session(), log());

    finish(&mut s, &mut l, "ghost", "done");

    let block = &s.tools().blocks[0];
    assert_eq!(
        block.phys_idx, 0,
        "an empty log has no prose to separate the card from, so its rows start at 0"
    );
    assert_eq!(l.items.len(), block.output.visual_rows(false));
}

/// `ToolProgress` rebuilds the output without dropping metadata it cannot
/// re-derive — the `background_run` task id the Background strip reads.
#[test]
fn progress_keeps_metadata_the_rebuild_cannot_derive() {
    let (mut s, mut l) = (session(), log());
    step_started(&mut s, &mut l, "bg1");
    s.apply(
        &AgentUpdate::ToolMeta {
            tool_id: "bg1".into(),
            model: None,
            token_usage: None,
            context_window: None,
            task_id: Some("018f3a2c".into()),
            subagent_id: None,
        },
        &mut l,
    );

    progress(&mut s, &mut l, "bg1", "Compiling ...\n");

    assert_eq!(
        s.tools().active[0].output.task_id.as_deref(),
        Some("018f3a2c"),
        "a live-progress rebuild must keep the task id"
    );
}

/// A failure for a card that is gone is a notice, at the plan position the
/// card would have shown.
#[test]
fn a_failure_without_a_card_reports_the_plan_position() {
    let (mut s, mut l) = (session(), log());
    step_added(&mut s, &mut l, "t1");

    let effects = s.apply(
        &AgentUpdate::StepFailed {
            idx: 7,
            run_id: None,
            tool_id: "t1".into(),
            arg_summary: String::new(),
            error: "boom".into(),
        },
        &mut l,
    );

    let notice = effects.system_messages.join("\n");
    assert!(notice.contains("Step 1 failed"), "got: {notice}");
    assert!(notice.contains("boom"));
}

/// A restarted `tool_id` starts its subagent transcript over: splicing two
/// conversations together would be unreadable.
#[test]
fn a_restart_clears_the_transcript() {
    let (mut s, mut l) = (session(), log());
    step_started(&mut s, &mut l, "sa-1");
    s.apply(
        &AgentUpdate::ToolTranscript {
            tool_id: "sa-1".into(),
            entry: crate::protocol::SubagentTranscriptEntry::Assistant("old".into()),
        },
        &mut l,
    );
    assert_eq!(s.tools().transcripts["sa-1"].entries.len(), 1);

    step_started(&mut s, &mut l, "sa-1");

    assert!(
        s.tools()
            .transcripts
            .get("sa-1")
            .is_none_or(|t| t.entries.is_empty()),
        "a restart must start the conversation over"
    );
}

/// The plan records arrival order, and a card keeps the *first* position a
/// `tool_id` ever had — the same rule the header and every notice use.
#[test]
fn a_restarted_tool_keeps_its_first_plan_position() {
    let (mut s, mut l) = (session(), log());
    step_added(&mut s, &mut l, "t1");
    step_added(&mut s, &mut l, "t1");

    step_started(&mut s, &mut l, "t1");

    assert_eq!(s.plan().steps.len(), 2, "both steps are recorded");
    assert!(
        s.tools().active[0].output.title_raw.starts_with("1. "),
        "card keeps the first position, got: {}",
        s.tools().active[0].output.title_raw
    );
}

/// Cards stack flush against cards, and sit one blank row away from prose.
#[test]
fn card_gaps_follow_the_stacking_rule() {
    let (mut s, mut l) = (session(), log());
    l.append_blank(LogItemKind::AssistantMarkdown);
    l.append_blank(LogItemKind::AssistantMarkdown);

    step_started(&mut s, &mut l, "t1");
    let first = s.tools().active[0].phys_idx;
    assert!(
        l.items[first - 1].raw.is_empty(),
        "a card after prose opens with a blank row"
    );

    let rows = s.tools().active[0].output.visual_rows(false);
    let _ = step_started(&mut s, &mut l, "t2");
    assert_eq!(
        s.tools().active[1].phys_idx,
        first + rows,
        "a card after a card stacks flush"
    );
}

/// The spacing predicates read the cards' real rows, so "is this row a card"
/// cannot be fooled by the blank rows a card happens to paint.
#[test]
fn row_ownership_tracks_every_card_kind() {
    let (mut s, mut l) = (session(), log());
    step_started(&mut s, &mut l, "t1");
    let phys = s.tools().active[0].phys_idx;
    let rows = s.tools().active[0].output.visual_rows(false);

    for row in phys..phys + rows {
        assert!(s.row_owned_by_card(row), "row {row} belongs to the card");
    }
    assert!(!s.row_owned_by_card(phys + rows + 1));
    assert_eq!(
        s.card_row_spans(),
        vec![(phys, rows)],
        "the fold and the renderer read the same spans"
    );
}

/// Stream chunks are parsed, not rendered: the host gets the events.
#[test]
fn stream_chunks_parse_into_events() {
    let (mut s, mut l) = (session(), log());

    let effects = s.apply(&AgentUpdate::StreamChunk("hello\n\n".into()), &mut l);

    assert_eq!(
        effects.stream_events,
        vec![
            StreamEvent::MarkdownParagraph {
                text: "hello".into()
            },
            StreamEvent::Blank,
        ]
    );
    assert!(s.stream().buffer.is_empty());
}

/// An unterminated line stays in the parse state for the host to paint.
#[test]
fn an_unfinished_stream_line_stays_in_state() {
    let (mut s, mut l) = (session(), log());

    let effects = s.apply(&AgentUpdate::StreamChunk("partial".into()), &mut l);

    assert!(effects.stream_events.is_empty());
    assert_eq!(s.stream().buffer, "partial");
}

/// Token/model metadata lands in the one status-bar state.
#[test]
fn usage_and_model_metadata_fill_the_status_bar() {
    let (mut s, mut l) = (session(), log());

    s.apply(
        &AgentUpdate::TokenUsage(TokenUsageInfo {
            prompt: 500,
            completion: 90,
            total: 590,
            prompt_cache_hit_tokens: 50,
            prompt_cache_miss_tokens: 0,
            reasoning_tokens: 20,
        }),
        &mut l,
    );
    s.apply(
        &AgentUpdate::TurnStats {
            run_id: None,
            turns_taken: 3,
            max_turns: Some(50),
        },
        &mut l,
    );

    assert_eq!(s.status_bar().token_total, 590);
    assert_eq!(s.status_bar().token_reasoning, 20);
    assert_eq!(s.status_bar().turn_llm, 3);
    assert_eq!(s.status_bar().turn_llm_cap, Some(50));
}

/// A language switch reaches every panel that formats text, through one
/// snapshot.
#[test]
fn one_locale_reaches_every_panel() {
    let (mut s, mut l) = (session(), log());
    let zh = Messages::by_language(Language::Chinese);
    s.set_messages(zh);

    let effects = s.apply(
        &AgentUpdate::StepFailed {
            idx: 0,
            run_id: None,
            tool_id: "ghost".into(),
            arg_summary: String::new(),
            error: "boom".into(),
        },
        &mut l,
    );

    assert_eq!(s.messages().step_failed_tmpl, zh.step_failed_tmpl);
    assert!(!effects.system_messages.is_empty());
    assert!(
        effects.system_messages[0].starts_with('✗') && effects.system_messages[0].contains("失败"),
        "the notice speaks the new locale: {:?}",
        effects.system_messages
    );
}

/// Thinking cards are the host's (they need markdown rendering), so the
/// session only reports that it does not touch their rows.
#[test]
fn thinking_updates_do_not_allocate_card_rows() {
    let (s, _l) = (session(), log());
    assert!(!s.needs_stream_flush(&AgentUpdate::ThinkingChunk(ThinkingChunk::Started)));
    assert!(s.needs_stream_flush(&AgentUpdate::StepStarted {
        idx: 0,
        tool_id: "t1".into(),
        tool_name: "read_file".into(),
        arg_summary: String::new(),
        arg_full: String::new(),
        presentation: ToolPresentationInfo::generic("read_file"),
    }));
}

/// A finish for a card this session never saw is a notice, not a row edit —
/// and a notice must not flush the streaming tail, because that flush also
/// closes a live thinking card (a background child's `BackgroundTaskFinished`
/// arrives mid-reasoning).
#[test]
fn a_finish_for_an_unknown_card_does_not_flush_the_stream() {
    let (s, _l) = (session(), log());
    assert!(!s.needs_stream_flush(&AgentUpdate::BackgroundTaskFinished {
        tool_id: "ghost".into(),
        success: true,
        message: "done".into(),
        output: String::new(),
    }));
    assert!(!s.needs_stream_flush(&AgentUpdate::SubagentFinished {
        tool_id: "ghost".into(),
        child_id: "c1".into(),
        success: true,
        summary: "ok".into(),
    }));
}

/// A background task that finished before this process saw its card is a
/// notice, not a silently dropped outcome.
#[test]
fn a_background_finish_without_a_card_reports_a_notice() {
    let (mut s, mut l) = (session(), log());

    let effects = s.apply(
        &AgentUpdate::BackgroundTaskFinished {
            tool_id: "ghost".into(),
            success: false,
            message: "gone".into(),
            output: String::new(),
        },
        &mut l,
    );

    assert!(matches!(effects.row_shifts.as_slice(), []));
    assert!(
        effects.system_messages[0].contains('✗') && effects.system_messages[0].contains("gone")
    );
}
