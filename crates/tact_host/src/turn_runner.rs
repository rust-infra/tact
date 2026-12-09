//! Shared user-turn execution policy for interactive hosts and headless CLI.
//!
//! Owns the full turn lifecycle above one kernel activation: turn-start reset,
//! user-message expansion, vision capability check, empty-turn continuation
//! retries, `MaxTokens` truncation reporting, `Stop` hook continuations, and
//! `TaskCompleted` hooks.

use std::path::Path;

use tact::{Agent, AgentLoopOutcome, AgentLoopStop, extract_text, hook::HookControl};
use tact_llm::{Message, Role};
use tact_protocol::{AgentErrorKind, AgentUpdate, TRY_AGAIN_PROMPT};

use crate::user_message::build_user_message;

/// Maximum `Stop`-hook continuation fragments allowed in one user turn.
const MAX_STOP_CONTINUATIONS: u32 = 4;

/// Maximum automatic retries when the provider ends a turn without writing text.
const MAX_EMPTY_TURN_RETRIES: u32 = 2;

/// Terminal outcome of one user-submitted turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnOutcome {
    /// Turn finished normally (and emitted `AgentUpdate::TaskComplete` when
    /// the transcript ended with a message). Carries the final message text.
    Completed(Option<String>),
    /// Turn stopped due to user cancellation (`AgentUpdate::TaskCancelled`).
    Cancelled,
    /// Turn failed (`AgentUpdate::Error` already emitted to the agent's sink).
    Failed(AgentErrorKind),
}

/// Execute one user turn with full retry, truncation, vision, and hook policy.
///
/// When `begin_turn` is `true`, resets the session cancel controller before
/// building the user message; callers that already called
/// [`Agent::begin_user_turn`] prior to spawning pass `false` so an immediate
/// cancel cannot be cleared.
pub async fn run_user_turn(
    agent: &mut Agent,
    task: &str,
    image_work_dir: &Path,
    begin_turn: bool,
) -> TurnOutcome {
    agent.tool_use_counter = 0;
    if begin_turn {
        agent.begin_user_turn();
    }

    let task_message = build_user_message(task, image_work_dir).await;

    // Text-only models reject `image_url` parts; fail fast before hitting the wire.
    if task_message.has_images() && !tact::config::supports_vision() {
        let model = tact_llm::get_provider().model;
        let kind = AgentErrorKind::Other(format!(
            "Image attachments are not supported by {model}. \
             The current model does not accept image input."
        ));
        agent.emit_update(AgentUpdate::Error(kind.clone()));
        return TurnOutcome::Failed(kind);
    }

    let mut task_message = Some(task_message);
    let mut stop_continuations = 0u32;
    let mut empty_turn_retries = 0u32;
    loop {
        match agent.agent_loop_detailed(task_message.take()).await {
            Ok(outcome) if outcome.stop == AgentLoopStop::EmptyTurn && !agent.is_cancelled() => {
                if empty_turn_retries < MAX_EMPTY_TURN_RETRIES {
                    empty_turn_retries += 1;
                    agent.emit_update(AgentUpdate::Info(format!(
                        "[Recovery] empty turn \
                         ({empty_turn_retries}/{MAX_EMPTY_TURN_RETRIES}): retrying with \
                         the continuation prompt"
                    )));
                    task_message = Some(Message::new_text(Role::User, TRY_AGAIN_PROMPT));
                    continue;
                }
                let kind = AgentErrorKind::Other(format!(
                    "the model ended the turn without writing an answer; nothing was \
                     produced, even after {MAX_EMPTY_TURN_RETRIES} automatic retries"
                ));
                agent.emit_update(AgentUpdate::Error(kind.clone()));
                return TurnOutcome::Failed(kind);
            }
            Ok(outcome) if !agent.is_cancelled() => {
                if outcome.stop == AgentLoopStop::MaxTokens {
                    let kind = AgentErrorKind::Truncated(truncated_turn_message(outcome));
                    agent.emit_update(AgentUpdate::Error(kind.clone()));
                    return TurnOutcome::Failed(kind);
                }
                match agent.dispatch_stop_hooks().await {
                    Ok(HookControl::Block(reason))
                        if stop_continuations < MAX_STOP_CONTINUATIONS =>
                    {
                        stop_continuations += 1;
                        agent.emit_update(AgentUpdate::Info(format!(
                            "[Stop hook] continuing: {reason}"
                        )));
                        task_message = Some(Message::new_text(Role::User, reason));
                        continue;
                    }
                    Ok(HookControl::Block(reason)) => {
                        agent.emit_update(AgentUpdate::Info(format!(
                            "[Stop hook] continuation limit reached; stopping: {reason}"
                        )));
                    }
                    Ok(HookControl::Continue | HookControl::Allow) | Err(_) => {}
                }
                let final_text = agent
                    .context()
                    .last()
                    .map(|last| extract_text(&last.content));
                if let Some(text) = &final_text {
                    agent.emit_update(AgentUpdate::TaskComplete(text.clone()));
                }
                if let Err(error) = agent.dispatch_task_completed_hooks().await {
                    agent.emit_update(AgentUpdate::Info(format!(
                        "[TaskCompleted hook failed] {error}"
                    )));
                }
                return TurnOutcome::Completed(final_text);
            }
            Ok(_) => {
                agent.emit_update(AgentUpdate::TaskCancelled);
                return TurnOutcome::Cancelled;
            }
            Err(error) => {
                let kind = turn_failure_kind(agent, &error);
                agent.emit_update(AgentUpdate::Error(kind.clone()));
                return TurnOutcome::Failed(kind);
            }
        }
    }
}

/// What the reader sees when a reply was cut off by the output limit.
pub(crate) fn truncated_turn_message(outcome: AgentLoopOutcome) -> String {
    format!(
        "Response truncated: the model hit the output token limit after {} turn(s), and the \
         automatic continuation retries were exhausted, so the rest of the answer was never \
         produced. Raise the limit (Settings → Max tokens, or --max-tokens), narrow the request, \
         or reply \"continue\" to resume where it stopped.",
        outcome.turns
    )
}

/// Classify a failed turn into the protocol error variant frontends render.
pub(crate) fn turn_failure_kind(agent: &Agent, error: &anyhow::Error) -> AgentErrorKind {
    let Some(model_error) = tact::recovery::model_error_of(error) else {
        return AgentErrorKind::Other(error.to_string());
    };
    let metadata = agent.provider_metadata();
    let advice = tact::recovery::model_failure_advice(model_error, metadata.as_ref());
    let message = match advice.action {
        Some(action) => format!("{}. {}", capitalize_first(&advice.headline), action),
        None => capitalize_first(&advice.headline),
    };
    if model_error.kind == tact_llm::ModelErrorKind::Refused {
        AgentErrorKind::Refused(message)
    } else {
        AgentErrorKind::Other(message)
    }
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}
