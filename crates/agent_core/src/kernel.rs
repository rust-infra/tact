use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::future::{BoxFuture, Either, select};
use futures_util::stream::FuturesUnordered;
use tact_agent_api::{
    AgentContentBlock, AgentEvent, AgentMessage, AgentNotice, AgentRole, AgentState, CancelToken,
    CompactionEvent, CompactionKind, CompactionOutcome, CompactionRequest, ContextError,
    ContextPreparation, ContextReplacement, ContextView, CursorUpdate, GateDecision,
    HostYieldReason, MessageDelta, MessageOrigin, MessageRange, ModelCallKind, ModelCapabilities,
    ModelCursor, ModelError, ModelErrorKind, ModelEvent, ModelPort, ModelRequest, ModelResponse,
    PreparationDecision, RecoveryStats, RequestPlan, ResolvedToolCall, RunContext, RunInput,
    RunOutcome, RunPhase, RunStop, SessionRef, SessionStateSnapshot, StopReason, StoreError,
    ToolCall, ToolDirective, ToolError, ToolExecutionContext, ToolExecutionError,
    ToolExecutionErrorKind, ToolExecutionResult, ToolExecutionStatus, ToolGateContext,
    ToolGateError, ToolOutputChunk, ToolProgressSink, ToolResultStatus, ToolSnapshot, UsageError,
    UsageRecord,
};

use crate::deps::{AgentKernel, KernelError};
use crate::model_scope::{ObservedCall, ObservedModelPort};
use crate::recovery::{
    MAX_CONTINUATION_ATTEMPTS, MAX_TRANSPORT_ATTEMPTS, backoff_delay, continuation_message,
};
use crate::scheduling::waves_grouped;
use crate::state::apply_cursor;

const CANCELLED_RESULT: &str = "Cancelled by user";
const REFUSED_RESULT: &str = "Not executed: the model refused this request";
const TRUNCATED_RESULT: &str = "Not executed: output was truncated before this tool ran";
const UNKNOWN_STOP_RESULT: &str =
    "Not executed: the model turn ended with an unsupported stop reason";
const TURN_ENDED_RESULT: &str = "Not executed: the model ended the turn before this tool ran";
const INTERRUPTED_RESULT: &str = "Activation interrupted before result commit";

enum ModelAttempt {
    Complete {
        response: Box<ModelResponse>,
        call: Box<ObservedCall>,
    },
    Overflow(ModelError),
    Error(ModelError),
    Cancelled,
}

#[derive(Debug, Clone, Copy)]
enum DispatchTerminal {
    Cancelled,
    CompleteRun,
    YieldToHost,
}

struct ToolDispatchOutcome {
    terminal: Option<DispatchTerminal>,
    compaction: Option<CompactionRequest>,
    tool_calls: u64,
}

struct ToolSlot {
    raw: ToolCall,
    resolved: Option<ResolvedToolCall>,
    permission_label: Option<String>,
    result: Option<ToolExecutionResult>,
}

struct KernelProgressSink {
    run_id: tact_agent_api::RunId,
    call_id: String,
    events: crate::deps::EventBus,
}

struct RunPreparationContext<'a> {
    session: &'a SessionRef,
    raw_inputs: &'a [AgentMessage],
    max_total_turns: Option<u32>,
    run_id: &'a tact_agent_api::RunId,
    model: &'a ObservedModelPort,
    cancel: &'a CancelToken,
}

impl ToolProgressSink for KernelProgressSink {
    fn emit(&self, chunks: Vec<ToolOutputChunk>) {
        if !chunks.is_empty() {
            self.events.emit(AgentEvent::ToolProgress {
                run_id: self.run_id.clone(),
                call_id: self.call_id.clone(),
                chunks,
            });
        }
    }
}

impl AgentKernel {
    pub async fn run(
        &self,
        state: &mut AgentState,
        input: RunInput,
        cancel: CancelToken,
    ) -> Result<RunOutcome, KernelError> {
        let context = input.context();
        let run_id = input.run_id.clone();
        let flush_cancel = cancel.clone();
        let run_kernel = self.with_context(context.clone());
        run_kernel.events.emit(AgentEvent::RunStarted {
            run_id: run_id.clone(),
            session: context.session.clone(),
        });
        let result = run_kernel.run_inner(state, input, cancel, run_id).await;
        match result {
            Ok(outcome) => {
                if let Err(error) = run_kernel
                    .persist_state(state, &context.session, &flush_cancel)
                    .await
                {
                    run_kernel.events.emit(AgentEvent::RunFailed {
                        error: error.info(),
                        run: context,
                    });
                    return Err(error);
                }
                if let Err(error) = run_kernel
                    .wait_usage(run_kernel.deps.usage.flush(), &flush_cancel)
                    .await
                {
                    run_kernel.events.emit(AgentEvent::RunFailed {
                        error: error.info(),
                        run: context,
                    });
                    Err(error)
                } else {
                    run_kernel.events.emit(AgentEvent::RunFinished {
                        outcome: outcome.clone(),
                        run: context,
                    });
                    Ok(outcome)
                }
            }
            Err(KernelError::Cancelled) => {
                let cleanup_cancel = CancelToken::new();
                let _ = run_kernel
                    .persist_state(state, &context.session, &cleanup_cancel)
                    .await;
                let _ = run_kernel
                    .wait_usage(run_kernel.deps.usage.flush(), &cleanup_cancel)
                    .await;
                let outcome =
                    run_kernel.outcome(state, 0, 0, RunStop::Cancelled, &RecoveryStats::default());
                run_kernel.events.emit(AgentEvent::RunFinished {
                    outcome: outcome.clone(),
                    run: context,
                });
                Ok(outcome)
            }
            Err(error) => {
                let _ = run_kernel
                    .wait_usage(run_kernel.deps.usage.flush(), &flush_cancel)
                    .await;
                run_kernel.events.emit(AgentEvent::RunFailed {
                    error: error.info(),
                    run: context,
                });
                Err(error)
            }
        }
    }

    pub async fn compact(
        &self,
        state: &mut AgentState,
        session: &SessionRef,
        run_id: tact_agent_api::RunId,
        request: CompactionRequest,
        cancel: CancelToken,
    ) -> Result<CompactionOutcome, KernelError> {
        let context = RunContext {
            session: session.clone(),
            run_id,
        };
        let run_kernel = self.with_context(context.clone());
        let flush_cancel = cancel.clone();
        run_kernel.events.emit(AgentEvent::RunStarted {
            run_id: context.run_id.clone(),
            session: context.session.clone(),
        });
        let result = async {
            run_kernel.ensure_state(state, session, &cancel).await?;
            let observed = ObservedModelPort::new(
                run_kernel.deps.model.clone(),
                run_kernel.events.clone(),
                context.clone(),
            );
            let outcome = run_kernel
                .compact_state(state, session, request, cancel, &observed)
                .await?;
            run_kernel
                .persist_state(state, session, &flush_cancel)
                .await?;
            run_kernel
                .wait_usage(run_kernel.deps.usage.flush(), &flush_cancel)
                .await?;
            Ok::<_, KernelError>(outcome)
        }
        .await;

        match result {
            Ok(outcome) => {
                let run_outcome =
                    run_kernel.outcome(state, 0, 0, RunStop::Completed, &RecoveryStats::default());
                run_kernel.events.emit(AgentEvent::RunFinished {
                    outcome: run_outcome,
                    run: context,
                });
                Ok(outcome)
            }
            Err(error) => {
                let _ = run_kernel
                    .wait_usage(run_kernel.deps.usage.flush(), &flush_cancel)
                    .await;
                run_kernel.events.emit(AgentEvent::RunFailed {
                    error: error.info(),
                    run: context,
                });
                Err(error)
            }
        }
    }

    async fn ensure_state(
        &self,
        state: &mut AgentState,
        session: &SessionRef,
        cancel: &CancelToken,
    ) -> Result<(), KernelError> {
        if let Some(bound) = &state.session
            && bound != session
        {
            return Err(KernelError::Contract(
                "agent state belongs to a different session".into(),
            ));
        }
        state.session = Some(session.clone());
        if !state.initialized {
            let snapshot = self
                .wait_store(self.deps.transcript.load(session), cancel, RunPhase::Load)
                .await?;
            state.transcript = snapshot.transcript;
            state.cursor = snapshot.cursor;
            if let Some(runtime) = self
                .wait_store(
                    self.deps.transcript.load_state(session),
                    cancel,
                    RunPhase::Load,
                )
                .await?
            {
                if runtime.session != *session {
                    return Err(KernelError::Contract(
                        "stored runtime state belongs to a different session".into(),
                    ));
                }
                state.total_turns = runtime.total_turns;
                state.last_token_total = runtime.last_token_total;
            }
            state.initialized = true;
        }
        self.reconcile_interrupted_tools(state, session, cancel)
            .await?;
        Ok(())
    }

    async fn persist_state(
        &self,
        state: &AgentState,
        session: &SessionRef,
        cancel: &CancelToken,
    ) -> Result<(), KernelError> {
        let snapshot = SessionStateSnapshot {
            session: session.clone(),
            total_turns: state.total_turns,
            last_token_total: state.last_token_total,
        };
        self.wait_store(
            self.deps.transcript.save_state(session, &snapshot),
            cancel,
            RunPhase::Commit,
        )
        .await
    }

    async fn run_inner(
        &self,
        state: &mut AgentState,
        input: RunInput,
        cancel: CancelToken,
        run_id: tact_agent_api::RunId,
    ) -> Result<RunOutcome, KernelError> {
        self.ensure_state(state, &input.session, &cancel).await?;

        if cancel.is_cancelled() {
            return Ok(self.outcome(state, 0, 0, RunStop::Cancelled, &RecoveryStats::default()));
        }

        let run_context = input.context();
        let model = ObservedModelPort::new(
            self.deps.model.clone(),
            self.events.clone(),
            run_context.clone(),
        );
        let mut activation_turns = 0;
        let mut tool_calls = 0;
        let mut recovery = RecoveryStats::default();
        let mut raw_inputs = input.inputs;

        loop {
            if cancel.is_cancelled() {
                return Ok(self.outcome(
                    state,
                    activation_turns,
                    tool_calls,
                    RunStop::Cancelled,
                    &recovery,
                ));
            }

            let preparation = {
                let context = RunPreparationContext {
                    session: &input.session,
                    raw_inputs: &raw_inputs,
                    max_total_turns: input.max_total_turns,
                    run_id: &run_id,
                    model: &model,
                    cancel: &cancel,
                };
                let decision = self.prepare_run_loop(state, &context).await?;
                self.record_context_model_calls(&model, &cancel).await?;
                decision
            };

            match preparation {
                PreparationDecision::Block(stop) => {
                    return Ok(self.outcome(state, activation_turns, tool_calls, stop, &recovery));
                }
                PreparationDecision::Compact { .. } => {
                    return Err(KernelError::Contract(
                        "prepare_run_loop returned a compact decision".into(),
                    ));
                }
                PreparationDecision::Continue(preparation) => {
                    self.apply_context_preparation(state, &input.session, preparation, &cancel)
                        .await?;
                }
            }
            raw_inputs.clear();

            if let Some(max) = input.max_total_turns
                && state.total_turns >= max
            {
                self.events.emit(AgentEvent::Notice {
                    notice: AgentNotice::TurnLimitReached { max },
                });
                return Ok(self.outcome(
                    state,
                    activation_turns,
                    tool_calls,
                    RunStop::MaxTurns,
                    &recovery,
                ));
            }

            let request_plan = {
                let capabilities = self.deps.model.capabilities();
                let decision = self
                    .prepare_request_loop(
                        state,
                        &input.session,
                        input.max_total_turns,
                        &capabilities,
                        &model,
                        &cancel,
                    )
                    .await?;
                self.record_context_model_calls(&model, &cancel).await?;
                decision
            };

            let request_plan = match request_plan {
                PreparationDecision::Block(stop) => {
                    return Ok(self.outcome(state, activation_turns, tool_calls, stop, &recovery));
                }
                PreparationDecision::Compact { .. } => {
                    return Err(KernelError::Contract(
                        "prepare_request_loop returned a compact decision".into(),
                    ));
                }
                PreparationDecision::Continue(plan) => plan,
            };

            self.append_messages(
                state,
                &input.session,
                &request_plan.appended_messages,
                &cancel,
            )
            .await?;

            if cancel.is_cancelled() {
                return Ok(self.outcome(
                    state,
                    activation_turns,
                    tool_calls,
                    RunStop::Cancelled,
                    &recovery,
                ));
            }

            let tools = self
                .deps
                .tools
                .refresh(cancel.clone())
                .await
                .map_err(|error| KernelError::Tool(error.to_string()))?;
            let remaining_turns = input
                .max_total_turns
                .map(|max| max.saturating_sub(state.total_turns));

            let model_request = self.build_model_request(&request_plan, &tools);
            let cursor = request_plan
                .request
                .cursor
                .clone()
                .or_else(|| state.cursor.clone());

            if cancel.is_cancelled() {
                return Ok(self.outcome(
                    state,
                    activation_turns,
                    tool_calls,
                    RunStop::Cancelled,
                    &recovery,
                ));
            }

            state.total_turns = state.total_turns.saturating_add(1);
            activation_turns = activation_turns.saturating_add(1);
            self.events.emit(AgentEvent::TurnStarted {
                run_id: run_id.clone(),
                turn: state.total_turns,
                activation_turn: activation_turns,
                max_total_turns: input.max_total_turns,
            });

            let attempt = self
                .run_model_attempt(&model, model_request, cursor, &cancel, &mut recovery)
                .await;
            let (response, observed_call) = match attempt {
                ModelAttempt::Cancelled => {
                    return Ok(self.outcome(
                        state,
                        activation_turns,
                        tool_calls,
                        RunStop::Cancelled,
                        &recovery,
                    ));
                }
                ModelAttempt::Overflow(error) => {
                    recovery.compact_attempts = recovery.compact_attempts.saturating_add(1);
                    let outcome = self
                        .compact_state(
                            state,
                            &input.session,
                            CompactionRequest::Recovery { focus: None },
                            cancel.clone(),
                            &model,
                        )
                        .await?;
                    if matches!(outcome, CompactionOutcome::Skipped { .. }) {
                        return Err(KernelError::Model(error));
                    }
                    self.events.emit(AgentEvent::TurnFinished {
                        turn: state.total_turns,
                        activation_turn: activation_turns,
                    });
                    continue;
                }
                ModelAttempt::Error(error) => {
                    return Err(KernelError::Model(error));
                }
                ModelAttempt::Complete { response, call } => (*response, *call),
            };

            let receipt = self
                .wait_store(
                    self.deps.transcript.append(
                        &input.session,
                        &response.message,
                        response.cursor.clone(),
                    ),
                    &CancelToken::new(),
                    RunPhase::Commit,
                )
                .await?;
            apply_cursor(&mut state.cursor, response.cursor.clone());
            state.transcript.push(response.message.clone());
            self.events.emit(AgentEvent::MessageFinished {
                message_id: response.message_id.clone(),
                message: response.message.clone(),
            });
            self.record_usage(observed_call, Some(receipt.range), &CancelToken::new())
                .await?;
            state.last_token_total = response
                .usage
                .map(|usage| usage.total_tokens)
                .or(state.last_token_total);

            if cancel.is_cancelled() {
                let calls = tool_calls_from_message(&response.message);
                self.persist_synthetic_results(
                    state,
                    &input.session,
                    &calls,
                    &CancelToken::new(),
                    ToolResultStatus::Cancelled,
                    |_| CANCELLED_RESULT.to_owned(),
                )
                .await?;
                self.events.emit(AgentEvent::TurnFinished {
                    turn: state.total_turns,
                    activation_turn: activation_turns,
                });
                return Ok(self.outcome(
                    state,
                    activation_turns,
                    tool_calls,
                    RunStop::Cancelled,
                    &recovery,
                ));
            }

            let calls = tool_calls_from_message(&response.message);
            let max_tokens = matches!(response.stop_reason, StopReason::MaxTokens);
            let continuation_exhausted =
                recovery.continuation_attempts >= MAX_CONTINUATION_ATTEMPTS;
            let execute_calls = matches!(response.stop_reason, StopReason::ToolUse)
                || (max_tokens && !continuation_exhausted);

            if execute_calls && !calls.is_empty() {
                let dispatch = self
                    .execute_tool_calls(
                        state,
                        calls.clone(),
                        &run_context,
                        remaining_turns,
                        cancel.clone(),
                        !max_tokens,
                    )
                    .await?;
                tool_calls = tool_calls.saturating_add(dispatch.tool_calls);
                self.events.emit(AgentEvent::TurnFinished {
                    turn: state.total_turns,
                    activation_turn: activation_turns,
                });

                if let Some(terminal) = dispatch.terminal {
                    let stop = match terminal {
                        DispatchTerminal::Cancelled => RunStop::Cancelled,
                        DispatchTerminal::CompleteRun => RunStop::Completed,
                        DispatchTerminal::YieldToHost => RunStop::YieldToHost {
                            reason: HostYieldReason::NeedsUser,
                        },
                    };
                    return Ok(self.outcome(state, activation_turns, tool_calls, stop, &recovery));
                }

                if let Some(request) = dispatch.compaction {
                    let _ = self
                        .compact_state(state, &input.session, request, cancel.clone(), &model)
                        .await?;
                }

                if max_tokens {
                    recovery.continuation_attempts =
                        recovery.continuation_attempts.saturating_add(1);
                    self.events.emit(AgentEvent::Notice {
                        notice: AgentNotice::Continuation {
                            attempt: recovery.continuation_attempts,
                            max_attempts: MAX_CONTINUATION_ATTEMPTS,
                        },
                    });
                    self.append_continuation(
                        state,
                        &input.session,
                        recovery.continuation_attempts,
                        &cancel,
                    )
                    .await?;
                    continue;
                }

                continue;
            }

            if !calls.is_empty() {
                let (reason, status) = match response.stop_reason {
                    StopReason::Refusal => (REFUSED_RESULT, ToolResultStatus::Failed),
                    StopReason::MaxTokens => (TRUNCATED_RESULT, ToolResultStatus::Failed),
                    StopReason::Unknown { .. } => (UNKNOWN_STOP_RESULT, ToolResultStatus::Failed),
                    _ => (TURN_ENDED_RESULT, ToolResultStatus::Cancelled),
                };
                self.persist_synthetic_results(
                    state,
                    &input.session,
                    &calls,
                    &CancelToken::new(),
                    status,
                    |_| reason.to_owned(),
                )
                .await?;
            }

            self.events.emit(AgentEvent::TurnFinished {
                turn: state.total_turns,
                activation_turn: activation_turns,
            });

            match response.stop_reason {
                StopReason::MaxTokens => {
                    if continuation_exhausted {
                        return Ok(self.outcome(
                            state,
                            activation_turns,
                            tool_calls,
                            RunStop::MaxTokens,
                            &recovery,
                        ));
                    }
                    recovery.continuation_attempts =
                        recovery.continuation_attempts.saturating_add(1);
                    self.events.emit(AgentEvent::Notice {
                        notice: AgentNotice::Continuation {
                            attempt: recovery.continuation_attempts,
                            max_attempts: MAX_CONTINUATION_ATTEMPTS,
                        },
                    });
                    self.append_continuation(
                        state,
                        &input.session,
                        recovery.continuation_attempts,
                        &cancel,
                    )
                    .await?;
                }
                StopReason::Refusal => {
                    // The provider's safety classifier answered 200 with a
                    // refusal. That is a content problem, not a transport or
                    // config one, so the user-facing text says so: retrying
                    // verbatim will refuse again. `Refused` (not `Permanent`)
                    // is what lets an ACP client report `refusal` instead of a
                    // generic failure.
                    return Err(KernelError::Model(ModelError::new(
                        ModelErrorKind::Refused,
                        "the model's safety classifier refused this request \
                         (stop_reason=refusal); rephrase the prompt or switch to a model with \
                         different filters",
                    )));
                }
                StopReason::Unknown { raw } => {
                    return Err(KernelError::Model(ModelError::new(
                        ModelErrorKind::Permanent,
                        format!(
                            "the model returned stop reason {raw:?}, which this build does not \
                             understand; update tact or switch provider"
                        ),
                    )));
                }
                StopReason::ToolUse if calls.is_empty() => {
                    return Err(KernelError::Contract(
                        "model reported tool_use without any tool calls".into(),
                    ));
                }
                StopReason::EndTurn
                | StopReason::StopSequence
                | StopReason::PauseTurn
                | StopReason::ToolUse => {
                    // A steer that arrived after the last request must not be
                    // silently left behind when this turn completes. The next
                    // loop iteration drains it through `prepare_request`.
                    if self.deps.context.has_pending_steers() {
                        continue;
                    }
                    // A turn that produced nothing is not a completion. The
                    // provider can answer with an empty content array and no
                    // stop reason, which the transport normalises to
                    // `end_turn`; reporting `Completed` then tells the caller
                    // the request was handled when there is nothing to read.
                    // `Completed` stays reachable, so nothing downstream has to
                    // change its vocabulary: the run still ends here, and the
                    // caller is told what it actually got.
                    if response.message.is_empty_turn() {
                        return Ok(self.outcome(
                            state,
                            activation_turns,
                            tool_calls,
                            RunStop::EmptyTurn,
                            &recovery,
                        ));
                    }
                    return Ok(self.outcome(
                        state,
                        activation_turns,
                        tool_calls,
                        RunStop::Completed,
                        &recovery,
                    ));
                }
            }
        }
    }

    async fn prepare_run_loop(
        &self,
        state: &mut AgentState,
        context: &RunPreparationContext<'_>,
    ) -> Result<PreparationDecision<ContextPreparation>, KernelError> {
        let capabilities = self.deps.model.capabilities();
        loop {
            if context.cancel.is_cancelled() {
                return Ok(PreparationDecision::Block(RunStop::Cancelled));
            }
            let remaining_turns = context
                .max_total_turns
                .map(|max| max.saturating_sub(state.total_turns));
            let view = ContextView {
                session: context.session,
                transcript: &state.transcript,
                cursor: state.cursor.as_ref(),
                total_turns: state.total_turns,
                max_total_turns: context.max_total_turns,
                last_token_total: state.last_token_total,
                pending_inputs: context.raw_inputs,
                capabilities: &capabilities,
                remaining_turns,
            };
            let decision = self
                .deps
                .context
                .prepare_run(
                    &RunInput {
                        run_id: context.run_id.clone(),
                        session: context.session.clone(),
                        inputs: context.raw_inputs.to_vec(),
                        max_total_turns: context.max_total_turns,
                    },
                    &view,
                    context.model,
                    context.cancel.clone(),
                )
                .await
                .map_err(context_error)?;
            match decision {
                PreparationDecision::Compact {
                    request,
                    if_skipped,
                } => match self
                    .compact_state(
                        state,
                        context.session,
                        request,
                        context.cancel.clone(),
                        context.model,
                    )
                    .await?
                {
                    CompactionOutcome::Replaced(_) => continue,
                    CompactionOutcome::Skipped { .. } => {
                        return Ok(PreparationDecision::Continue(if_skipped));
                    }
                },
                other => return Ok(other),
            }
        }
    }

    async fn prepare_request_loop(
        &self,
        state: &mut AgentState,
        session: &SessionRef,
        max_total_turns: Option<u32>,
        capabilities: &ModelCapabilities,
        model: &ObservedModelPort,
        cancel: &CancelToken,
    ) -> Result<PreparationDecision<RequestPlan>, KernelError> {
        loop {
            if cancel.is_cancelled() {
                return Ok(PreparationDecision::Block(RunStop::Cancelled));
            }
            let remaining_turns = max_total_turns.map(|max| max.saturating_sub(state.total_turns));
            let view = ContextView {
                session,
                transcript: &state.transcript,
                cursor: state.cursor.as_ref(),
                total_turns: state.total_turns,
                max_total_turns,
                last_token_total: state.last_token_total,
                pending_inputs: &[],
                capabilities,
                remaining_turns,
            };
            let decision = self
                .deps
                .context
                .prepare_request(&view, model, cancel.clone())
                .await
                .map_err(context_error)?;
            match decision {
                PreparationDecision::Compact {
                    request,
                    if_skipped,
                } => match self
                    .compact_state(state, session, request, cancel.clone(), model)
                    .await?
                {
                    CompactionOutcome::Replaced(_) => continue,
                    CompactionOutcome::Skipped { .. } => {
                        return Ok(PreparationDecision::Continue(if_skipped));
                    }
                },
                other => return Ok(other),
            }
        }
    }

    async fn apply_context_preparation(
        &self,
        state: &mut AgentState,
        session: &SessionRef,
        preparation: ContextPreparation,
        cancel: &CancelToken,
    ) -> Result<(), KernelError> {
        self.append_messages(state, session, &preparation.inputs, cancel)
            .await?;
        self.append_messages(state, session, &preparation.appended_messages, cancel)
            .await
    }

    async fn append_messages(
        &self,
        state: &mut AgentState,
        session: &SessionRef,
        messages: &[AgentMessage],
        cancel: &CancelToken,
    ) -> Result<(), KernelError> {
        for message in messages {
            self.wait_store(
                self.deps
                    .transcript
                    .append(session, message, CursorUpdate::Unchanged),
                cancel,
                RunPhase::Commit,
            )
            .await?;
            state.transcript.push(message.clone());
        }
        Ok(())
    }

    async fn append_continuation(
        &self,
        state: &mut AgentState,
        session: &SessionRef,
        attempt: u32,
        cancel: &CancelToken,
    ) -> Result<(), KernelError> {
        let message = AgentMessage::text(
            AgentRole::User,
            MessageOrigin::Continuation,
            continuation_message(attempt),
        );
        self.append_messages(state, session, &[message], cancel)
            .await
    }

    fn build_model_request(&self, request: &RequestPlan, tools: &ToolSnapshot) -> ModelRequest {
        let capabilities = self.deps.model.capabilities();
        ModelRequest {
            model: capabilities.model,
            system: request.request.system.clone(),
            messages: request.request.messages.clone(),
            tools: tools.specs.clone(),
            max_output_tokens: capabilities.max_output_tokens,
            options: request.request.options.clone(),
        }
    }

    async fn run_model_attempt(
        &self,
        model: &ObservedModelPort,
        request: ModelRequest,
        cursor: Option<ModelCursor>,
        cancel: &CancelToken,
        recovery: &mut RecoveryStats,
    ) -> ModelAttempt {
        let mut transport_attempts = 0;
        loop {
            if cancel.is_cancelled() {
                return ModelAttempt::Cancelled;
            }
            match model
                .stream(request.clone(), cursor.as_ref(), cancel.clone())
                .await
            {
                Ok(mut stream) => {
                    let aggregated = self.read_model_stream(&mut stream, cancel).await;
                    match aggregated {
                        Ok(response) => {
                            return match model.take_latest() {
                                Some(call) => ModelAttempt::Complete {
                                    response: Box::new(response),
                                    call: Box::new(call),
                                },
                                None => ModelAttempt::Error(ModelError::new(
                                    ModelErrorKind::Permanent,
                                    "observed model call metadata was missing",
                                )),
                            };
                        }
                        Err(error) if error.kind == ModelErrorKind::Transient => {
                            if transport_attempts >= MAX_TRANSPORT_ATTEMPTS {
                                return ModelAttempt::Error(ModelError::new(
                                    ModelErrorKind::Permanent,
                                    error.to_string(),
                                ));
                            }
                            let delay = error
                                .retry_after
                                .unwrap_or_else(|| backoff_delay(transport_attempts));
                            self.emit_recovery_backoff(
                                transport_attempts + 1,
                                MAX_TRANSPORT_ATTEMPTS,
                                delay,
                                &error,
                            );
                            recovery.transport_attempts =
                                recovery.transport_attempts.saturating_add(1);
                            if self.wait_or_cancel(delay, cancel).await {
                                return ModelAttempt::Cancelled;
                            }
                            transport_attempts += 1;
                        }
                        Err(error) if error.kind == ModelErrorKind::ContextOverflow => {
                            return ModelAttempt::Overflow(error);
                        }
                        Err(error) if error.kind == ModelErrorKind::Cancelled => {
                            return ModelAttempt::Cancelled;
                        }
                        Err(error) => {
                            return ModelAttempt::Error(ModelError::new(
                                ModelErrorKind::Permanent,
                                error.to_string(),
                            ));
                        }
                    }
                }
                Err(error) if error.kind == ModelErrorKind::Transient => {
                    if transport_attempts >= MAX_TRANSPORT_ATTEMPTS {
                        return ModelAttempt::Error(ModelError::new(
                            ModelErrorKind::Permanent,
                            error.to_string(),
                        ));
                    }
                    let delay = error
                        .retry_after
                        .unwrap_or_else(|| backoff_delay(transport_attempts));
                    self.emit_recovery_backoff(
                        transport_attempts + 1,
                        MAX_TRANSPORT_ATTEMPTS,
                        delay,
                        &error,
                    );
                    recovery.transport_attempts = recovery.transport_attempts.saturating_add(1);
                    if self.wait_or_cancel(delay, cancel).await {
                        return ModelAttempt::Cancelled;
                    }
                    transport_attempts += 1;
                }
                Err(error) if error.kind == ModelErrorKind::ContextOverflow => {
                    return ModelAttempt::Overflow(error);
                }
                Err(error) if error.kind == ModelErrorKind::Cancelled => {
                    return ModelAttempt::Cancelled;
                }
                Err(error) => {
                    return ModelAttempt::Error(ModelError::new(
                        ModelErrorKind::Permanent,
                        error.to_string(),
                    ));
                }
            }
        }
    }

    async fn read_model_stream(
        &self,
        stream: &mut tact_agent_api::ModelStream,
        cancel: &CancelToken,
    ) -> Result<ModelResponse, ModelError> {
        let mut started_id: Option<String> = None;
        let mut terminal: Option<ModelResponse> = None;
        let mut thinking_open = false;

        while let Some(item) = stream.next().await {
            if terminal.is_some() {
                return Err(ModelError::new(
                    ModelErrorKind::Permanent,
                    "model stream emitted an event after its terminal response",
                ));
            }
            let event = match item {
                Ok(event) => event,
                Err(error) => {
                    if cancel.is_cancelled() {
                        return Err(ModelError::new(
                            ModelErrorKind::Cancelled,
                            "model stream cancelled",
                        ));
                    }
                    return Err(error);
                }
            };
            match event {
                ModelEvent::MessageStarted { message_id, role } => {
                    if started_id.is_some() {
                        return Err(ModelError::new(
                            ModelErrorKind::Permanent,
                            "model stream emitted MessageStarted twice",
                        ));
                    }
                    started_id = Some(message_id.as_str().to_owned());
                    self.events
                        .emit(AgentEvent::MessageStarted { message_id, role });
                }
                ModelEvent::MessageDelta { message_id, delta } => {
                    if let Some(started) = &started_id {
                        if started != message_id.as_str() {
                            return Err(ModelError::new(
                                ModelErrorKind::Permanent,
                                "model delta message id did not match MessageStarted",
                            ));
                        }
                    } else {
                        started_id = Some(message_id.as_str().to_owned());
                    }
                    match &delta {
                        MessageDelta::Thinking {
                            phase: tact_agent_api::ThinkingDelta::Started,
                        } => {
                            if thinking_open {
                                return Err(ModelError::new(
                                    ModelErrorKind::Permanent,
                                    "thinking Started arrived while already open",
                                ));
                            }
                            thinking_open = true;
                        }
                        MessageDelta::Thinking {
                            phase: tact_agent_api::ThinkingDelta::Delta { .. },
                        } if !thinking_open => {
                            return Err(ModelError::new(
                                ModelErrorKind::Permanent,
                                "thinking Delta arrived before Started",
                            ));
                        }
                        MessageDelta::Thinking {
                            phase: tact_agent_api::ThinkingDelta::Finished,
                        } => {
                            if !thinking_open {
                                return Err(ModelError::new(
                                    ModelErrorKind::Permanent,
                                    "thinking Finished arrived before Started",
                                ));
                            }
                            thinking_open = false;
                        }
                        _ => {}
                    }
                    self.events
                        .emit(AgentEvent::MessageDelta { message_id, delta });
                }
                ModelEvent::ProviderActivity { activity } => {
                    self.events.emit(AgentEvent::ProviderActivity { activity });
                }
                ModelEvent::Usage { .. } => {}
                ModelEvent::Finished(response) => {
                    if thinking_open {
                        return Err(ModelError::new(
                            ModelErrorKind::Permanent,
                            "thinking block was still open at terminal response",
                        ));
                    }
                    if let Some(started) = &started_id
                        && started != response.message_id.as_str()
                    {
                        return Err(ModelError::new(
                            ModelErrorKind::Permanent,
                            "terminal message id did not match MessageStarted",
                        ));
                    }
                    terminal = Some(response);
                }
            }
        }

        if let Some(response) = terminal {
            Ok(response)
        } else if cancel.is_cancelled() {
            Err(ModelError::new(
                ModelErrorKind::Cancelled,
                "model stream cancelled before terminal response",
            ))
        } else {
            Err(ModelError::new(
                ModelErrorKind::Permanent,
                "model stream ended without a terminal response",
            ))
        }
    }

    fn emit_recovery_backoff(
        &self,
        attempt: u32,
        max_attempts: u32,
        delay: Duration,
        error: &ModelError,
    ) {
        self.events.emit(AgentEvent::Notice {
            notice: AgentNotice::RecoveryBackoff {
                attempt,
                max_attempts,
                delay,
                summary: error.to_string(),
            },
        });
    }

    async fn wait_or_cancel(&self, delay: Duration, cancel: &CancelToken) -> bool {
        let sleep = Box::pin(tokio::time::sleep(delay));
        let cancelled = Box::pin(cancel.cancelled());
        matches!(select(sleep, cancelled).await, Either::Right(_))
    }

    async fn wait_store<T, F>(
        &self,
        future: F,
        cancel: &CancelToken,
        phase: RunPhase,
    ) -> Result<T, KernelError>
    where
        F: Future<Output = Result<T, StoreError>>,
    {
        match select(Box::pin(future), Box::pin(cancel.cancelled())).await {
            Either::Left((result, _)) => result.map_err(|error| match phase {
                RunPhase::Load | RunPhase::Reconcile => KernelError::Load(error.to_string()),
                _ => KernelError::Store(error.to_string()),
            }),
            Either::Right(_) => Err(KernelError::Cancelled),
        }
    }

    async fn wait_usage<T, F>(&self, future: F, cancel: &CancelToken) -> Result<T, KernelError>
    where
        F: Future<Output = Result<T, UsageError>>,
    {
        match select(Box::pin(future), Box::pin(cancel.cancelled())).await {
            Either::Left((result, _)) => {
                result.map_err(|error| KernelError::Usage(error.to_string()))
            }
            Either::Right(_) => Err(KernelError::Cancelled),
        }
    }

    async fn record_usage(
        &self,
        call: ObservedCall,
        message_range: Option<MessageRange>,
        cancel: &CancelToken,
    ) -> Result<(), KernelError> {
        self.wait_usage(
            self.deps.usage.record(UsageRecord {
                call_id: call.call_id.clone(),
                run: Some(call.run.clone()),
                kind: call.kind,
                usage: call.usage,
                request_body: call.request_body,
                message_range,
            }),
            cancel,
        )
        .await?;
        self.events.emit(AgentEvent::Usage {
            call_id: call.call_id,
            run: Some(call.run.clone()),
            kind: call.kind,
            usage: call.usage,
            message_range,
        });
        Ok(())
    }

    async fn record_context_model_calls(
        &self,
        model: &ObservedModelPort,
        cancel: &CancelToken,
    ) -> Result<(), KernelError> {
        for call in model.drain_calls() {
            self.record_usage(call, None, cancel).await?;
        }
        Ok(())
    }

    /// Run one compaction and report its whole lifecycle.
    ///
    /// Every compaction that announces itself with a `Started` event also
    /// reaches exactly one terminal state, emitted here rather than by the
    /// caller: a host that draws a compaction card (ACP's `compaction_update`)
    /// otherwise has to guess from the turn boundary, which cannot tell "still
    /// running when the turn ended" from "the model call failed".
    async fn compact_state(
        &self,
        state: &mut AgentState,
        session: &SessionRef,
        request: CompactionRequest,
        cancel: CancelToken,
        model: &ObservedModelPort,
    ) -> Result<CompactionOutcome, KernelError> {
        if cancel.is_cancelled() {
            return Ok(CompactionOutcome::Skipped {
                reason: "cancelled before compaction".into(),
            });
        }
        let kind = request.kind();
        // The notice stays: the TUI and the desktop render it as a log line.
        self.events.emit(AgentEvent::Notice {
            notice: AgentNotice::CompactionStarted { kind },
        });
        self.events
            .emit(AgentEvent::Compaction(CompactionEvent::started(kind)));

        let result = self
            .compact_state_body(state, session, request, cancel, model)
            .await;
        // The terminal state describes the *replacement*, not whether every
        // step after it succeeded. Once the transcript was replaced, the
        // compaction happened; a post-commit step that then failed cannot
        // change that fact, and reporting it as this card's failure would
        // contradict the store.
        match result {
            Ok(CompactionCommitted { outcome, error }) => {
                match &outcome {
                    CompactionOutcome::Replaced(replacement) => {
                        self.events
                            .emit(AgentEvent::Compaction(CompactionEvent::completed(
                                kind,
                                replacement.summary.clone(),
                            )));
                    }
                    CompactionOutcome::Skipped { reason } => {
                        self.events
                            .emit(AgentEvent::Compaction(CompactionEvent::cancelled(
                                kind,
                                reason.clone(),
                            )));
                    }
                }
                // A post-commit failure travels as its own event, not as this
                // card's terminal state. Silence would be wrong too: a hook or
                // a policy's bookkeeping did not finish, and the user should
                // hear it.
                if let Some(error) = error {
                    self.events.emit(AgentEvent::CompactionFinishedWithError {
                        kind,
                        error: error.to_string(),
                    });
                }
                // `Ok` keeps meaning "the context was replaced", because that
                // is what every caller branches on: the driver prints
                // `Compaction failed` only for `Err`, and the recovery loop
                // retries only then.
                Ok(outcome)
            }
            Err(failure) => {
                self.events
                    .emit(AgentEvent::Compaction(failure.compaction_event(kind)));
                Err(failure.into_kernel_error())
            }
        }
    }

    async fn compact_state_body(
        &self,
        state: &mut AgentState,
        session: &SessionRef,
        request: CompactionRequest,
        cancel: CancelToken,
        model: &ObservedModelPort,
    ) -> Result<CompactionCommitted, CompactionFailure> {
        let committed_request = request.clone();
        model.set_call_kind(ModelCallKind::LocalCompact);
        let capabilities = self.deps.model.capabilities();
        let view = ContextView {
            session,
            transcript: &state.transcript,
            cursor: state.cursor.as_ref(),
            total_turns: state.total_turns,
            max_total_turns: None,
            last_token_total: state.last_token_total,
            pending_inputs: &[],
            capabilities: &capabilities,
            remaining_turns: None,
        };
        let outcome = self
            .deps
            .context
            .compact(&view, request, model, cancel.clone())
            .await?;

        for call in model.drain_calls() {
            state.last_token_total = call
                .usage
                .map(|usage| usage.total_tokens)
                .or(state.last_token_total);
            self.record_usage(call, None, &cancel).await?;
        }

        let mut post_commit_error = None;
        if let CompactionOutcome::Replaced(ContextReplacement {
            transcript, cursor, ..
        }) = &outcome
        {
            self.wait_store(
                self.deps
                    .transcript
                    .replace(session, transcript.as_deref(), cursor.clone()),
                &cancel,
                RunPhase::Commit,
            )
            .await?;
            if let Some(transcript) = transcript {
                state.transcript = transcript.clone();
            }
            apply_cursor(&mut state.cursor, cursor.clone());

            let view = ContextView {
                session,
                transcript: &state.transcript,
                cursor: state.cursor.as_ref(),
                total_turns: state.total_turns,
                max_total_turns: None,
                last_token_total: state.last_token_total,
                pending_inputs: &[],
                capabilities: &capabilities,
                remaining_turns: None,
            };
            // Past this point the replacement is durable, so a failure here
            // can no longer change what happened — only report that a
            // post-commit step did not finish. Returning it as a compaction
            // failure would tell the user their context was not compacted
            // while the store already holds the replacement.
            post_commit_error = self
                .deps
                .context
                .compaction_committed(&view, &committed_request)
                .await
                .err();
        }
        Ok(CompactionCommitted {
            outcome,
            error: post_commit_error,
        })
    }

    async fn reconcile_interrupted_tools(
        &self,
        state: &mut AgentState,
        session: &SessionRef,
        cancel: &CancelToken,
    ) -> Result<(), KernelError> {
        let mut transcript = state.transcript.clone();
        let mut index = 0;
        let mut changed = false;
        while index < transcript.len() {
            if transcript[index].role != AgentRole::Assistant {
                index += 1;
                continue;
            }
            let ids: Vec<String> = transcript[index]
                .content
                .iter()
                .filter_map(|block| match block {
                    AgentContentBlock::ToolUse { id, .. } => Some(id.clone()),
                    _ => None,
                })
                .collect();
            if ids.is_empty() {
                index += 1;
                continue;
            }

            let next_is_results = transcript
                .get(index + 1)
                .is_some_and(AgentMessage::is_tool_result_only);
            let existing: HashMap<String, (String, ToolResultStatus)> = if next_is_results {
                transcript[index + 1]
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        AgentContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            status,
                        } => Some((tool_use_id.clone(), (content.clone(), *status))),
                        _ => None,
                    })
                    .collect()
            } else {
                HashMap::new()
            };

            if ids.iter().all(|id| existing.contains_key(id)) {
                index += 2;
                continue;
            }

            let message = AgentMessage::new(
                AgentRole::User,
                MessageOrigin::ToolResult,
                ids.iter()
                    .map(|id| AgentContentBlock::ToolResult {
                        tool_use_id: id.clone(),
                        content: existing
                            .get(id)
                            .map(|(content, _)| content.clone())
                            .unwrap_or_else(|| INTERRUPTED_RESULT.to_owned()),
                        status: existing
                            .get(id)
                            .map(|(_, status)| *status)
                            .unwrap_or(ToolResultStatus::Unknown),
                    })
                    .collect(),
            );
            if next_is_results {
                transcript[index + 1] = message;
                index += 2;
            } else {
                transcript.insert(index + 1, message);
                index += 2;
            }
            changed = true;
        }

        if changed {
            self.wait_store(
                self.deps
                    .transcript
                    .replace(session, Some(&transcript), CursorUpdate::Unchanged),
                cancel,
                RunPhase::Reconcile,
            )
            .await?;
            state.transcript = transcript;
        }
        Ok(())
    }

    async fn execute_tool_calls(
        &self,
        state: &mut AgentState,
        calls: Vec<ToolCall>,
        context: &RunContext,
        remaining_turns: Option<u32>,
        cancel: CancelToken,
        allow_complete: bool,
    ) -> Result<ToolDispatchOutcome, KernelError> {
        let mut seen = HashSet::new();
        for call in &calls {
            if !seen.insert(call.id.clone()) {
                return Err(KernelError::Contract(format!(
                    "duplicate tool call id {}",
                    call.id
                )));
            }
        }

        let mut slots = Vec::with_capacity(calls.len());
        for raw in calls.iter().cloned() {
            let descriptor = self
                .deps
                .tools
                .resolve(&raw)
                .ok()
                .map(|resolved| resolved.descriptor);
            // Queued, not started: execution waits for the call's wave, and
            // the host shows the card as pending until `ToolStarted` below.
            self.events.emit(AgentEvent::ToolQueued {
                call: raw.clone(),
                descriptor,
            });
            slots.push(ToolSlot {
                raw,
                resolved: None,
                permission_label: None,
                result: None,
            });
        }

        let gate_context = ToolGateContext {
            session: context.session.clone(),
            run: context.clone(),
            total_turns: state.total_turns,
            remaining_turns,
            metadata: serde_json::json!({}),
        };

        for index in 0..slots.len() {
            if cancel.is_cancelled() {
                break;
            }
            let raw = slots[index].raw.clone();
            match self
                .deps
                .gate
                .before(raw, self.deps.tools.as_ref(), &gate_context, cancel.clone())
                .await
            {
                Ok(GateDecision::Allow { call, label }) => {
                    slots[index].resolved = Some(*call);
                    slots[index].permission_label = label;
                }
                Ok(GateDecision::Deny { reason }) => {
                    // It never runs, but it does leave the queue: the host
                    // contract (and the card) expects a started/finished pair,
                    // not a queued card that fails.
                    self.emit_tool_started(index, &slots);
                    let result = failed_result(ToolExecutionErrorKind::Tool, reason);
                    self.emit_tool_finished(
                        index,
                        &slots,
                        &result,
                        Duration::ZERO,
                        &context.run_id,
                    );
                    slots[index].result = Some(result);
                }
                Err(ToolGateError::Cancelled) => {
                    cancel.cancel();
                    break;
                }
                Err(error) => {
                    self.emit_tool_started(index, &slots);
                    let result = failed_result(ToolExecutionErrorKind::Adapter, error.to_string());
                    self.emit_tool_finished(
                        index,
                        &slots,
                        &result,
                        Duration::ZERO,
                        &context.run_id,
                    );
                    slots[index].result = Some(result);
                }
            }
        }

        if cancel.is_cancelled() {
            self.fill_unexecuted(&mut slots, CANCELLED_RESULT, &context.run_id);
            let terminal = Some(DispatchTerminal::Cancelled);
            self.persist_tool_results(state, &context.session, &slots, &CancelToken::new())
                .await?;
            return Ok(ToolDispatchOutcome {
                terminal,
                compaction: None,
                tool_calls: 0,
            });
        }

        let approved: Vec<usize> = slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| slot.resolved.as_ref().map(|_| index))
            .collect();
        let resources: Vec<_> = approved
            .iter()
            .map(|index| {
                slots[*index]
                    .resolved
                    .as_ref()
                    .expect("approved slot")
                    .access
                    .clone()
            })
            .collect();
        let waves = waves_grouped(&resources);
        let mut executed = 0u64;
        let mut terminal = None;
        let mut compaction = None;

        for wave in waves {
            // This wave is starting now: every call in it stops being queued.
            for resource_index in &wave {
                self.emit_tool_started(approved[*resource_index], &slots);
            }
            let mut futures: FuturesUnordered<
                BoxFuture<'static, (usize, Duration, ToolExecutionResult)>,
            > = FuturesUnordered::new();
            for resource_index in wave {
                let slot_index = approved[resource_index];
                let resolved = slots[slot_index]
                    .resolved
                    .as_ref()
                    .expect("approved slot")
                    .clone();
                let call_id = resolved.call_id.clone();
                let progress = Arc::new(KernelProgressSink {
                    run_id: context.run_id.clone(),
                    call_id,
                    events: self.events.clone(),
                });
                let execution_context = ToolExecutionContext {
                    call_id: resolved.call_id.clone(),
                    run: context.clone(),
                    progress,
                    cancel: cancel.clone(),
                    remaining_turns,
                };
                let tools = self.deps.tools.clone();
                let gate = self.deps.gate.clone();
                let after_context = gate_context.clone();
                let after_cancel = cancel.clone();
                futures.push(Box::pin(async move {
                    let started = Instant::now();
                    let mut result = match tools.execute(resolved.clone(), execution_context).await
                    {
                        Ok(result) => result,
                        Err(error) => adapter_error_result(error),
                    };
                    let original_error = result.error.clone();
                    match gate
                        .after(&resolved, result.clone(), &after_context, after_cancel)
                        .await
                    {
                        Ok(mut rewritten) => {
                            if result.status == ToolExecutionStatus::Failed {
                                rewritten.status = ToolExecutionStatus::Failed;
                                rewritten.error = original_error.clone();
                            }
                            result = rewritten;
                        }
                        Err(error) => {
                            result = failed_result(
                                ToolExecutionErrorKind::Adapter,
                                format!(
                                    "post-tool gate failed: {error}; original error: {}",
                                    original_error
                                        .as_ref()
                                        .map(|error| error.message.as_str())
                                        .unwrap_or("none")
                                ),
                            );
                        }
                    }
                    clear_failed_directives(&mut result);
                    (slot_index, started.elapsed(), result)
                }));
            }

            while let Some((slot_index, duration, result)) = futures.next().await {
                slots[slot_index].result = Some(result.clone());
                self.emit_tool_finished(slot_index, &slots, &result, duration, &context.run_id);
                executed = executed.saturating_add(1);
            }

            if cancel.is_cancelled() {
                terminal = Some(DispatchTerminal::Cancelled);
                break;
            }

            let wave_terminal =
                wave_terminal(&slots, allow_complete, remaining_turns, &mut compaction);
            if wave_terminal.is_some() {
                terminal = wave_terminal;
                break;
            }
        }

        let unexecuted_reason = match terminal {
            Some(DispatchTerminal::Cancelled) => CANCELLED_RESULT,
            Some(DispatchTerminal::CompleteRun) => "Not executed: another tool completed the run",
            Some(DispatchTerminal::YieldToHost) => "Not executed: the run yielded to the host",
            None => TURN_ENDED_RESULT,
        };
        self.fill_unexecuted(&mut slots, unexecuted_reason, &context.run_id);
        self.persist_tool_results(state, &context.session, &slots, &CancelToken::new())
            .await?;

        Ok(ToolDispatchOutcome {
            terminal,
            compaction,
            tool_calls: executed,
        })
    }

    /// Announce that a queued call left the queue.
    ///
    /// The wave loop calls this when a wave starts; the gate calls it for a
    /// call it refuses, which never reaches a wave but still must not stay
    /// queued in the host's view.
    fn emit_tool_started(&self, slot_index: usize, slots: &[ToolSlot]) {
        self.events.emit(AgentEvent::ToolStarted {
            call: slots[slot_index].raw.clone(),
            descriptor: slots[slot_index]
                .resolved
                .as_ref()
                .map(|resolved| resolved.descriptor.clone()),
        });
    }

    fn emit_tool_finished(
        &self,
        slot_index: usize,
        slots: &[ToolSlot],
        result: &ToolExecutionResult,
        duration: Duration,
        run_id: &tact_agent_api::RunId,
    ) {
        self.events.emit(AgentEvent::ToolFinished {
            run_id: run_id.clone(),
            call_id: slots[slot_index].raw.id.clone(),
            result: result.clone(),
            permission_label: slots[slot_index].permission_label.clone(),
            duration,
        });
    }

    fn fill_unexecuted(
        &self,
        slots: &mut [ToolSlot],
        reason: &str,
        run_id: &tact_agent_api::RunId,
    ) {
        for index in 0..slots.len() {
            if slots[index].result.is_none() {
                let result = ToolExecutionResult::cancelled(reason);
                self.emit_tool_finished(index, slots, &result, Duration::ZERO, run_id);
                slots[index].result = Some(result);
            }
        }
    }

    async fn persist_tool_results(
        &self,
        state: &mut AgentState,
        session: &SessionRef,
        slots: &[ToolSlot],
        cancel: &CancelToken,
    ) -> Result<(), KernelError> {
        if slots.is_empty() {
            return Ok(());
        }
        let message = AgentMessage::new(
            AgentRole::User,
            MessageOrigin::ToolResult,
            slots.iter().flat_map(tool_result_blocks).collect(),
        );
        self.wait_store(
            self.deps
                .transcript
                .append(session, &message, CursorUpdate::Unchanged),
            cancel,
            RunPhase::Commit,
        )
        .await?;
        state.transcript.push(message);
        Ok(())
    }

    async fn persist_synthetic_results(
        &self,
        state: &mut AgentState,
        session: &SessionRef,
        calls: &[ToolCall],
        cancel: &CancelToken,
        status: ToolResultStatus,
        reason: impl Fn(&ToolCall) -> String,
    ) -> Result<(), KernelError> {
        if calls.is_empty() {
            return Ok(());
        }
        let message = AgentMessage::new(
            AgentRole::User,
            MessageOrigin::ToolResult,
            calls
                .iter()
                .map(|call| AgentContentBlock::ToolResult {
                    tool_use_id: call.id.clone(),
                    content: reason(call),
                    status,
                })
                .collect(),
        );
        self.wait_store(
            self.deps
                .transcript
                .append(session, &message, CursorUpdate::Unchanged),
            cancel,
            RunPhase::Commit,
        )
        .await?;
        state.transcript.push(message);
        Ok(())
    }

    fn outcome(
        &self,
        state: &AgentState,
        activation_turns: u32,
        tool_calls: u64,
        stop: RunStop,
        recovery: &RecoveryStats,
    ) -> RunOutcome {
        if matches!(stop, RunStop::Cancelled) {
            self.events.emit(AgentEvent::Notice {
                notice: AgentNotice::CancellationRequested,
            });
        }
        RunOutcome {
            stop,
            turns: activation_turns,
            total_turns: state.total_turns,
            tool_calls,
            recovery: *recovery,
        }
    }
}

fn context_error(error: ContextError) -> KernelError {
    KernelError::Context(error.to_string())
}

/// Why one compaction produced no replacement.
///
/// Separate from [`KernelError`] because the two are not the same set: a
/// cancelled compaction is not a run failure, and a usage-persistence failure
/// is not a compaction failure. Keeping the classification explicit is what
/// lets [`Kernel::compact_state`] report a terminal compaction state before
/// converting back to the run-level error the caller expects.
#[derive(Debug)]
enum CompactionFailure {
    /// The host or user withdrew the activation mid-compaction.
    Cancelled,
    /// The context policy refused or failed the compaction itself.
    Context(String),
    /// Anything else the compaction body hit (transcript commit, usage flush).
    Other(KernelError),
}

/// A compaction that replaced the context, then failed a post-commit step.
///
/// The replacement is durable before `compaction_committed` runs: the kernel
/// has already called `TranscriptStore::replace` and updated the caller's
/// transcript and cursor. A policy's post-commit step (a hook, an external
/// `ContextPolicy`'s bookkeeping) therefore cannot retroactively make the
/// compaction a failure — it broke *after* the thing it observes succeeded.
///
/// Carrying this separately from [`CompactionFailure`] is what keeps the card
/// and the transcript from disagreeing: the card has already been closed
/// `Completed` from the replacement, and the caller still learns, as an error,
/// that a post-commit step was incomplete.
#[derive(Debug)]
struct CompactionCommitted {
    outcome: CompactionOutcome,
    /// The post-commit step's error, `None` when it succeeded.
    error: Option<ContextError>,
}

impl From<ContextError> for CompactionFailure {
    fn from(error: ContextError) -> Self {
        match error {
            ContextError::Cancelled => Self::Cancelled,
            other => Self::Context(other.to_string()),
        }
    }
}

impl From<KernelError> for CompactionFailure {
    fn from(error: KernelError) -> Self {
        match error {
            KernelError::Cancelled => Self::Cancelled,
            other => Self::Other(other),
        }
    }
}

impl CompactionFailure {
    /// The terminal compaction state this failure reports to hosts.
    ///
    /// A cancellation is `Cancelled`, not `Failed`: the ACP card and any other
    /// reader must be able to tell "the user stopped it" from "it broke".
    fn compaction_event(&self, kind: CompactionKind) -> CompactionEvent {
        match self {
            Self::Cancelled => CompactionEvent::cancelled(kind, "compaction cancelled"),
            Self::Context(error) => CompactionEvent::failed(kind, error.clone()),
            Self::Other(error) => CompactionEvent::failed(kind, error.to_string()),
        }
    }

    fn into_kernel_error(self) -> KernelError {
        match self {
            Self::Cancelled => KernelError::Cancelled,
            Self::Context(error) => KernelError::Context(error),
            Self::Other(error) => error,
        }
    }
}

fn failed_result(kind: ToolExecutionErrorKind, message: impl Into<String>) -> ToolExecutionResult {
    ToolExecutionResult::failure(ToolExecutionError {
        kind,
        message: message.into(),
    })
}

fn adapter_error_result(error: ToolError) -> ToolExecutionResult {
    failed_result(ToolExecutionErrorKind::Adapter, error.to_string())
}

fn clear_failed_directives(result: &mut ToolExecutionResult) {
    if result.status == ToolExecutionStatus::Failed {
        result.outcome.directives.clear();
    }
}

fn wave_terminal(
    slots: &[ToolSlot],
    allow_complete: bool,
    remaining_turns: Option<u32>,
    compaction: &mut Option<CompactionRequest>,
) -> Option<DispatchTerminal> {
    let mut complete = false;
    let mut yield_to_host = false;
    let mut request_compaction = None;
    for slot in slots {
        let Some(result) = &slot.result else {
            continue;
        };
        if result.status == ToolExecutionStatus::Failed {
            continue;
        }
        for directive in &result.outcome.directives {
            match directive {
                ToolDirective::CompleteRun => complete = true,
                ToolDirective::YieldToHost { .. } => yield_to_host = true,
                ToolDirective::RequestCompaction { focus } => {
                    if request_compaction.is_none() {
                        request_compaction = Some(CompactionRequest::Manual {
                            focus: focus.clone(),
                        });
                    }
                }
            }
        }
    }
    if complete && allow_complete && remaining_turns == Some(1) {
        Some(DispatchTerminal::CompleteRun)
    } else if yield_to_host {
        Some(DispatchTerminal::YieldToHost)
    } else {
        *compaction = request_compaction;
        None
    }
}

fn render_tool_result(result: &ToolExecutionResult) -> String {
    let mut rendered = String::new();
    for block in &result.outcome.content {
        if let AgentContentBlock::Text { text } = block {
            rendered.push_str(text);
        }
    }
    if rendered.is_empty() {
        rendered = result
            .error
            .as_ref()
            .map(|error| error.message.clone())
            .unwrap_or_default();
    }
    rendered
}

fn tool_result_blocks(slot: &ToolSlot) -> Vec<AgentContentBlock> {
    let mut blocks = vec![AgentContentBlock::ToolResult {
        tool_use_id: slot.raw.id.clone(),
        content: slot
            .result
            .as_ref()
            .map(render_tool_result)
            .unwrap_or_else(|| TURN_ENDED_RESULT.to_owned()),
        status: slot
            .result
            .as_ref()
            .map(tool_result_status)
            .unwrap_or(ToolResultStatus::Cancelled),
    }];
    if let Some(result) = &slot.result {
        blocks.extend(
            result
                .outcome
                .content
                .iter()
                .filter(|block| matches!(block, AgentContentBlock::Image { .. }))
                .cloned(),
        );
    }
    blocks
}

fn tool_result_status(result: &ToolExecutionResult) -> ToolResultStatus {
    match result.status {
        ToolExecutionStatus::Succeeded => ToolResultStatus::Success,
        ToolExecutionStatus::Failed => ToolResultStatus::Failed,
        ToolExecutionStatus::Cancelled => ToolResultStatus::Cancelled,
    }
}

fn tool_calls_from_message(message: &AgentMessage) -> Vec<ToolCall> {
    message
        .content
        .iter()
        .filter_map(|block| match block {
            AgentContentBlock::ToolUse { id, name, input } => Some(ToolCall {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            }),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
