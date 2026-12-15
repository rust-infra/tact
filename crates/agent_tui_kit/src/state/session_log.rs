//! One typed session log: every agent update's state, in one place.
//!
//! This module replaces the `Component` trait, the priority-ordered
//! `ComponentRegistry` (with its `as_any` downcasts), and the nine
//! `*Component` wrappers that each owned one state field. What is left is a
//! single struct that owns
//!
//! - the plan and the tool-card lifecycle (with the log-row allocation that
//!   lifecycle needs),
//! - the streaming parse state and its event outbox,
//! - the status-bar stats,
//! - the four sticky panels (goal / tasks / subagents / background), and
//! - the locale every one of them formats text with.
//!
//! Two things drove the collapse:
//!
//! 1. **Row allocation had to leave the box.** A tool card lives on
//!    placeholder rows in the shared log, but the old `Box<dyn Component>`
//!    could not see the log, so a card was born with `phys_idx: 0` and the
//!    host "backfilled" it afterwards. That sentinel is indistinguishable
//!    from a real row 0, which forced `App::placement_is_known` (a guess
//!    based on the log being non-empty) and a `ToolEvent` outbox for
//!    allocate/resize/remove. [`apply`](TuiSessionLog::apply) takes the log,
//!    so a card gets its real row when it is created.
//! 2. **Type erasure defeated Rust's field splitting.** Reading two kit
//!    states from two `&mut` borrows of the shell was impossible through the
//!    registry's `get::<T>()`, so the render path had to re-borrow the whole
//!    app. Typed fields split.
//!
//! The host still owns the log itself (`LogCoordinator`), because the log is
//! written from every corner of the shell: user input, system notices, hook
//! output, restored history. What moved in here is the *update* path and the
//! placeholder-row protocol.

use std::collections::HashMap;

use ratatui::text::Line;

use crate::{
    i18n::Messages,
    protocol::{AgentUpdate, PlanStep, StepResult, ThinkingChunk, ToolPresentationInfo},
    render::cells::thinking::{COMPLETED_THINKING_ROWS, thinking_visual_rows},
    state::{
        ActiveToolBlock, GoalPanelState, LogCoordinator, LogItemKind, PlanPanel, StatusBarState,
        StreamEvent, StreamState, SubagentPanelState, TaskPanelState, ThinkingState, ToolBlock,
        ToolSpan, ToolState, background_panel::BackgroundPanelState,
    },
    widgets::tool_widget::{ToolPhase, ToolRenderOutput, ToolWidget},
};

/// A log row edit the session made, which the host must mirror on its own
/// anchors (code-card ranges, the loading row).
///
/// The session moves its own `phys_idx`s with the same rule; this is how the
/// host's anchors stay in step instead of drifting by one row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowShift {
    /// First physical row that moved.
    pub at: usize,
    /// Signed row count (`+n` inserted, `-n` removed).
    pub delta: isize,
}

/// What one [`TuiSessionLog::apply`] changed.
///
/// Only the effects the host must act on cross this seam: parsed stream
/// events (the host renders them), row shifts (host anchors), card-height
/// changes (re-pin a following viewport), and notices the session could not
/// write itself.
#[derive(Debug, Default)]
pub struct SessionEffects {
    /// Parsed stream events — the host renders these into the log.
    pub stream_events: Vec<StreamEvent>,
    /// Row inserts/removes the session performed, in the order they happened.
    pub row_shifts: Vec<RowShift>,
    /// A card's rows appeared or changed height: a following viewport should
    /// be re-pinned (nothing new landed at the tail, so no badge).
    pub card_rows_changed: bool,
    /// Formatted notices to append as system messages.
    pub system_messages: Vec<String>,
}

impl SessionEffects {
    /// Record a row insert/remove this session made.
    pub fn shift(&mut self, at: usize, delta: isize) {
        if delta != 0 {
            self.row_shifts.push(RowShift { at, delta });
        }
    }
}

/// Everything an agent update writes, in one typed struct.
///
/// Hosts read the sub-states through the accessors below; nothing here is
/// erased, so `let (tools, log) = (&session.tools, &mut app.log)` is a plain
/// disjoint borrow.
pub struct TuiSessionLog {
    plan: PlanPanel,
    thinking: ThinkingState,
    stream: StreamState,
    tools: ToolState,
    status_bar: StatusBarState,
    goal_panel: GoalPanelState,
    task_panel: TaskPanelState,
    subagent_panel: SubagentPanelState,
    background_panel: BackgroundPanelState,
    /// The locale every card / notice above formats with. One copy, so a
    /// language switch cannot reach three panels and miss a fourth.
    messages: Messages,
    /// `tool_id` → plan step index, recorded from `StepAdded` in arrival
    /// order.
    ///
    /// **First occurrence wins**: a restarted `tool_id` keeps its original
    /// plan position for the whole session, which is the same rule
    /// [`Self::resolve_step`] applies to the plan itself.
    step_indices: HashMap<String, usize>,
    /// Monotonic counter for `step_indices` (arrival order).
    step_count: usize,
}

impl TuiSessionLog {
    pub fn new(messages: Messages, git_branch: impl Into<String>) -> Self {
        Self {
            plan: PlanPanel::default(),
            thinking: ThinkingState::default(),
            stream: StreamState::default(),
            tools: ToolState::default(),
            status_bar: StatusBarState::new(git_branch.into()),
            goal_panel: GoalPanelState::default(),
            task_panel: TaskPanelState::default(),
            subagent_panel: SubagentPanelState::default(),
            background_panel: BackgroundPanelState::new(),
            messages,
            step_indices: HashMap::new(),
            step_count: 0,
        }
    }

    /// Swap the locale for every panel at once.
    pub fn set_messages(&mut self, messages: Messages) {
        self.messages = messages;
    }

    pub fn messages(&self) -> Messages {
        self.messages
    }

    pub fn plan(&self) -> &PlanPanel {
        &self.plan
    }

    pub fn plan_mut(&mut self) -> &mut PlanPanel {
        &mut self.plan
    }

    pub fn thinking(&self) -> &ThinkingState {
        &self.thinking
    }

    pub fn thinking_mut(&mut self) -> &mut ThinkingState {
        &mut self.thinking
    }

    pub fn stream(&self) -> &StreamState {
        &self.stream
    }

    pub fn stream_mut(&mut self) -> &mut StreamState {
        &mut self.stream
    }

    pub fn tools(&self) -> &ToolState {
        &self.tools
    }

    pub fn tools_mut(&mut self) -> &mut ToolState {
        &mut self.tools
    }

    pub fn status_bar(&self) -> &StatusBarState {
        &self.status_bar
    }

    pub fn status_bar_mut(&mut self) -> &mut StatusBarState {
        &mut self.status_bar
    }

    pub fn goal_panel(&self) -> &GoalPanelState {
        &self.goal_panel
    }

    pub fn goal_panel_mut(&mut self) -> &mut GoalPanelState {
        &mut self.goal_panel
    }

    pub fn task_panel(&self) -> &TaskPanelState {
        &self.task_panel
    }

    pub fn task_panel_mut(&mut self) -> &mut TaskPanelState {
        &mut self.task_panel
    }

    pub fn subagent_panel(&self) -> &SubagentPanelState {
        &self.subagent_panel
    }

    pub fn subagent_panel_mut(&mut self) -> &mut SubagentPanelState {
        &mut self.subagent_panel
    }

    pub fn background_panel(&self) -> &BackgroundPanelState {
        &self.background_panel
    }

    pub fn background_panel_mut(&mut self) -> &mut BackgroundPanelState {
        &mut self.background_panel
    }

    /// Resolve a step index: the first plan position for `tool_id`, else the
    /// agent's `idx`.
    ///
    /// The agent's raw index is not a plan index — calls are queued in waves
    /// and restarted ids re-arrive — so every card header and every notice
    /// about a step goes through this one rule.
    pub fn resolve_step(&self, tool_id: &str, idx: usize) -> usize {
        if !tool_id.is_empty()
            && let Some(found) = self.plan.steps.iter().position(|s| s.tool_id == tool_id)
        {
            return found;
        }
        self.step_indices.get(tool_id).copied().unwrap_or(idx)
    }

    /// Whether the host must flush its streaming buffer **before** this update
    /// is applied.
    ///
    /// A card that is born at the log's tail would otherwise land above the
    /// in-flight prose of the message that was streaming when its tool call
    /// arrived, so the prose has to be committed first.
    ///
    /// **State-aware on purpose.** A finish for a card this session never saw
    /// allocates nothing, and flushing for it would also close a live thinking
    /// card — which is how a `run_in_background` child's traffic ended its
    /// parent's reasoning region five cards in a row (2026-10-14).
    pub fn needs_stream_flush(&self, update: &AgentUpdate) -> bool {
        match update {
            AgentUpdate::StepQueued { .. } | AgentUpdate::StepStarted { .. } => true,
            // Finalizes move rows in place when the live card is known; only
            // the no-card fallback allocates at the tail.
            AgentUpdate::StepFinished { tool_id, .. } | AgentUpdate::StepFailed { tool_id, .. } => {
                !self.has_active_card(tool_id)
            }
            AgentUpdate::BackgroundTaskFinished { tool_id, .. }
            | AgentUpdate::SubagentFinished { tool_id, .. } => self.has_active_card(tool_id),
            _ => false,
        }
    }

    /// Whether a live card exists for `tool_id`.
    fn has_active_card(&self, tool_id: &str) -> bool {
        self.tools.active.iter().any(|a| a.tool_id == tool_id)
    }

    /// Apply one update to every state this log owns.
    ///
    /// `log` is the shared row store: tool cards allocate, resize and release
    /// their placeholder rows here, so a card's `phys_idx` is real from the
    /// moment it exists.
    pub fn apply(&mut self, update: &AgentUpdate, log: &mut LogCoordinator) -> SessionEffects {
        let mut effects = SessionEffects::default();
        match update {
            // ---- plan bookkeeping -------------------------------------
            AgentUpdate::StepAdded(step) => self.on_step_added(step),
            AgentUpdate::StepFinished {
                idx,
                tool_id,
                result,
                ..
            } => {
                let idx = self.resolve_step(tool_id, *idx);
                if let Some(step) = self.plan.steps.get_mut(idx) {
                    step.output = Some(result.message.clone());
                }
                self.on_step_finished(tool_id, result, log, &mut effects);
            }
            AgentUpdate::StepFailed {
                idx,
                tool_id,
                arg_summary,
                error,
                ..
            } => {
                let idx = self.resolve_step(tool_id, *idx);
                if let Some(step) = self.plan.steps.get_mut(idx) {
                    step.output = Some(error.clone());
                }
                self.on_step_failed(idx, tool_id, arg_summary, error, log, &mut effects);
            }
            AgentUpdate::StepQueued {
                idx,
                tool_id,
                tool_name,
                arg_summary,
                arg_full,
                presentation,
            } => self.on_step_queued(
                *idx,
                tool_id,
                tool_name,
                arg_summary,
                arg_full,
                presentation,
                log,
                &mut effects,
            ),
            AgentUpdate::StepStarted {
                idx,
                tool_id,
                tool_name,
                arg_summary,
                arg_full,
                presentation,
            } => self.on_step_started(
                *idx,
                tool_id,
                tool_name,
                arg_summary,
                arg_full,
                presentation,
                log,
                &mut effects,
            ),

            // ---- live tool output -------------------------------------
            AgentUpdate::ToolProgress {
                tool_id, chunks, ..
            } => {
                if let Some(pos) = self.tools.active.iter().position(|a| a.tool_id == *tool_id) {
                    self.tools.active[pos].live_output.push_chunks(chunks);
                }
                self.on_tool_progress(tool_id, log, &mut effects);
            }
            // A subagent's structured conversation, kept beside the card so
            // the popup can render it with the log's own cells. It survives
            // finalization (a finished child's popup can be re-opened), which
            // is why it lives on `ToolState` and not on the card's output —
            // the log renderer clones every output once per frame.
            AgentUpdate::ToolTranscript { tool_id, entry } => {
                // The turn's final assistant text supersedes whatever was
                // streaming, so the two never render together.
                if matches!(
                    entry,
                    crate::protocol::SubagentTranscriptEntry::Assistant(_)
                ) {
                    self.tools.streaming_assistant.remove(tool_id);
                }
                self.tools
                    .transcripts
                    .entry(tool_id.clone())
                    .or_default()
                    .push(entry.clone());
            }
            AgentUpdate::ToolTranscriptStream { tool_id, text } => {
                self.tools
                    .streaming_assistant
                    .insert(tool_id.clone(), text.clone());
            }
            AgentUpdate::ToolMeta {
                tool_id,
                model,
                token_usage,
                context_window,
                task_id,
                subagent_id,
            } => {
                let Some(active) = self.tools.active.iter_mut().find(|a| a.tool_id == *tool_id)
                else {
                    return effects;
                };
                if let Some(m) = model {
                    active.output.subagent_model = Some(m.clone());
                }
                if let Some(t) = token_usage {
                    active.output.subagent_tokens = Some(t.clone());
                }
                if let Some(w) = context_window {
                    active.output.subagent_context_window = Some(*w);
                }
                if let Some(id) = task_id {
                    active.output.task_id = Some(id.clone());
                }
                if let Some(id) = subagent_id {
                    active.output.subagent_id = Some(id.clone());
                }
            }
            AgentUpdate::BackgroundTaskFinished {
                tool_id,
                success,
                message,
                output,
            } => self.on_background_task_finished(
                tool_id,
                *success,
                message,
                output,
                log,
                &mut effects,
            ),
            AgentUpdate::SubagentFinished {
                tool_id,
                child_id,
                success,
                summary,
            } => self.on_subagent_finished(tool_id, child_id, *success, summary, log, &mut effects),

            // ---- streaming parse --------------------------------------
            AgentUpdate::StreamChunk(text) => {
                effects.stream_events = self.stream.push_chunk(text);
            }

            // ---- status bar -------------------------------------------
            AgentUpdate::TokenUsage(usage) => {
                self.status_bar.token_prompt = usage.prompt;
                self.status_bar.token_completion = usage.completion;
                self.status_bar.token_total = usage.total;
                self.status_bar.token_cache_hit = usage.prompt_cache_hit_tokens;
                self.status_bar.token_cache_miss = usage.prompt_cache_miss_tokens;
                self.status_bar.token_reasoning = usage.reasoning_tokens;
            }
            AgentUpdate::TurnStats {
                turns_taken,
                max_turns,
                ..
            } => {
                self.status_bar.turn_llm = *turns_taken;
                self.status_bar.turn_llm_cap = *max_turns;
            }
            AgentUpdate::ModelInfo(params) => {
                self.status_bar.model_name = params.model.clone();
                self.status_bar.model_max_tokens = params.max_tokens;
                self.status_bar.model_thinking_budget = params.thinking_budget;
                self.status_bar.model_reasoning_effort = params.reasoning_effort;
            }

            // ---- sticky panels ----------------------------------------
            AgentUpdate::GoalsChanged { goals } => {
                self.goal_panel.apply_snapshot(goals.clone());
            }
            AgentUpdate::TasksChanged { tasks, .. } => {
                self.task_panel.apply_snapshot(tasks.clone());
            }
            AgentUpdate::SubagentsChanged { runs } => {
                self.subagent_panel.apply_snapshot(runs.clone());
            }
            // Everything else is the host's: log prose, popups, status
            // transitions, and the rich thinking card (which needs markdown
            // rendering the kit does not own).
            AgentUpdate::ThinkingChunk(ThinkingChunk::Started)
            | AgentUpdate::ThinkingChunk(ThinkingChunk::Delta(_))
            | AgentUpdate::ThinkingChunk(ThinkingChunk::Finished)
            | AgentUpdate::RunStarted { .. }
            | AgentUpdate::RunFinished { .. }
            | AgentUpdate::RunFailed { .. }
            | AgentUpdate::Compaction(_)
            | AgentUpdate::MessageStarted { .. }
            | AgentUpdate::MessageFinished { .. }
            | AgentUpdate::Info(_)
            | AgentUpdate::MdInfo(_)
            | AgentUpdate::HookContext { .. }
            | AgentUpdate::HookStatus { .. }
            | AgentUpdate::PopupMarkdown { .. }
            | AgentUpdate::RequestSelect { .. }
            | AgentUpdate::RequestMultiSelect { .. }
            | AgentUpdate::UiResponseRejected { .. }
            | AgentUpdate::Error(_)
            | AgentUpdate::TaskComplete(_)
            | AgentUpdate::TaskCancelled
            | AgentUpdate::TaskIdle
            | AgentUpdate::BackgroundTasksChanged { .. }
            | AgentUpdate::SurfaceSnapshot { .. }
            | AgentUpdate::PromptSuggestions { .. } => {}
        }
        effects
    }

    // ---- plan ---------------------------------------------------------

    /// Record a `StepAdded`: plan order is arrival order, and the *first*
    /// position a `tool_id` ever had is the one its cards keep.
    fn on_step_added(&mut self, step: &PlanStep) {
        self.plan.steps.push(step.clone());
        self.plan
            .steps_set
            .insert(step.tool_id.clone(), step.clone());
        let idx = self.step_count;
        self.step_count += 1;
        self.step_indices.entry(step.tool_id.clone()).or_insert(idx);
    }

    // ---- tool cards ---------------------------------------------------

    #[allow(clippy::too_many_arguments)] // mirrors the protocol update payload
    fn on_step_queued(
        &mut self,
        idx: usize,
        tool_id: &str,
        tool_name: &str,
        arg_summary: &str,
        arg_full: &str,
        presentation: &ToolPresentationInfo,
        log: &mut LogCoordinator,
        effects: &mut SessionEffects,
    ) {
        // The kernel queues each call once; a replay must not duplicate the
        // card (nor reset one that already started).
        if self.tools.active.iter().any(|a| a.tool_id == tool_id) {
            return;
        }
        self.push_card(
            idx,
            tool_id,
            tool_name,
            arg_summary,
            arg_full,
            presentation,
            ToolPhase::Queued,
            log,
            effects,
        );
    }

    #[allow(clippy::too_many_arguments)] // mirrors the protocol update payload
    fn on_step_started(
        &mut self,
        idx: usize,
        tool_id: &str,
        tool_name: &str,
        arg_summary: &str,
        arg_full: &str,
        presentation: &ToolPresentationInfo,
        log: &mut LogCoordinator,
        effects: &mut SessionEffects,
    ) {
        if let Some(pos) = self.tools.active.iter().position(|a| a.tool_id == tool_id) {
            // The queued card for this call: flip it to running in place, so
            // the placeholder rows stay where the reader saw them.
            if self.tools.active[pos].output.phase == ToolPhase::Queued {
                let step_idx = self.resolve_step(tool_id, idx);
                let output = ToolWidget::new()
                    .with_tool(tool_name.to_string())
                    .with_arg_summary(arg_summary.to_string())
                    .with_arg_full(arg_full.to_string())
                    .with_step_index(step_idx)
                    .with_phase(ToolPhase::Running)
                    .with_duration_us(0)
                    .build();
                let active = &mut self.tools.active[pos];
                let old_rows = active.output.visual_rows(false);
                active.output = output;
                active.started_at = std::time::Instant::now();
                let new_rows = active.output.visual_rows(false);
                let (phys_idx, tool_id) = (active.phys_idx, active.tool_id.clone());
                self.resize_card_rows(log, phys_idx, old_rows, new_rows, effects);
                let _ = tool_id;
                return;
            }
            // Same tool_id restarting without a finish: drop the stale card
            // first, rows and all.
            let active = self.tools.active.remove(pos);
            self.remove_card_rows(log, &active, effects);
        }
        self.push_card(
            idx,
            tool_id,
            tool_name,
            arg_summary,
            arg_full,
            presentation,
            ToolPhase::Running,
            log,
            effects,
        );
    }

    /// Build a card for a freshly dispatched call, in `phase`.
    ///
    /// The card's placeholder rows are allocated **here**, before it is
    /// pushed, so `ActiveToolBlock::phys_idx` is never a placeholder value.
    #[allow(clippy::too_many_arguments)] // mirrors the protocol update payload
    fn push_card(
        &mut self,
        idx: usize,
        tool_id: &str,
        tool_name: &str,
        arg_summary: &str,
        arg_full: &str,
        presentation: &ToolPresentationInfo,
        phase: ToolPhase,
        log: &mut LogCoordinator,
        effects: &mut SessionEffects,
    ) {
        // A restarted id is a new invocation, so its transcript starts empty:
        // keeping the old entries would splice two conversations together.
        self.tools.transcripts.remove(tool_id);
        // Full live output for subagents (based on presentation metadata).
        let is_subagent = matches!(
            &presentation.popup,
            crate::protocol::ToolPopupKind::SubagentTranscript
        );
        let step_idx = self.resolve_step(tool_id, idx);
        let output = ToolWidget::new()
            .with_tool(tool_name.to_string())
            .with_arg_summary(arg_summary.to_string())
            .with_arg_full(arg_full.to_string())
            .with_step_index(step_idx)
            .with_phase(phase)
            .with_duration_us(0)
            .build();
        let rows = output.visual_rows(false);
        // A card waits its turn one blank row away from prose, and stacks
        // flush against another card. Decided against the rows that are
        // already there, before the card's own rows exist.
        self.ensure_gap_before_tools(log);
        let phys_idx = log.push_placeholder_rows(LogItemKind::SystemTool, rows);
        self.tools.active.push(ActiveToolBlock {
            phys_idx,
            tool_id: tool_id.to_string(),
            output,
            live_output: if is_subagent {
                crate::protocol::ToolOutputBuffer::new_full(50_000)
            } else {
                crate::protocol::ToolOutputBuffer::new(50_000)
            },
            started_at: std::time::Instant::now(),
            subagent_child_id: None,
        });
        effects.card_rows_changed = true;
    }

    fn on_tool_progress(
        &mut self,
        tool_id: &str,
        log: &mut LogCoordinator,
        effects: &mut SessionEffects,
    ) {
        let Some(pos) = self.tools.active.iter().position(|a| a.tool_id == tool_id) else {
            return;
        };
        if self.tools.active[pos].live_output.logical_line_count() == 0 {
            return;
        }
        let step_idx = self.resolve_step(tool_id, 0);
        let (phys_idx, old_rows, output) = {
            let active = &self.tools.active[pos];
            // Preserve the metadata a rebuild cannot re-derive: subagent
            // counters and the `background_run` task id. Dropping the task id
            // here empties the Background sticky strip the moment a task
            // starts producing output (`ToolMeta` is sent once, so nothing
            // puts it back).
            let output = ToolWidget::new()
                .with_tool(active.output.tool_name.clone())
                .with_arg_summary(active.output.arg_summary.clone())
                .with_arg_full(active.output.arg_full.clone())
                .with_step_index(step_idx)
                .with_phase(ToolPhase::Running)
                .with_duration_us(0)
                .with_live_output(&active.live_output)
                .with_subagent_id(active.output.subagent_id.clone())
                .with_subagent_model(active.output.subagent_model.clone())
                .with_subagent_tokens(active.output.subagent_tokens.clone())
                .with_subagent_context_window(active.output.subagent_context_window)
                .with_task_id(active.output.task_id.clone())
                .build();
            (active.phys_idx, active.output.visual_rows(false), output)
        };
        let new_rows = output.visual_rows(false);
        self.tools.active[pos].output = output;
        // Always resize: the host refreshes its scrollbar either way, and
        // live text changes while a following reader is pinned to the tail.
        self.resize_card_rows(log, phys_idx, old_rows, new_rows, effects);
        effects.card_rows_changed = true;
    }

    fn on_step_finished(
        &mut self,
        tool_id: &str,
        result: &StepResult,
        log: &mut LogCoordinator,
        effects: &mut SessionEffects,
    ) {
        // Keep-live tools (e.g. `background_run`) return immediately but their
        // card keeps streaming: skip finalization here; a later
        // `BackgroundTaskFinished` closes the card with the real outcome.
        if result.presentation.keep_live {
            // `spawn_subagent` with `run_in_background` returns
            // `async_launched { <child_id> }`; parse it so the live card can
            // offer a cancel button while the child runs.
            if result.tool == "spawn_subagent"
                && let Some(child_id) = parse_async_launched(&result.message)
                && let Some(active) = self.tools.active.iter_mut().find(|a| a.tool_id == tool_id)
            {
                active.subagent_child_id = Some(child_id);
            }
            return;
        }
        let is_subagent = matches!(
            result.presentation.popup,
            crate::protocol::ToolPopupKind::SubagentTranscript
        );
        let step_idx = self.resolve_step(tool_id, 0);
        let mut output = ToolWidget::from_step_result(result)
            .with_step_index(step_idx)
            .build();

        // Subagent: live output holds the full conversation; detail_full would
        // otherwise only keep the final summary. Take it before the active
        // block is removed so the popup always shows the complete
        // conversation. Also carry over subagent metadata (model, tokens).
        if is_subagent
            && let Some(active) = self.tools.active.iter_mut().find(|a| a.tool_id == tool_id)
        {
            let full_text = active.live_output.take_full_detail();
            if !full_text.is_empty() {
                output.detail_total_lines = full_text.lines().count();
                output.detail_full = Some(full_text);
            }
            output.subagent_id = active.output.subagent_id.take();
            output.subagent_model = active.output.subagent_model.take();
            output.subagent_tokens = active.output.subagent_tokens.take();
            output.subagent_context_window = active.output.subagent_context_window;
        }

        self.finalize_push(tool_id, output, log, effects);
    }

    fn on_step_failed(
        &mut self,
        idx: usize,
        tool_id: &str,
        arg_summary: &str,
        error: &str,
        log: &mut LogCoordinator,
        effects: &mut SessionEffects,
    ) {
        let Some(active) = self.tools.active.iter().find(|a| a.tool_id == tool_id) else {
            // Resolve like the card header would: the notice must agree with
            // the plan position, not the raw agent index.
            let step_idx = self.resolve_step(tool_id, idx);
            effects.system_messages.push(
                self.messages
                    .step_failed_tmpl
                    .replacen("{}", &(step_idx + 1).to_string(), 1)
                    .replacen("{}", error, 1),
            );
            return;
        };
        let elapsed_us = active.started_at.elapsed().as_micros() as u64;
        let tool_name = active.output.tool_name.clone();
        // Prefer the summary carried by the failure (e.g. a web-search query
        // that was only populated at `done`), falling back to the
        // `StepStarted` value so regular tool failures keep their title.
        let arg_summary = if arg_summary.is_empty() {
            active.output.arg_summary.clone()
        } else {
            arg_summary.to_string()
        };
        let step_idx = self.resolve_step(tool_id, idx);
        let output = ToolWidget::new()
            .with_tool(tool_name)
            .with_arg_summary(arg_summary)
            .with_step_index(step_idx)
            .with_phase(ToolPhase::Failed)
            .with_duration_us(elapsed_us)
            .with_detail(error.to_string())
            // A failed child keeps its id: that is the handle `check_subagent`
            // and `resume` take, and the run's record is persisted either way.
            .with_subagent_id(active.output.subagent_id.clone())
            .build();
        self.finalize_push(tool_id, output, log, effects);
    }

    fn on_background_task_finished(
        &mut self,
        tool_id: &str,
        success: bool,
        message: &str,
        output_text: &str,
        log: &mut LogCoordinator,
        effects: &mut SessionEffects,
    ) {
        let Some(active) = self.tools.active.iter().find(|a| a.tool_id == tool_id) else {
            // The live card is gone (e.g. a fresh process after restart);
            // surface the outcome as a system message instead.
            let prefix = if success { "✓" } else { "✗" };
            effects.system_messages.push(format!("{prefix} {message}"));
            return;
        };
        let elapsed_us = active.started_at.elapsed().as_micros() as u64;
        let tool_name = active.output.tool_name.clone();
        let arg_summary = active.output.arg_summary.clone();
        let arg_full = active.output.arg_full.clone();
        let step_idx = self.resolve_step(tool_id, 0);
        let mut widget = ToolWidget::new()
            .with_tool(tool_name)
            .with_arg_summary(arg_summary)
            .with_arg_full(arg_full)
            .with_step_index(step_idx)
            .with_phase(if success {
                ToolPhase::Success
            } else {
                ToolPhase::Failed
            })
            .with_duration_us(elapsed_us)
            // The card stayed live across the whole run, so the id it showed
            // while running stays on the finished row (that is what a reader
            // copies to find the task again).
            .with_task_id(active.output.task_id.clone())
            .with_command_detail(output_text.to_string());
        if !success {
            widget = widget.with_message(message.to_string());
        }
        self.finalize_push(tool_id, widget.build(), log, effects);
    }

    /// Finalize a subagent card after a `run_in_background` child finishes.
    ///
    /// Like [`Self::on_background_task_finished`] but must carry over the full
    /// subagent transcript: keep-live finalization skips `on_step_finished`
    /// (the only place the popup transcript is populated today), so this
    /// handler re-does that carry-over before finalizing.
    fn on_subagent_finished(
        &mut self,
        tool_id: &str,
        child_id: &str,
        success: bool,
        summary: &str,
        log: &mut LogCoordinator,
        effects: &mut SessionEffects,
    ) {
        let Some(active) = self.tools.active.iter().find(|a| a.tool_id == tool_id) else {
            // The live card is gone (e.g. a fresh process after restart);
            // surface the outcome as a system message instead.
            let prefix = if success { "✓" } else { "✗" };
            effects
                .system_messages
                .push(format!("{prefix} Subagent {child_id} finished: {summary}"));
            return;
        };
        let elapsed_us = active.started_at.elapsed().as_micros() as u64;
        let (tool_name, arg_summary, arg_full) = (
            active.output.tool_name.clone(),
            active.output.arg_summary.clone(),
            active.output.arg_full.clone(),
        );
        let step_idx = self.resolve_step(tool_id, 0);
        let mut output = ToolWidget::new()
            .with_tool(tool_name)
            .with_arg_summary(arg_summary)
            .with_arg_full(arg_full)
            .with_step_index(step_idx)
            .with_phase(if success {
                ToolPhase::Success
            } else {
                ToolPhase::Failed
            })
            .with_duration_us(elapsed_us)
            .with_detail(summary.to_string())
            .build();
        // Carry over the full transcript (and subagent model/token metadata)
        // so the popup shows the complete conversation.
        if let Some(active) = self.tools.active.iter_mut().find(|a| a.tool_id == tool_id) {
            let full_text = active.live_output.take_full_detail();
            if !full_text.is_empty() {
                output.detail_total_lines = full_text.lines().count();
                output.detail_full = Some(full_text);
            }
            // The finish event names the child outright; the stored id (from
            // the spawn-time `ToolMeta`) is the fallback for a card that never
            // received it.
            output.subagent_id = Some(
                active
                    .output
                    .subagent_id
                    .take()
                    .unwrap_or_else(|| child_id.to_string()),
            );
            output.subagent_model = active.output.subagent_model.take();
            output.subagent_tokens = active.output.subagent_tokens.take();
            output.subagent_context_window = active.output.subagent_context_window;
        }
        self.finalize_push(tool_id, output, log, effects);
    }

    /// Shared finalize tail: move active → blocks, keeping its row anchor, and
    /// resize those rows to the finished card's height.
    ///
    /// With no matching active card (a finalize after a restart) the rows are
    /// **allocated** instead — the case the old `had_active: false` flag
    /// carried across the outbox.
    fn finalize_push(
        &mut self,
        tool_id: &str,
        output: ToolRenderOutput,
        log: &mut LogCoordinator,
        effects: &mut SessionEffects,
    ) {
        let new_rows = output.visual_rows(false);
        if let Some(pos) = self.tools.active.iter().position(|a| a.tool_id == tool_id) {
            let active = self.tools.active.remove(pos);
            let old_rows = active.output.visual_rows(false);
            self.tools.blocks.push(ToolBlock {
                phys_idx: active.phys_idx,
                tool_id: tool_id.to_string(),
                output,
                span: Some(ToolSpan {
                    started_at: active.started_at,
                    finished_at: std::time::Instant::now(),
                }),
            });
            self.resize_card_rows(log, active.phys_idx, old_rows, new_rows, effects);
        } else {
            self.ensure_gap_before_tools(log);
            let phys_idx = log.push_placeholder_rows(LogItemKind::SystemTool, new_rows);
            self.tools.blocks.push(ToolBlock {
                phys_idx,
                tool_id: tool_id.to_string(),
                output,
                // No live card was found, so there is no start time to measure
                // from; reporting one would invent a duration.
                span: None,
            });
        }
        effects.card_rows_changed = true;
    }

    /// Drop a cancelled card's placeholder rows and pull everything after
    /// them up.
    fn remove_card_rows(
        &mut self,
        log: &mut LogCoordinator,
        active: &ActiveToolBlock,
        effects: &mut SessionEffects,
    ) {
        let rows = active.output.visual_rows(false);
        let phys_idx = active.phys_idx;
        if rows == 0 || phys_idx >= log.items.len() || phys_idx + rows > log.items.len() {
            return;
        }
        log.drain_msgs(phys_idx..phys_idx + rows);
        self.shift_rows(phys_idx + rows, -(rows as isize), effects);
    }

    /// Grow or shrink a card's placeholder rows in place.
    ///
    /// Placeholder rows carry no text of their own — the card paints them —
    /// so a height change is a pure insert/remove of blank rows at the card's
    /// tail.
    fn resize_card_rows(
        &mut self,
        log: &mut LogCoordinator,
        phys_idx: usize,
        old_rows: usize,
        new_rows: usize,
        effects: &mut SessionEffects,
    ) {
        if new_rows == old_rows {
            return;
        }
        if new_rows > old_rows {
            let insert_at = phys_idx + old_rows;
            for _ in 0..(new_rows - old_rows) {
                log.insert_msg(
                    insert_at,
                    Line::from(""),
                    String::new(),
                    LogItemKind::SystemTool,
                );
            }
            self.shift_rows(insert_at, (new_rows - old_rows) as isize, effects);
        } else {
            log.drain_msgs(phys_idx + new_rows..phys_idx + old_rows);
            self.shift_rows(
                phys_idx + new_rows,
                -((old_rows - new_rows) as isize),
                effects,
            );
        }
    }

    // ---- row geometry -------------------------------------------------

    /// Move every anchor this log owns that sits at or after `at`.
    ///
    /// Records the same move for the host's own anchors (code cards, the
    /// loading row) — one rule, applied to both sides of the seam.
    fn shift_rows(&mut self, at: usize, delta: isize, effects: &mut SessionEffects) {
        if delta == 0 {
            return;
        }
        let adjust = |idx: &mut usize| {
            if *idx >= at {
                *idx = (*idx as isize + delta).max(0) as usize;
            }
        };
        for block in &mut self.tools.blocks {
            adjust(&mut block.phys_idx);
        }
        for active in &mut self.tools.active {
            adjust(&mut active.phys_idx);
        }
        for block in &mut self.thinking.blocks {
            adjust(&mut block.phys_idx);
        }
        if let Some(active) = self.thinking.active.as_mut() {
            adjust(&mut active.phys_idx);
        }
        effects.shift(at, delta);
    }

    /// The last row of the log, if any. Every row in it is visible: the log
    /// has no hidden rows, only folded runs on top of it.
    fn last_row(log: &LogCoordinator) -> Option<usize> {
        log.items.len().checked_sub(1)
    }

    /// Whether `phys` is one of the rows a tool card paints (live or done).
    fn phys_idx_in_tool_card(&self, phys: usize) -> bool {
        self.tools.active.iter().any(|active| {
            phys >= active.phys_idx
                && phys <= active.phys_idx + active.output.message_placeholder_rows()
        }) || self.tools.blocks.iter().any(|block| {
            phys >= block.phys_idx
                && phys <= block.phys_idx + block.output.message_placeholder_rows()
        })
    }

    /// Whether `phys` is one of the rows a thinking card paints.
    fn phys_idx_in_thinking_card(&self, phys: usize) -> bool {
        if let Some(active) = self.thinking.active.as_ref()
            && phys >= active.phys_idx
            && phys < active.phys_idx + thinking_visual_rows(active.body_line_count())
        {
            return true;
        }
        self.thinking
            .blocks
            .iter()
            .any(|block| phys >= block.phys_idx && phys < block.phys_idx + COMPLETED_THINKING_ROWS)
    }

    /// Whether `phys` is a row some card paints, rather than a plain text row.
    ///
    /// Cards sit on placeholder rows whose `raw` text is empty, exactly like
    /// the blank line that separates two blocks, so "the last row is blank"
    /// cannot tell the two apart — the spacing rules have to ask this instead.
    pub fn row_owned_by_card(&self, phys: usize) -> bool {
        self.phys_idx_in_tool_card(phys) || self.phys_idx_in_thinking_card(phys)
    }

    /// Whether `phys` is the blank line between two blocks.
    fn row_is_separator(&self, log: &LogCoordinator, phys: usize) -> bool {
        log.items.get(phys).is_some_and(|item| item.raw.is_empty()) && !self.row_owned_by_card(phys)
    }

    /// The rows each card owns, as `(first_phys_row, rows)` pairs.
    ///
    /// The one place that knows how many rows each kind occupies: the fold's
    /// narration scan needs the set (a card's blank rows are not narration)
    /// and the renderer needs the pairs. Two copies drifted once, and a
    /// narration run swallowed a card's rows.
    pub fn card_row_spans(&self) -> Vec<(usize, usize)> {
        let mut spans: Vec<(usize, usize)> = self
            .tools
            .blocks
            .iter()
            .map(|block| (block.phys_idx, block.output.visual_rows(false).max(1)))
            .chain(
                self.tools
                    .active
                    .iter()
                    .map(|active| (active.phys_idx, active.output.visual_rows(false).max(1))),
            )
            .collect();
        spans.extend(self.thinking_row_spans());
        spans
    }

    /// The rows a card owns, as a set — [`Self::card_row_spans`] expanded.
    pub fn card_owned_rows(&self) -> std::collections::BTreeSet<usize> {
        self.card_row_spans()
            .into_iter()
            .flat_map(|(phys, rows)| phys..phys + rows)
            .collect()
    }

    /// [`Self::card_row_spans`], thinking cards only.
    pub fn thinking_row_spans(&self) -> Vec<(usize, usize)> {
        let mut spans: Vec<(usize, usize)> = self
            .thinking
            .blocks
            .iter()
            .map(|block| (block.phys_idx, COMPLETED_THINKING_ROWS))
            .collect();
        if let Some(active) = self.thinking.active.as_ref() {
            spans.push((
                active.phys_idx,
                thinking_visual_rows(active.body_line_count()),
            ));
        }
        spans
    }

    /// Blank line before a tool card when it follows ordinary content.
    ///
    /// Nothing is inserted when the row above is already a card or a
    /// separator: cards stack directly, so a run of work reads as one region.
    pub fn ensure_gap_before_tools(&mut self, log: &mut LogCoordinator) {
        let Some(phys) = Self::last_row(log) else {
            return;
        };
        if self.row_owned_by_card(phys) || self.row_is_separator(log, phys) {
            return;
        }
        log.append_blank(LogItemKind::SystemTool);
    }

    /// Blank line before a thinking card when it follows ordinary content.
    ///
    /// Returns whether it inserted the gap, so a card that turns out to be
    /// empty can take it back.
    pub fn ensure_gap_before_thinking(&mut self, log: &mut LogCoordinator) -> bool {
        let Some(phys) = Self::last_row(log) else {
            return false;
        };
        if self.row_owned_by_card(phys) || self.row_is_separator(log, phys) {
            return false;
        }
        log.append_blank(LogItemKind::Thinking);
        true
    }

    /// Blank line before assistant prose when it follows a tool card.
    pub fn ensure_gap_after_tools(&mut self, log: &mut LogCoordinator) {
        let Some(phys) = Self::last_row(log) else {
            return;
        };
        if !self.phys_idx_in_tool_card(phys) {
            return;
        }
        log.append_blank(LogItemKind::AssistantMarkdown);
    }

    /// Blank line before assistant prose when it follows a thinking card.
    pub fn ensure_gap_after_thinking(&mut self, log: &mut LogCoordinator) {
        let Some(phys) = Self::last_row(log) else {
            return;
        };
        if !self.phys_idx_in_thinking_card(phys) {
            return;
        }
        log.append_blank(LogItemKind::AssistantMarkdown);
    }

    /// Blank line before a system message when it follows a card.
    ///
    /// A system message is appended straight to the log and runs none of the
    /// streaming path's gap checks, so without this a note lands flush against
    /// the card's status row.
    pub fn ensure_gap_before_system_message(&mut self, log: &mut LogCoordinator) {
        let Some(phys) = Self::last_row(log) else {
            return;
        };
        if !self.row_owned_by_card(phys) || self.row_is_separator(log, phys) {
            return;
        }
        log.append_blank(LogItemKind::AssistantMarkdown);
    }

    /// Blank line before assistant prose when it follows a user message.
    pub fn ensure_gap_after_user_message(&mut self, log: &mut LogCoordinator) {
        let Some(phys) = Self::last_row(log) else {
            return;
        };
        if log.items.get(phys).is_some_and(|item| item.kind.is_user()) {
            log.append_blank(LogItemKind::AssistantMarkdown);
        }
    }

    /// Allocate the placeholder rows a live thinking card will paint, after
    /// the gap rule above.
    pub fn allocate_thinking_rows(&mut self, log: &mut LogCoordinator, body_lines: usize) -> usize {
        log.push_placeholder_rows(LogItemKind::Thinking, thinking_visual_rows(body_lines))
    }

    /// Grow or shrink a live thinking card's placeholder rows.
    ///
    /// Unlike a tool card this does not go through `resize_card_rows`'s
    /// `SystemTool` kind: thinking rows carry `Thinking` so the renderer's
    /// indent and the fold rules see them as reasoning, not a call.
    pub fn resize_thinking_rows(
        &mut self,
        log: &mut LogCoordinator,
        phys_idx: usize,
        old_rows: usize,
        new_rows: usize,
        effects: &mut SessionEffects,
    ) {
        if new_rows == old_rows {
            return;
        }
        if new_rows > old_rows {
            let insert_at = phys_idx + old_rows;
            for _ in 0..(new_rows - old_rows) {
                log.insert_msg(
                    insert_at,
                    Line::from(""),
                    String::new(),
                    LogItemKind::Thinking,
                );
            }
            self.shift_rows(insert_at, (new_rows - old_rows) as isize, effects);
        } else {
            log.drain_msgs(phys_idx + new_rows..phys_idx + old_rows);
            self.shift_rows(
                phys_idx + new_rows,
                -((old_rows - new_rows) as isize),
                effects,
            );
        }
    }

    /// Drop a thinking card's rows (an empty card that earned none of them).
    pub fn remove_rows(
        &mut self,
        log: &mut LogCoordinator,
        phys_idx: usize,
        rows: usize,
        effects: &mut SessionEffects,
    ) {
        if rows == 0 || phys_idx >= log.items.len() || phys_idx + rows > log.items.len() {
            return;
        }
        log.drain_msgs(phys_idx..phys_idx + rows);
        self.shift_rows(phys_idx + rows, -(rows as isize), effects);
    }
}

/// Extracts the child id from `spawn_subagent`'s `async_launched { <id> }`
/// result message. Returns `None` for anything else (sync results, errors).
fn parse_async_launched(message: &str) -> Option<String> {
    let start = message.find("async_launched {")?;
    let rest = &message[start + "async_launched {".len()..];
    let end = rest.find('}')?;
    let id = rest[..end].trim();
    (!id.is_empty()).then(|| id.to_string())
}

#[cfg(test)]
mod tests;
