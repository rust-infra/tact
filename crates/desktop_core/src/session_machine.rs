//! Pure in-process session state machine over `HostEvent` batches.
//!
//! Concentrates run-lifecycle transitions (`SessionPhase`, `RunPhase`,
//! failure-banner construction with preserved `retryable`, queue-pause flags,
//! and transcript reduction) behind one deterministic seam and returns typed
//! [`HostBatchEffect`]s for `DesktopActor` to execute.

use std::sync::Arc;

use tact_catalog::CatalogLocale;
use tact_host::HostEvent;
use tact_protocol::{AgentErrorKind, AgentUpdate, PermissionMode, ThinkingChunk};

use crate::{
    DesktopState, FailureKind, FailureView, PermissionModeView, ReaderRequest, RowId, RunPhase,
    SectionMask, SessionPhase,
    transcript::{CoalescedUpdate, coalesce},
};

/// Context supplied to one [`SessionStateMachine::apply_host_batch`] step.
#[derive(Clone, Debug)]
pub(crate) struct HostBatchContext {
    pub parked_drain: bool,
    pub restore_failure: Option<FailureView>,
    pub host_permission_mode: PermissionModeView,
}

/// Typed side-effect intents returned by [`SessionStateMachine::apply_host_batch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HostBatchEffect {
    /// Emit an urgent `OpenReader` desktop effect (`PopupMarkdown` while visible).
    OpenReader(ReaderRequest),
    /// Re-apply permission mode and sync background tasks after `HostEvent::Ready`.
    SyncReadyHost(PermissionMode),
    /// Reconcile pending gates immediately before publishing (`RequestSelect` arrived).
    ReconcileGatesImmediate,
    /// Fetch and publish the extension snapshot after `HostEvent::Ready`.
    LoadExtensions,
    /// Publish dirty transcript rows and updated snapshot sections.
    Publish {
        dirty_rows: Vec<RowId>,
        sections: SectionMask,
    },
    /// Attempt to pop and submit the next queued user prompt.
    FlushQueue,
    /// Reload the project's persisted session list.
    RefreshSessions,
}

pub(crate) struct SessionStateMachine;

impl SessionStateMachine {
    /// Reduce one drained batch of [`HostEvent`]s into `state` atomically and
    /// return the ordered side-effect plan for the actor shell.
    pub(crate) fn apply_host_batch(
        state: &mut DesktopState,
        events: Vec<HostEvent>,
        ctx: &HostBatchContext,
    ) -> Vec<HostBatchEffect> {
        let mut effects = Vec::new();
        let mut agent_updates = Vec::new();
        let mut account_updates = Vec::new();
        let mut force_publish = false;
        let mut run_finished = false;
        let mut run_cancelled = false;
        let mut run_failed = false;
        let mut kernel_failure_message: Option<String> = None;
        let mut kernel_failure_retryable: Option<bool> = None;
        let mut driver_error: Option<(String, bool)> = None;
        let mut became_ready = false;
        let mut gates_hinted = false;

        for event in events {
            match event {
                HostEvent::Agent(update) => {
                    let update = *update;
                    gates_hinted |= matches!(
                        &update,
                        AgentUpdate::RequestSelect { .. } | AgentUpdate::RequestMultiSelect { .. }
                    );
                    if let AgentUpdate::PopupMarkdown { title, source } = &update
                        && !ctx.parked_drain
                    {
                        effects.push(HostBatchEffect::OpenReader(ReaderRequest {
                            title: Arc::from(title.as_str()),
                            markdown: Arc::from(source.as_str()),
                        }));
                    }
                    match &update {
                        AgentUpdate::RunFailed {
                            retryable, message, ..
                        } => {
                            kernel_failure_retryable = Some(*retryable);
                            if let Some(message) = message {
                                kernel_failure_message = Some(message.clone());
                            }
                        }
                        AgentUpdate::Error(kind) => {
                            run_failed = true;
                            driver_error = Some((kind.to_string(), default_error_retryable(kind)));
                        }
                        AgentUpdate::TaskComplete(_) | AgentUpdate::TaskIdle => {
                            run_finished = true;
                        }
                        AgentUpdate::TaskCancelled => {
                            run_cancelled = true;
                        }
                        _ => {}
                    }
                    agent_updates.push(update);
                }
                HostEvent::Account(update) => account_updates.push(update),
                HostEvent::Ready => {
                    if let Some(failure) = ctx.restore_failure.clone() {
                        state.failure = Some(failure);
                        state.session.phase = SessionPhase::Failed {
                            reason: Arc::from(localized(
                                state.language,
                                "Session restore failed",
                                "会话恢复失败",
                            )),
                        };
                        state.runtime.current_phase = RunPhase::Failed;
                    } else {
                        state.session.phase = SessionPhase::Ready;
                        state.runtime.current_phase = RunPhase::Idle;
                        state.failure = None;
                    }
                    let mode = match ctx.host_permission_mode {
                        PermissionModeView::Default => PermissionMode::Default,
                        PermissionModeView::Plan => PermissionMode::Plan,
                        PermissionModeView::Auto => PermissionMode::Auto,
                    };
                    effects.push(HostBatchEffect::SyncReadyHost(mode));
                    became_ready = ctx.restore_failure.is_none();
                    force_publish = true;
                }
                HostEvent::StartupFailed(failure) => {
                    state.session.phase = SessionPhase::Failed {
                        reason: Arc::from(format!("{failure:?}")),
                    };
                    state.failure = Some(FailureView::from_host(failure, state.language));
                    state.runtime.current_phase = RunPhase::Failed;
                    force_publish = true;
                }
                HostEvent::Disconnected => {
                    if !matches!(state.session.phase, SessionPhase::Failed { .. }) {
                        let reason =
                            localized(state.language, "Runtime disconnected", "运行时已断开");
                        state.mark_disconnected(reason);
                    }
                    force_publish = true;
                }
            }
        }

        let had_agent_updates = !agent_updates.is_empty();
        let outcome = if had_agent_updates {
            state.apply_agent_batch(agent_updates)
        } else {
            crate::state::AgentBatchOutcome::default()
        };
        run_finished |= outcome.matched_finished;
        run_failed |= outcome.matched_failed;

        if had_agent_updates && outcome.dirty_rows.is_empty() {
            force_publish = true;
        }
        if gates_hinted {
            effects.push(HostBatchEffect::ReconcileGatesImmediate);
        }
        if !account_updates.is_empty() {
            for update in account_updates {
                state.apply_account_update(update);
            }
            force_publish = true;
        }

        if run_finished || run_cancelled || run_failed {
            state.runtime.current_phase = if run_failed {
                RunPhase::Failed
            } else {
                RunPhase::Idle
            };
            state.session.phase = SessionPhase::Ready;
            state.runtime.queue_paused |= run_cancelled;
        }

        if run_failed {
            let banner = match driver_error {
                Some((message, fallback_retryable)) => Some((
                    message,
                    kernel_failure_retryable.unwrap_or(fallback_retryable),
                )),
                None => kernel_failure_message
                    .map(|message| (message, kernel_failure_retryable.unwrap_or(false))),
            };
            if let Some((message, retryable)) = banner {
                state.failure = Some(FailureView {
                    kind: FailureKind::Other,
                    message: Arc::from(message.as_str()),
                    retryable,
                    retry_label: retryable
                        .then(|| Arc::from(localized(state.language, "Retry", "重试"))),
                });
                force_publish = true;
            }
        }

        if became_ready {
            effects.push(HostBatchEffect::LoadExtensions);
        }

        if !outcome.dirty_rows.is_empty() || force_publish {
            let sections = if force_publish {
                SectionMask::SESSION
                    .union(SectionMask::TRANSCRIPT)
                    .union(SectionMask::INSPECTOR)
                    .union(SectionMask::GATES)
                    .union(SectionMask::COMMANDS)
                    .union(SectionMask::EXTENSIONS)
                    .union(SectionMask::FAILURE)
            } else {
                SectionMask::TRANSCRIPT
            };
            effects.push(HostBatchEffect::Publish {
                dirty_rows: outcome.dirty_rows,
                sections,
            });
        }

        if (run_finished && !run_cancelled && !run_failed) || became_ready {
            effects.push(HostBatchEffect::FlushQueue);
        }
        if run_finished || run_failed {
            effects.push(HostBatchEffect::RefreshSessions);
        }

        effects
    }
}

/// Coalesce high-frequency streaming deltas in `updates` back into normalized
/// `AgentUpdate` items so `DesktopState` and `TranscriptReducer` advance in a
/// single pass.
pub(crate) fn coalesce_agent_updates(
    updates: impl IntoIterator<Item = AgentUpdate>,
) -> Vec<AgentUpdate> {
    coalesce(updates)
        .into_iter()
        .map(|item| match item {
            CoalescedUpdate::Stream(text) => AgentUpdate::StreamChunk(text),
            CoalescedUpdate::ThinkingDelta(text) => {
                AgentUpdate::ThinkingChunk(ThinkingChunk::Delta(text))
            }
            CoalescedUpdate::ToolProgress {
                run_id,
                tool_id,
                chunks,
            } => AgentUpdate::ToolProgress {
                run_id,
                tool_id,
                chunks,
            },
            CoalescedUpdate::Other(update) => update,
        })
        .collect()
}

const fn default_error_retryable(kind: &AgentErrorKind) -> bool {
    matches!(kind, AgentErrorKind::Truncated(_))
}

fn localized<'a>(locale: CatalogLocale, en: &'a str, zh: &'a str) -> &'a str {
    match locale {
        CatalogLocale::En => en,
        CatalogLocale::Zh => zh,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DesktopConfig;

    fn fresh_state() -> (DesktopState, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = DesktopConfig::load(dir.path().join("app-data")).expect("config");
        (DesktopState::new(&cfg), dir)
    }

    fn default_ctx() -> HostBatchContext {
        HostBatchContext {
            parked_drain: false,
            restore_failure: None,
            host_permission_mode: PermissionModeView::Default,
        }
    }

    #[test]
    fn retryable_kernel_failure_keeps_retry_decision_when_driver_error_follows() {
        let (mut state, _dir) = fresh_state();
        let effects = SessionStateMachine::apply_host_batch(
            &mut state,
            vec![
                HostEvent::agent(AgentUpdate::RunStarted {
                    run_id: "run-1".into(),
                }),
                HostEvent::agent(AgentUpdate::TurnStats {
                    run_id: Some("run-1".into()),
                    turns_taken: 1,
                    max_turns: None,
                }),
                HostEvent::agent(AgentUpdate::RunFailed {
                    run_id: "run-1".into(),
                    retryable: true,
                    message: Some("raw stream reset".into()),
                }),
                HostEvent::agent(AgentUpdate::Error(AgentErrorKind::Other(
                    "OpenAI dropped the stream; click Retry.".into(),
                ))),
            ],
            &default_ctx(),
        );

        assert_eq!(state.runtime.current_phase, RunPhase::Failed);
        let failure = state.failure.as_ref().expect("failure banner");
        assert_eq!(
            failure.message.as_ref(),
            "OpenAI dropped the stream; click Retry."
        );
        assert!(
            failure.retryable,
            "driver Error prose must preserve the kernel's retryable=true decision"
        );
        assert_eq!(failure.retry_label.as_deref(), Some("Retry"));
        assert!(effects.contains(&HostBatchEffect::RefreshSessions));
        assert!(!effects.contains(&HostBatchEffect::FlushQueue));
    }

    #[test]
    fn permanent_kernel_failure_stays_non_retryable_when_driver_error_follows() {
        let (mut state, _dir) = fresh_state();
        SessionStateMachine::apply_host_batch(
            &mut state,
            vec![
                HostEvent::agent(AgentUpdate::RunStarted {
                    run_id: "run-1".into(),
                }),
                HostEvent::agent(AgentUpdate::TurnStats {
                    run_id: Some("run-1".into()),
                    turns_taken: 1,
                    max_turns: None,
                }),
                HostEvent::agent(AgentUpdate::RunFailed {
                    run_id: "run-1".into(),
                    retryable: false,
                    message: None,
                }),
                HostEvent::agent(AgentUpdate::Error(AgentErrorKind::Other(
                    "Invalid API key".into(),
                ))),
            ],
            &default_ctx(),
        );

        let failure = state.failure.as_ref().expect("failure banner");
        assert_eq!(failure.message.as_ref(), "Invalid API key");
        assert!(!failure.retryable);
        assert!(failure.retry_label.is_none());
    }

    #[test]
    fn ready_event_emits_sync_extensions_publish_and_queue_flush() {
        let (mut state, _dir) = fresh_state();
        let effects = SessionStateMachine::apply_host_batch(
            &mut state,
            vec![HostEvent::Ready],
            &default_ctx(),
        );

        assert_eq!(state.session.phase, SessionPhase::Ready);
        assert_eq!(state.runtime.current_phase, RunPhase::Idle);
        assert!(effects.contains(&HostBatchEffect::SyncReadyHost(PermissionMode::Default)));
        assert!(effects.contains(&HostBatchEffect::LoadExtensions));
        assert!(effects.contains(&HostBatchEffect::FlushQueue));
    }
}
