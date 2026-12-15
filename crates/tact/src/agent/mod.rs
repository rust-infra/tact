//! Agent runtime: conversation loop, tool dispatch, and session state.

mod outcome;
pub(crate) mod tool_schedule;

pub use outcome::{AgentLoopOutcome, AgentLoopStop};

use std::{
    collections::VecDeque,
    panic::AssertUnwindSafe,
    path::Path,
    sync::{Arc, Mutex, RwLock},
};

use anyhow::{Context, Result};
use chrono::Utc;
use futures_util::FutureExt;
use tact_agent_api::{
    AgentMessage, AgentRole, AgentState, CompactionOutcome, ContextView, MessageOrigin,
    ModelCallOptions, ModelCapabilities, ReasoningEffort, RunId, RunInput, RunStop, SessionRef,
};
use tact_agent_core::KernelError;
use tact_llm::{
    LlmProvider, Message, MessageKind, ProviderConversationState, ProviderInfo, ProviderKind,
};
use tact_protocol::{AgentUpdate, UpdateSender, UpdateSink};

use crate::{
    ToolSpec,
    cancel::CancelController,
    compact::{CompactState, CompactTrigger},
    config::{self, AgentSettings},
    hook::{
        Hook, HookContextChunk, HookControl, HookTypes, InterruptFn, NotificationFn,
        PermissionRequestFn, PostCompactFn, PostToolUseFailureFn, PostToolUseFn, PreCompactFn,
        PreToolUseFn, SessionEndFn, SessionStartContext, SessionStartFn, SessionStartSource,
        StopFn, TaskCompletedFn, UserPromptSubmitFn,
    },
    invoke_hooks,
    mcp::{MCPToolRouter, McpCatalogHandle, McpLoadReport},
    permission::PermissionManager,
    recovery::RecoveryState,
    runtime::{
        activation_view::{ModelIdentity, SessionIdentity, TactActivationView},
        compaction_adapter::TactCompactor,
        composition::{TactKernelComposition, TactKernelConfig},
        context_adapter::SessionStartState,
        facade_state::{FacadeReceiptTracker, FacadeReceipts},
        model_adapter::ActiveModelSnapshot,
        permission_authority::PermissionAuthority,
        prompt_adapter::{PromptCaches, SystemPromptAssembler},
        services::TactSharedServices,
    },
    stats::SessionStats,
    store::DynSessionStore,
    subagent::SubagentResult,
    tool::{GoalYieldReason, ToolContext, ToolRouter},
};

fn agent_message_to_llm(message: &AgentMessage) -> Message {
    let mut restored = tact_llm::neutral::llm_message(message);
    restored.kind = match &message.origin {
        MessageOrigin::CompactionSummary => MessageKind::Summary,
        MessageOrigin::InjectedContext { .. } => MessageKind::HookContext,
        MessageOrigin::GoalContext => MessageKind::GoalContext,
        MessageOrigin::User
        | MessageOrigin::Assistant
        | MessageOrigin::ToolResult
        | MessageOrigin::SubagentResult
        | MessageOrigin::Continuation => MessageKind::Normal,
    };
    restored
}

/// Prompt text appended (to the system prompt, for this request only) on the
/// last permitted model call of a Goal run.
///
/// The hard turn cap is checked *before* the previous call, so this is the
/// model's last chance to persist what it learned. The reminder is advisory —
/// the cap still decides the stop — but without it the activation routinely
/// ended mid-thought with nothing written for the next run.
pub(crate) fn goal_final_turn_reminder(turn: u32) -> String {
    format!(
        "<goal-budget-reminder>\n\
         This is the final model call of this Goal run (turn {turn}).\n\
         Before you finish, call goal_checkpoint with a concise summary of what \
         you completed, what is still open, and the next concrete step, so the \
         next run can continue without re-discovering it. Do not start work you \
         cannot describe in that checkpoint.\n\
         </goal-budget-reminder>"
    )
}

fn new_run_id() -> RunId {
    RunId::new(uuid::Uuid::new_v4().to_string())
}

/// Shared state for a running agent session.
///
/// Holds the LLM client, conversation context, compaction and recovery
/// state, the permission manager, and an optional TUI update channel.
pub struct AgentRuntime {
    pub client: LlmProvider,
    /// Canonical provider-neutral kernel state (transcript, provider cursor,
    /// session ref, total turns, and last token total).
    pub(crate) state: AgentState,
    pub compact_state: CompactState,
    pub recovery_state: RecoveryState,
    pub(crate) cancel_flag: Arc<CancelController>,
    pub session_store: Option<DynSessionStore>,
    /// DB row id of the first message persisted for the current LLM-call window.
    pub first_message_db_id: i64,
    /// DB row id of the last message persisted for the current LLM-call window.
    pub last_message_db_id: i64,
    /// `last_message_db_id` at the time the most recent LLM call was persisted
    /// (before the assistant response row is written). Used to attach tool schedules.
    pub llm_call_last_message_id: i64,
    /// Cached project-directory snapshot, computed once per session so the
    /// deterministic output doesn't churn the DeepSeek prefix KV-cache.
    pub cached_dir_snapshot: Option<String>,
    /// Cached `AGENTS.md` assembly (once per session) for a stable prompt prefix.
    pub cached_agents_md: Option<String>,
    /// Goal-yield reason returned by the most recent tool dispatch, if this
    /// activation must return control to the Runner for user input.
    pub goal_yield_reason: Option<GoalYieldReason>,
    /// Context collected by [`Self::dispatch_session_start_hooks`], drained
    /// once by `Agent::inject_pending_session_context` before the first turn.
    pub pending_session_context: Vec<HookContextChunk>,
    /// Whether the `Interrupt` hooks have run for this turn.
    pub interrupt_hooks_fired: bool,
    /// Whether the `SessionStart` hooks still have to run.
    pub session_start_hooks_pending: bool,
    /// What the `SessionStart` hooks are told they are running for; see
    /// [`SessionStartSource`]. Set to `Resume` when history is restored and to
    /// `Compact` after a compaction re-queues the hooks.
    pub session_start_source: SessionStartSource,
}

/// How the agent builds its system prompt.
///
/// - `Dynamic`: rendered from a Tera template with live context (skills, memory, etc.).
/// - `Static(String)`: uses a fixed string (used for sub-agents).
pub enum AgentSystemPrompt {
    Dynamic,
    Static(String),
}

/// The main agent struct.
///
/// Owns the runtime state, tool router (native), MCP router (external tools),
/// hooks list, and system prompt configuration.
pub struct Agent {
    pub runtime: AgentRuntime,
    pub tool_context: ToolContext,
    pub tools: ToolRouter,
    pub mcp_router: McpCatalogHandle,
    pub hooks: Vec<Hook>,
    pub system_prompt: AgentSystemPrompt,
    pub tool_use_counter: usize,
    /// Optional cap on nested agent-loop turns (set by `spawn_subagent`'s
    /// `max_turns` input to prevent runaway subagents). `None` = unbounded.
    pub max_turns: Option<u32>,
    /// Set when the loop stopped because it hit [`Self::max_turns`].
    ///
    /// Recorded where it happens instead of being re-derived as
    /// `turns_taken > max_turns` by whoever reads the run afterwards: the cap
    /// check then lives in exactly one place, and the summary that has to
    /// explain *why* a child stopped cannot disagree with the loop about
    /// whether it did.
    pub max_turns_reached: bool,
    shared_services: TactSharedServices,
    #[cfg(any(test, feature = "test-support"))]
    kernel_activations: u32,
    /// Snapshot of agent settings at construction; avoids parallel tests racing on global config.
    agent_settings: AgentSettings,
    /// Compaction-routing provider kind, when set explicitly via
    /// [`Self::with_provider_kind`]. `None` means "inherit from the live
    /// provider" — see [`Self::provider_kind`].
    provider_kind: Option<ProviderKind>,
    model_provider_info: Option<ProviderInfo>,
    stable_provider_enabled: bool,
    cached_tool_specs: Vec<ToolSpec>,
    /// Next-prompt suggestions already published for this session, newest
    /// first. Ephemeral: never persisted and never replayed on resume.
    recent_prompt_suggestions: Vec<String>,
    /// Whether the attached frontend consumes next-prompt suggestions. When
    /// false, the host skips generating them (including the model call).
    prompt_suggestions_consumer: bool,
}

impl Agent {
    /// Whether a background subagent result is waiting to be re-injected.
    ///
    /// The driver consults this before submitting a subagent-finished wake-up
    /// turn: such a turn only exists to drain the queue into the parent's
    /// context, so an empty queue means a previous turn already delivered the
    /// summary and the extra turn would have nothing to review.
    pub fn has_pending_subagent_results(&self) -> bool {
        self.shared_services
            .pending_subagent_results
            .lock()
            .map(|queue| !queue.is_empty())
            // A poisoned lock leaves the queue contents unknown; fall back to
            // the previous always-wake behaviour rather than silently
            // swallowing a completion.
            .unwrap_or(true)
    }

    /// Number of bounded kernel activations started by this agent.
    #[cfg(any(test, feature = "test-support"))]
    pub fn kernel_activations_for_test(&self) -> u32 {
        self.kernel_activations
    }

    pub fn new(
        client: LlmProvider,
        mut tool_context: ToolContext,
        tools: ToolRouter,
        mcp_router: MCPToolRouter,
        permission_manager: PermissionManager,
        system_prompt: AgentSystemPrompt,
    ) -> Self {
        // Responses models do not expose Tact's local `compact` tool: the
        // user `/compact` command and automatic triggers dispatch to the
        // native `/responses/compact` endpoint instead. MCP tools are kept
        // unchanged.
        //
        // Routing kind is left unset: it is resolved lazily from the live
        // provider so a subagent (which never calls `with_provider_kind`)
        // inherits its parent's routing instead of silently defaulting to
        // OpenAI and calling a `/responses/compact` endpoint that DeepSeek
        // does not implement.
        let provider_kind = None;
        let cancel_flag = Arc::new(CancelController::new());
        tool_context.cancel_flag = cancel_flag.clone();
        let permission_manager = PermissionAuthority::new(permission_manager);
        let stats = Arc::new(RwLock::new(SessionStats::default()));
        let events = UpdateSink::default();
        let pending_subagent_results = Arc::new(Mutex::new(VecDeque::new()));
        // The tool side of the same queue: a detached background subagent
        // pushes its summary here for re-injection on a later turn. Stamped
        // from the one queue this agent owns, so every construction site (TUI,
        // headless, a subagent built from a permission snapshot) carries the
        // handle without a second parameter to thread. Leaving it `None`
        // while a UI channel was attached made every `run_in_background`
        // request reject itself.
        tool_context.subagent_results = Some(pending_subagent_results.clone());
        let pending_hook_context = Arc::new(Mutex::new(VecDeque::new()));
        let hook_status_seq = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let mcp_router = McpCatalogHandle::new(mcp_router);
        let shared_services = TactSharedServices::new(
            events.clone(),
            stats.clone(),
            permission_manager.clone(),
            pending_subagent_results.clone(),
            pending_hook_context.clone(),
            hook_status_seq.clone(),
            mcp_router.clone(),
        );
        let mut agent = Self {
            runtime: AgentRuntime {
                interrupt_hooks_fired: false,
                client,
                state: AgentState {
                    initialized: true,
                    ..AgentState::default()
                },
                compact_state: CompactState::default(),
                recovery_state: RecoveryState::default(),
                cancel_flag,
                session_store: None,
                first_message_db_id: 0,
                last_message_db_id: 0,
                llm_call_last_message_id: 0,
                cached_dir_snapshot: None,
                cached_agents_md: None,
                goal_yield_reason: None,
                pending_session_context: Vec::new(),
                session_start_hooks_pending: true,
                session_start_source: SessionStartSource::Startup,
            },
            tool_context,
            tools,
            mcp_router,
            hooks: Vec::new(),
            system_prompt,
            tool_use_counter: 0,
            max_turns: None,
            max_turns_reached: false,
            shared_services,
            #[cfg(any(test, feature = "test-support"))]
            kernel_activations: 0,
            agent_settings: crate::config::settings().agent.clone(),
            provider_kind,
            model_provider_info: None,
            stable_provider_enabled: false,
            cached_tool_specs: Vec::new(),
            recent_prompt_suggestions: Vec::new(),
            prompt_suggestions_consumer: true,
        };
        agent.rebuild_cached_tool_specs();
        agent
    }

    /// Override the provider kind used for Responses compaction routing
    /// (OpenAI → native `/responses/compact`; DeepSeek → local summary
    /// fallback because its endpoint lacks the endpoint).
    pub fn with_provider_kind(mut self, provider_kind: ProviderKind) -> Self {
        self.provider_kind = Some(provider_kind);
        self
    }

    pub(crate) fn with_provider_info(mut self, provider_info: ProviderInfo) -> Self {
        self.model_provider_info = Some(provider_info);
        self
    }

    /// Enable the stable provider snapshot for a production agent.
    pub fn with_stable_provider(mut self) -> Self {
        self.stable_provider_enabled = true;
        self
    }

    /// The provider kind compaction is routed by.
    ///
    /// Explicitly set kinds ([`Self::with_provider_kind`]) win; otherwise the
    /// live provider is consulted, falling back to OpenAI when no provider has
    /// been installed (tests that never call `init_provider`).
    fn provider_kind(&self) -> ProviderKind {
        self.provider_kind
            .clone()
            .or_else(tact_llm::current_provider_kind)
            .unwrap_or(ProviderKind::OpenAi)
    }

    /// Rebuild the cached tool specs from the native tools plus the current
    /// MCP router. Called after any MCP router replacement.
    fn rebuild_cached_tool_specs(&mut self) {
        let native_specs = if matches!(self.runtime.client, LlmProvider::OpenAiResponses(_)) {
            self.tools
                .tool_specs()
                .into_iter()
                .filter(|spec| spec.name != "compact")
                .collect()
        } else {
            self.tools.tool_specs()
        };
        self.cached_tool_specs = native_specs
            .into_iter()
            .chain(self.mcp_router.all_tools())
            // `list_mcp_resources` / `read_mcp_resource` exist only while a server
            // is connected: with an empty router they would be tools that can
            // only ever answer "no MCP servers are connected".
            .chain(self.mcp_router.resource_tool_specs())
            // Same rule for the prompt pair.
            .chain(self.mcp_router.prompt_tool_specs())
            .collect();
    }

    /// Picks up any MCP server that announced a tool-list change.
    ///
    /// Called immediately before each request is built, because the tool list is
    /// sent per request. Quiet servers cost nothing: `refresh_changed` re-lists
    /// only the ones that sent `notifications/tools/list_changed`, so this is
    /// not a poll.
    ///
    /// A change is reported rather than applied in silence — a tool quietly
    /// appearing or disappearing is exactly the kind of thing the model's
    /// behaviour is blamed for afterwards.
    #[cfg(test)]
    async fn refresh_mcp_tools(&mut self) {
        let report = self.mcp_router.refresh_changed().await;
        if report.is_empty() {
            return;
        }
        for (server, refresh) in &report.changed {
            self.emit_update(AgentUpdate::Info(format!(
                "[mcp] {server} changed its tool list: {}",
                refresh.describe()
            )));
        }
        for (server, reason) in &report.failed {
            self.emit_update(AgentUpdate::Info(format!(
                "[mcp] {server} announced a tool-list change that could not be read: {reason}"
            )));
        }
        self.rebuild_cached_tool_specs();
    }

    /// Reload every MCP server from disk and rebuild the tool list.
    ///
    /// Used after an interactive OAuth authorization (`/mcp auth <server>`) so
    /// the newly authorized remote server becomes usable without restarting.
    /// The previous connections are shut down first; failures are reported, not
    /// propagated, mirroring startup semantics.
    pub async fn reload_mcp_router(&mut self) -> McpLoadReport {
        self.mcp_router.disconnect_all().await;
        match crate::mcp::load_mcp_router_with_report().await {
            Ok((router, report)) => {
                self.mcp_router = McpCatalogHandle::new(router);
                self.shared_services
                    .replace_mcp_catalog(self.mcp_router.clone());
                self.rebuild_cached_tool_specs();
                report
            }
            Err(error) => {
                tracing::warn!(error = %error, "failed to reload MCP servers");
                McpLoadReport {
                    failures: vec![("mcp".to_owned(), format!("{error:#}"))],
                    ..McpLoadReport::default()
                }
            }
        }
    }

    /// Override agent-loop settings (used by integration tests with custom config).
    pub fn with_agent_settings(mut self, settings: AgentSettings) -> Self {
        self.agent_settings = settings;
        self
    }

    /// Whether this session should publish next-prompt suggestions.
    ///
    /// This is the master switch combined with the frontend consumer flag; the
    /// mode (`prompt_suggestion_mode`) decides the cost, including the default
    /// bounded model call per successful turn. A session with no consumer
    /// (headless or an ACP client that did not advertise the capability) skips
    /// generation entirely.
    pub fn prompt_suggestions_enabled(&self) -> bool {
        self.agent_settings.prompt_suggestions && self.prompt_suggestions_consumer
    }

    /// Mark whether the attached frontend consumes next-prompt suggestions.
    ///
    /// Headless observers and ACP clients that did not advertise
    /// `session.promptSuggestions` set this false so the host does not spend a
    /// model call producing a list nobody can show.
    pub fn with_prompt_suggestions_consumer(mut self, enabled: bool) -> Self {
        self.prompt_suggestions_consumer = enabled;
        self
    }

    /// How this session should produce next-prompt suggestions.
    pub fn prompt_suggestion_mode(&self) -> crate::config::PromptSuggestionMode {
        self.agent_settings.prompt_suggestions_mode
    }

    /// Next-prompt suggestions already published for this session, newest
    /// first.
    pub fn recent_prompt_suggestions(&self) -> &[String] {
        &self.recent_prompt_suggestions
    }

    /// Remember the suggestions just published so the next turn can skip
    /// exact repeats. Keeps a bounded recent window; ephemeral and never
    /// persisted.
    pub fn remember_prompt_suggestions(&mut self, suggestions: Vec<String>) {
        const MAX_RECENT_SUGGESTIONS: usize = 12;
        for suggestion in suggestions.into_iter().rev() {
            self.recent_prompt_suggestions
                .retain(|existing| existing != &suggestion);
            self.recent_prompt_suggestions.insert(0, suggestion);
        }
        self.recent_prompt_suggestions
            .truncate(MAX_RECENT_SUGGESTIONS);
    }

    /// Cap the number of LLM turns the agent loop will run (subagent runaway
    /// guard). `None` disables the cap.
    pub fn with_max_turns(mut self, max_turns: Option<u32>) -> Self {
        self.max_turns = max_turns;
        self
    }

    fn model_context_window(&self) -> usize {
        self.agent_settings.model_context_window
    }

    fn max_tokens(&self) -> u32 {
        self.agent_settings.max_tokens
    }

    /// If thinking budget is active (>0) and `max_tokens` is not strictly larger,
    /// auto-expand `max_tokens` and return a warning message suitable for the UI.
    fn ensure_max_tokens_gt_thinking_budget(
        max_tokens: &mut u32,
        thinking_budget: usize,
    ) -> Option<String> {
        if thinking_budget == 0 {
            return None;
        }
        let mt = *max_tokens as usize;
        if mt > thinking_budget {
            return None;
        }
        let new_max: u32 = (thinking_budget + 1).try_into().unwrap_or(u32::MAX);
        *max_tokens = new_max;
        Some(format!(
            "thinking_budget ({thinking_budget}) >= max_tokens; expanded max_tokens to {new_max}"
        ))
    }

    /// Update the thinking budget used when constructing subsequent LLM requests.
    /// An in-flight request already owns its `CreateMessageParams` and is unchanged.
    ///
    /// Budget semantics and effort semantics are mutually exclusive: setting a
    /// budget clears any stale reasoning effort, so the status bar never shows
    /// a meaningless `think high(32K)` for a budget-semantic model.
    ///
    /// If the new budget is active and not strictly smaller than the current
    /// `max_tokens`, `max_tokens` is automatically expanded to `budget + 1` and a
    /// warning is emitted to the UI channel.
    ///
    /// Always emits [`AgentUpdate::ModelInfo`] so the TUI status bar resyncs after
    /// `/model` picks: `SetThinkingBudget` is queued behind an in-flight task, and
    /// that task's older `ModelInfo` would otherwise leave the bar stuck on the
    /// previous budget.
    pub fn set_thinking_budget(&mut self, budget: usize) {
        self.agent_settings.thinking_budget = budget;
        self.agent_settings.reasoning_effort = None;
        if let Some(msg) =
            Self::ensure_max_tokens_gt_thinking_budget(&mut self.agent_settings.max_tokens, budget)
        {
            self.emit_update(AgentUpdate::Info(msg));
        }
        self.emit_model_status();
    }

    /// Update this agent's session model (per-agent; never the global provider).
    ///
    /// Same queue semantics as [`set_thinking_budget`]: the TUI sends
    /// `UserCommand::SetModel` behind an in-flight task; the resulting
    /// `ModelInfo` resyncs the status bar.
    pub fn set_model(&mut self, model: String) {
        let _ = self.try_set_model(model);
    }

    /// Prepare and commit a model switch. The previous model remains active
    /// when the replacement provider cannot be built.
    pub fn try_set_model(&mut self, model: String) -> Result<()> {
        self.try_set_model_with_provider_info(model, None)
    }

    /// Prepare and commit a model switch with the provider snapshot resolved
    /// from the candidate config, without publishing that config first.
    pub fn try_set_model_with_provider_info(
        &mut self,
        model: String,
        provider_info: Option<ProviderInfo>,
    ) -> Result<()> {
        if model.trim().is_empty() {
            return Ok(());
        }
        let previous_model = self.agent_settings.model.clone();
        let previous_provider_info = self.model_provider_info.clone();
        self.agent_settings.model = model;
        if provider_info.is_some() {
            self.model_provider_info = provider_info;
        }
        if !matches!(self.runtime.client, LlmProvider::Mock(_))
            && self.active_model_snapshot().is_none()
        {
            self.agent_settings.model = previous_model;
            self.model_provider_info = previous_provider_info;
            anyhow::bail!("replacement provider could not be built for the selected model");
        }
        self.emit_model_status();
        Ok(())
    }

    /// The model this agent is currently calling.
    ///
    /// Configured at construction and rewritten by [`Self::set_model`], so it is
    /// the value a `SessionStart` hook payload should carry as `model`.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.agent_settings.model
    }

    /// The sink for this agent's UI and observer updates.
    pub fn events(&self) -> &UpdateSink {
        self.shared_services.updates()
    }

    /// Facts about the provider this agent calls, when the stable provider is
    /// in use.
    ///
    /// Hosts need this to turn a bare `ModelError` into a sentence that names
    /// what to fix: the error carries the failure class but never the provider
    /// or endpoint. `None` means the legacy client path, where there is no
    /// built provider to describe.
    #[must_use]
    pub fn provider_metadata(&self) -> Option<tact_llm::ProviderMetadata> {
        self.active_model_snapshot()
            .map(|snapshot| snapshot.metadata)
    }

    /// The current persisted session id, when this agent has a session store.
    pub fn session_id(&self) -> Option<&str> {
        self.runtime.state.session.as_ref().map(SessionRef::as_str)
    }

    /// Number of model turns completed across activations on this session.
    pub fn turns_taken(&self) -> u32 {
        self.runtime.state.total_turns
    }

    /// Override `turns_taken` for integration-test setup.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn set_turns_taken_for_test(&mut self, turns: u32) {
        self.runtime.state.total_turns = turns;
    }

    /// Canonical provider-neutral transcript owned by the session state.
    pub fn transcript(&self) -> &[AgentMessage] {
        &self.runtime.state.transcript
    }

    /// Read-only projection of the current transcript in provider message shape.
    pub fn context(&self) -> Vec<Message> {
        self.runtime
            .state
            .transcript
            .iter()
            .map(agent_message_to_llm)
            .collect()
    }

    /// Decoded provider conversation cursor, when present.
    pub fn provider_state(&self) -> Option<ProviderConversationState> {
        self.runtime.state.cursor.as_ref().map(|cursor| {
            tact_llm::neutral::provider_state(cursor).unwrap_or_else(|error| {
                panic!("kernel holds a provider cursor Tact cannot decode: {error}")
            })
        })
    }

    /// Replace the provider conversation cursor for integration-test setup.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn set_provider_state_for_test(&mut self, state: Option<ProviderConversationState>) {
        self.runtime.state.cursor = state.as_ref().map(tact_llm::neutral::model_cursor);
    }

    /// Replace the transcript for integration-test setup.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn replace_context_for_test(&mut self, context: Vec<Message>) {
        self.runtime.state.transcript = context
            .iter()
            .map(tact_llm::neutral::agent_message)
            .collect();
    }

    /// Append one transcript message for integration-test setup.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn push_context_for_test(&mut self, message: Message) {
        self.runtime
            .state
            .transcript
            .push(tact_llm::neutral::agent_message(&message));
    }

    /// Shared session statistics for read-only frontends.
    pub fn stats(&self) -> Arc<RwLock<SessionStats>> {
        self.shared_services.stats.clone()
    }

    /// Read-only access to the session cancellation authority.
    pub fn cancel_controller(&self) -> &Arc<CancelController> {
        &self.runtime.cancel_flag
    }

    /// A cloneable cancellation handle for background tasks.
    pub fn cancel_handle(&self) -> Arc<CancelController> {
        self.runtime.cancel_flag.clone()
    }

    pub fn cancel(&self) {
        self.runtime.cancel_flag.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.runtime.cancel_flag.is_cancelled()
    }

    /// Change the live permission policy without exposing the manager itself.
    pub fn set_permission_mode(&mut self, mode: crate::permission::PermissionMode) {
        self.shared_services.permissions.set_mode(mode);
    }

    /// A cloneable handle to the live permission authority.
    ///
    /// The command loop cannot reach the `&mut Agent` while a turn owns it, but
    /// the mode must still change mid-turn: the gate reads it on every call, so
    /// a mode set here applies to the next tool the running turn dispatches.
    pub fn permission_handle(&self) -> PermissionAuthority {
        self.shared_services.permissions.clone()
    }

    /// Shared background-subagent result queue for detached child tasks.
    pub fn pending_subagent_results(&self) -> Arc<Mutex<VecDeque<SubagentResult>>> {
        self.shared_services.pending_subagent_results.clone()
    }

    /// Messages explicitly delivered as steers for the currently running turn.
    ///
    /// The host pushes into this queue; the context policy drains it before the
    /// next model request. A host that no longer has an active turn should turn
    /// leftovers into a normal follow-up turn instead of dropping them.
    pub fn pending_steer_inputs(&self) -> Arc<Mutex<VecDeque<AgentMessage>>> {
        self.shared_services.pending_steer_inputs.clone()
    }

    #[cfg(test)]
    pub(crate) fn pending_hook_context(&self) -> &Arc<Mutex<VecDeque<HookContextChunk>>> {
        &self.shared_services.pending_hook_context
    }

    /// Starts a fresh user-committed activation.
    ///
    /// Call this before [`Self::agent_loop`] or [`Self::agent_loop_detailed`]
    /// when the call represents a new user turn. It intentionally does nothing
    /// while another activation is running, so a late command cannot revive a
    /// cancelled activation. A cancelled idle session keeps its cancellation
    /// until this method is called; direct low-level callers therefore observe
    /// `Cancelled` rather than silently starting a new turn.
    pub fn begin_user_turn(&self) {
        self.runtime.cancel_flag.begin_turn();
    }

    /// Update this agent's session reasoning effort (per-agent; never the
    /// global provider). `None` clears the explicit effort (wire omits it).
    ///
    /// Effort semantics and budget semantics are mutually exclusive: setting an
    /// effort clears any stale thinking budget, so the status bar never shows a
    /// meaningless `(32K)` next to an explicit effort for effort-semantic models
    /// (openai / deepseek / kimi k3).
    ///
    /// Same queue semantics as [`set_thinking_budget`].
    pub fn set_reasoning_effort(&mut self, effort: Option<ReasoningEffort>) {
        self.agent_settings.reasoning_effort = effort.map(Into::into);
        self.agent_settings.thinking_budget = 0;
        self.emit_model_status();
    }

    /// Push current model / token / thinking settings to the TUI status bar.
    fn emit_model_status(&self) {
        let model_name = self.agent_settings.model.clone();
        let budget = self.thinking_budget();
        self.emit_update(AgentUpdate::ModelInfo(tact_protocol::ModelCallParams {
            model: model_name,
            max_tokens: self.max_tokens(),
            thinking_budget: (budget > 0).then_some(budget as u32),
            reasoning_effort: self.agent_settings.reasoning_effort.map(Into::into),
            extra_body: None,
        }));
    }

    fn thinking_budget(&self) -> usize {
        self.agent_settings.thinking_budget
    }

    /// Attaches a TUI update channel so the agent can stream events
    /// (token usage, thinking blocks, tool results) to the terminal.
    ///
    /// This is the *answering* channel: a frontend holding it is claiming it
    /// can answer permission prompts. A frontend that only watches must use
    /// [`Self::with_event_observer`] instead.
    pub fn with_ui_channel(mut self, tx: impl Into<UpdateSender>) -> Self {
        let tx = tx.into();
        let events = UpdateSink::for_ui(tx);
        self.shared_services.set_updates(events.clone());
        // Keep tool_context in sync so ToolProgress / tool helpers use the same
        // sink (critical for tagged subagent traffic).
        self.tool_context.events = events;
        self
    }

    /// Attach a read-only observer for every [`AgentUpdate`] this agent emits.
    ///
    /// Distinct from [`Self::with_ui_channel`], which also makes the frontend
    /// the answerer of permission prompts. A headless run has no one to ask, so
    /// it must not claim that channel; it only needs to *see* progress. The
    /// permission path is therefore untouched: the sink carries no `ui`
    /// channel, so every check takes the non-interactive branch.
    pub fn with_event_observer(mut self, tx: impl Into<UpdateSender>) -> Self {
        let events = UpdateSink::observing(tx.into());
        self.shared_services.set_updates(events.clone());
        self.tool_context.events = events;
        self
    }

    /// Attach the observers of `events`, dropping its answering channel.
    ///
    /// The subagent path uses this to give a child the parent's destinations
    /// without handing it the parent's permission-prompt claim.
    pub fn with_observed_events(mut self, events: UpdateSink) -> Self {
        let events = events.observers_only();
        self.shared_services.set_updates(events.clone());
        self.tool_context.events = events;
        self
    }

    /// Stop sending events to any observer, keeping the answering frontend.
    ///
    /// A headless run calls this once its turn is over so the log pump can
    /// drain and return: the pump waits on the channel closing, and the agent
    /// itself would otherwise keep the sender alive until it is dropped.
    pub fn detach_event_observers(&mut self) {
        let ui = self.shared_services.updates().ui().cloned();
        let events = match ui {
            Some(tx) => UpdateSink::for_ui(tx),
            None => UpdateSink::default(),
        };
        self.shared_services.set_updates(events.clone());
        self.tool_context.events = events;
    }

    /// Attach a session store with a fully initialized session id.
    ///
    /// Callers must create/resolve the id and persist the session row before
    /// this (startup path). Also wires DeepSeek `user_id` for KV cache isolation.
    pub fn with_session(mut self, session_id: String, store: DynSessionStore) -> Self {
        self.runtime.client.set_user_id(&session_id);
        self.tool_context.session_id = Some(session_id.clone());
        self.tool_context.session_store = Some(store.clone());
        self.runtime.session_store = Some(store);
        self.runtime.state.session = Some(SessionRef::new(session_id));
        self
    }

    /// Gracefully disconnect all MCP server child processes.
    pub async fn shutdown_mcp(&mut self) {
        self.mcp_router.disconnect_all().await;
    }

    pub fn emit_update(&self, update: AgentUpdate) {
        self.shared_services.emit_update(update);
    }

    pub(crate) fn activation_view(&self) -> TactActivationView<'_> {
        let session = SessionIdentity {
            id: self.session_id().map(str::to_string),
        };
        let model = ModelIdentity {
            name: self.agent_settings.model.clone(),
        };
        let turns_taken = self.turns_taken();
        let remaining_turns = self.max_turns.map(|max| max.saturating_sub(turns_taken));
        TactActivationView::new(
            &self.shared_services,
            Some(&self.runtime.state.transcript),
            session,
            model,
            turns_taken,
            remaining_turns,
            self.runtime.session_start_source,
        )
    }

    /// Load persisted history into an empty context.
    ///
    /// Session id and store must already be set via [`Self::with_session`];
    /// this does not allocate a new id.
    pub async fn ensure_session(&mut self) -> Result<String> {
        let Some(store) = self.runtime.session_store.as_ref() else {
            return Ok(self.session_id().unwrap_or_default().to_string());
        };

        let session_id = self
            .session_id()
            .map(str::to_string)
            .context("session_id must be set via with_session before ensure_session")?;

        // Idempotent: startup normally created the row already.
        let root_dir = self.tool_context.work_dir.display().to_string();
        store.ensure_session_row(&session_id, &root_dir, "").await?;

        if self.runtime.state.transcript.is_empty() {
            let history = store.load_agent_session(&session_id).await?;
            if !history.is_empty() {
                // Restoring history makes this a resume, not a fresh start —
                // the distinction a plugin's `startup|resume` matcher is for.
                self.runtime.session_start_source = SessionStartSource::Resume;
            }
            self.runtime.state.transcript = history;
        }

        if self.runtime.state.cursor.is_none() {
            let state = store.load_provider_state(&session_id).await?;
            if let Some(state) = state {
                // Reject a persisted state bound to another provider, base
                // URL, or model before any LLM call is allowed.
                self.validate_provider_state_binding(&state)?;
                self.runtime.state.cursor = Some(tact_llm::neutral::model_cursor(&state));
            }
        }

        Ok(session_id)
    }

    /// Validate a loaded Responses provider state against the active client.
    ///
    /// Provider and base URL must match. Model mismatches are intentionally
    /// allowed for experimentation; the provider may reject incompatible
    /// opaque state at request time.
    fn validate_provider_state_binding(&self, state: &ProviderConversationState) -> Result<()> {
        let ProviderConversationState::OpenAiResponses(inner) = state;
        if self.stable_provider_enabled {
            let snapshot = self
                .active_model_snapshot()
                .context("active provider snapshot is unavailable")?;
            if snapshot.metadata.protocol() != tact_llm::WireProtocol::OpenAiResponses {
                anyhow::bail!(
                    "provider state is stored for provider '{}', but the active provider is not Responses",
                    inner.provider
                );
            }
            if inner.provider != "openai_responses" {
                anyhow::bail!(
                    "provider state is bound to provider '{}', expected 'openai_responses'",
                    inner.provider
                );
            }
            if !snapshot.metadata.endpoint().matches(&inner.base_url) {
                anyhow::bail!("provider state is bound to a different canonical endpoint");
            }
            return Ok(());
        }
        let LlmProvider::OpenAiResponses(adapter) = &self.runtime.client else {
            anyhow::bail!(
                "provider state is stored for provider '{}', but the active client is not OpenAI Responses",
                inner.provider
            );
        };
        if inner.provider != "openai_responses" {
            anyhow::bail!(
                "provider state is bound to provider '{}', expected 'openai_responses'",
                inner.provider
            );
        }
        if inner.base_url != adapter.base_url() {
            anyhow::bail!(
                "provider state is bound to base URL '{}', expected '{}'",
                inner.base_url,
                adapter.base_url()
            );
        }
        Ok(())
    }

    fn is_openai_responses(&self) -> bool {
        if self.stable_provider_enabled
            && let Some(snapshot) = self.active_model_snapshot()
        {
            return snapshot.metadata.protocol() == tact_llm::WireProtocol::OpenAiResponses;
        }
        matches!(self.runtime.client, LlmProvider::OpenAiResponses(_))
    }

    fn kernel_model_options(&self) -> ModelCallOptions {
        ModelCallOptions {
            reasoning_effort: self.agent_settings.reasoning_effort.map(Into::into),
            thinking_budget: (self.thinking_budget() > 0).then_some(self.thinking_budget() as u32),
            ..ModelCallOptions::default()
        }
    }

    fn facade_receipts(&self) -> FacadeReceipts {
        FacadeReceipts {
            first_message_db_id: self.runtime.first_message_db_id,
            last_message_db_id: self.runtime.last_message_db_id,
            llm_call_last_message_id: self.runtime.llm_call_last_message_id,
        }
    }

    fn sync_activation_outputs(
        &mut self,
        composition: &TactKernelComposition,
        receipts: &FacadeReceiptTracker,
    ) {
        let receipts = receipts.snapshot();
        self.runtime.first_message_db_id = receipts.first_message_db_id;
        self.runtime.last_message_db_id = receipts.last_message_db_id;
        self.runtime.llm_call_last_message_id = receipts.llm_call_last_message_id;
        self.runtime.session_start_hooks_pending = composition.session_start_pending();
        self.runtime.session_start_source = composition.session_start_source();
        self.runtime.pending_session_context = composition.pending_session_context();
        self.runtime.compact_state = composition.compact_state();
        let caches = composition.prompt_caches();
        self.runtime.cached_dir_snapshot = caches.directory_snapshot;
        self.runtime.cached_agents_md = caches.agents_md;
    }

    fn kernel_prompt_assembler(&self) -> SystemPromptAssembler {
        let static_prompt = match &self.system_prompt {
            AgentSystemPrompt::Static(prompt) => Some(prompt.clone()),
            AgentSystemPrompt::Dynamic => None,
        };
        SystemPromptAssembler::new(
            static_prompt,
            self.is_openai_responses(),
            self.tool_context.work_dir.clone(),
            self.agent_settings.clone(),
            self.tool_context.skill_registry.clone(),
            self.tool_context.memory_manager.clone(),
            self.mcp_router.clone(),
            &self.cached_tool_specs,
            PromptCaches {
                directory_snapshot: self.runtime.cached_dir_snapshot.clone(),
                agents_md: self.runtime.cached_agents_md.clone(),
            },
        )
    }

    fn kernel_compactor(
        &self,
        services: Arc<TactSharedServices>,
        prompt: Arc<SystemPromptAssembler>,
        session_start: Arc<SessionStartState>,
    ) -> TactCompactor {
        let native_compaction =
            self.is_openai_responses() && self.provider_kind() != ProviderKind::DeepSeek;
        TactCompactor::new(
            services,
            prompt,
            self.session_id().unwrap_or_default(),
            ModelIdentity {
                name: self.agent_settings.model.clone(),
            },
            self.tool_context.work_dir.clone(),
            self.agent_settings.clone(),
            self.cached_tool_specs.clone(),
            self.provider_kind(),
            native_compaction,
            session_start,
            self.runtime.compact_state.clone(),
            &self.hooks,
        )
    }

    fn native_compaction_available(&self) -> bool {
        self.is_openai_responses() && self.provider_kind() != ProviderKind::DeepSeek
    }

    fn active_model_snapshot(&self) -> Option<ActiveModelSnapshot> {
        if !self.stable_provider_enabled || matches!(self.runtime.client, LlmProvider::Mock(_)) {
            return None;
        }
        let info = self
            .model_provider_info
            .clone()
            .or_else(tact_llm::try_get_provider)?;
        let limits = tact_llm::ModelLimits::new(
            (self.model_context_window() != 0).then_some(self.model_context_window()),
            self.max_tokens(),
        )
        .ok()?;
        let auth = if info.api_key.is_empty() {
            tact_llm::try_active_credential_provider()
                .map(tact_llm::legacy_credential_source)
                .map(tact_llm::Authentication::Refreshable)
                .unwrap_or(tact_llm::Authentication::None)
        } else {
            tact_llm::Authentication::Static(tact_llm::Credential::api_key(&info.api_key).ok()?)
        };
        let builder = match (info.provider.clone(), info.protocol) {
            (ProviderKind::Anthropic, _) => tact_llm::anthropic(self.agent_settings.model.clone()),
            (ProviderKind::DeepSeek, tact_llm::OpenAiProtocol::ChatCompletions) => {
                tact_llm::deepseek_chat(self.agent_settings.model.clone())
            }
            (ProviderKind::DeepSeek, tact_llm::OpenAiProtocol::Responses) => {
                tact_llm::deepseek_responses(self.agent_settings.model.clone())
            }
            (ProviderKind::Kimi, tact_llm::OpenAiProtocol::ChatCompletions) => {
                tact_llm::kimi_chat(self.agent_settings.model.clone())
            }
            (ProviderKind::Kimi, tact_llm::OpenAiProtocol::Responses) => {
                tact_llm::kimi_responses(self.agent_settings.model.clone())
            }
            (ProviderKind::OpenAi, tact_llm::OpenAiProtocol::ChatCompletions) => {
                tact_llm::openai_chat(self.agent_settings.model.clone())
            }
            (ProviderKind::OpenAi, tact_llm::OpenAiProtocol::Responses) => {
                tact_llm::openai_responses(self.agent_settings.model.clone())
            }
            (ProviderKind::Custom(name), tact_llm::OpenAiProtocol::ChatCompletions) => {
                tact_llm::custom_chat(
                    name,
                    self.agent_settings.model.clone(),
                    info.base_url.clone(),
                )
            }
            (ProviderKind::Custom(name), tact_llm::OpenAiProtocol::Responses) => {
                tact_llm::custom_responses(
                    name,
                    self.agent_settings.model.clone(),
                    info.base_url.clone(),
                )
            }
        };
        let mut builder = builder.authentication(auth).limits(limits);
        if !info.base_url.is_empty() {
            builder = builder.base_url(info.base_url.clone());
        }
        if let Some(threshold) = info.responses_compact_threshold {
            builder = builder.responses_compact_threshold(threshold);
        }
        if let Some(session_id) = self.session_id() {
            builder = builder.session_id(tact_llm::SessionId::new(session_id).ok()?);
        }
        let provider = builder.build_product().ok()?;
        let metadata = provider.metadata().clone();
        Some(ActiveModelSnapshot {
            model: Arc::new(provider),
            metadata,
        })
    }

    fn model_capabilities(
        &self,
        model_snapshot: Option<&ActiveModelSnapshot>,
    ) -> ModelCapabilities {
        model_snapshot
            .map(|snapshot| snapshot.metadata.capabilities().clone())
            .unwrap_or_else(|| ModelCapabilities {
                model: self.agent_settings.model.clone(),
                context_window: (self.model_context_window() != 0)
                    .then_some(self.model_context_window()),
                max_output_tokens: self.max_tokens(),
                supports_streaming: true,
                supports_native_compaction: self.native_compaction_available(),
            })
    }

    fn kernel_composition(&self) -> (TactKernelComposition, String, Arc<FacadeReceiptTracker>) {
        let model_name = self.agent_settings.model.clone();
        let session_id = self.session_id().unwrap_or_default().to_string();
        let updates = self.shared_services.updates().clone();
        let services = Arc::new(self.shared_services.clone());
        let prompt = Arc::new(self.kernel_prompt_assembler());
        let session_start = Arc::new(SessionStartState::new(
            self.runtime.session_start_hooks_pending,
            self.runtime.session_start_source,
        ));
        let compactor = Arc::new(self.kernel_compactor(
            services.clone(),
            prompt.clone(),
            session_start.clone(),
        ));
        let mut tool_context = self.tool_context.clone();
        tool_context.events = updates.clone();
        tool_context.cancel_flag = self.runtime.cancel_flag.clone();
        tool_context.session_id = self.session_id().map(str::to_string);
        tool_context.session_store = self.runtime.session_store.clone();
        tool_context.permission_snapshot = Some(self.shared_services.permissions.snapshot());
        let receipts = FacadeReceiptTracker::new(self.facade_receipts());
        let model_snapshot = self.active_model_snapshot();
        if let Some(snapshot) = &model_snapshot {
            tool_context.vision = snapshot.metadata.supports_vision();
        }
        let capabilities = self.model_capabilities(model_snapshot.as_ref());

        let composition = TactKernelComposition::new(TactKernelConfig {
            provider: self.runtime.client.clone(),
            capabilities,
            model_snapshot,
            prompt,
            compactor,
            session_start,
            model_options: self.kernel_model_options(),
            model: ModelIdentity { name: model_name },
            session_id: session_id.clone(),
            initial_session_context: self.runtime.pending_session_context.clone(),
            services,
            hooks: self.hooks.clone(),
            ui: tool_context.ui_responder.clone(),
            is_subagent: tool_context.is_subagent,
            tools: self.tools.clone(),
            mcp: self.mcp_router.clone(),
            tool_context,
            security: self.shared_services.permissions.security_config(),
            scanner: self.shared_services.permissions.scanner(),
            hide_compact: self.is_openai_responses(),
            store: self.runtime.session_store.clone(),
            receipts: receipts.clone(),
            updates,
        });
        (composition, session_id, receipts)
    }

    async fn compact_with_kernel(
        &mut self,
        request: tact_agent_api::CompactionRequest,
    ) -> Result<CompactionOutcome> {
        let native_compaction = self.native_compaction_available();
        self.ensure_session().await?;
        let (composition, session_id, receipts) = self.kernel_composition();
        let activation = self.runtime.cancel_flag.begin_activation();
        let cancel = activation.token();
        let run_id = new_run_id();
        let unwound = AssertUnwindSafe(composition.kernel().compact(
            &mut self.runtime.state,
            &SessionRef::new(session_id),
            run_id,
            request,
            cancel,
        ))
        .catch_unwind()
        .await;
        self.sync_activation_outputs(&composition, &receipts);

        match unwound {
            Ok(result) => result.map_err(|error| match error {
                KernelError::Usage(message) if native_compaction => {
                    anyhow::anyhow!("failed to persist Responses compact usage: {message}")
                }
                error => anyhow::anyhow!(error),
            }),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    async fn run_kernel_activation(
        &mut self,
        user_turn_message: Option<Message>,
    ) -> Result<AgentLoopOutcome> {
        let (composition, session_id, receipts) = self.kernel_composition();

        let inputs = user_turn_message
            .as_ref()
            .map(tact_llm::neutral::agent_message)
            .into_iter()
            .collect();
        let activation = self.runtime.cancel_flag.begin_activation();
        let cancel = activation.token();
        let input = RunInput {
            run_id: new_run_id(),
            session: SessionRef::new(session_id),
            inputs,
            max_total_turns: self.max_turns,
        };
        let unwound = AssertUnwindSafe(composition.kernel().run(
            &mut self.runtime.state,
            input,
            cancel,
        ))
        .catch_unwind()
        .await;
        self.sync_activation_outputs(&composition, &receipts);

        let kernel_result = match unwound {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        };
        let outcome = match kernel_result {
            Ok(outcome) => outcome,
            Err(error) => {
                let message = error.to_string();
                if message.contains("refused") {
                    self.emit_update(AgentUpdate::Info(
                        "Model refused this request (stop_reason=refusal). Try rephrasing, \
                         or switch to another model with different safety filters."
                            .to_string(),
                    ));
                }
                return Err(anyhow::anyhow!(error));
            }
        };
        self.runtime.recovery_state = RecoveryState {
            continuation_attempts: outcome.recovery.continuation_attempts,
            compact_attempts: outcome.recovery.compact_attempts,
            transport_attempts: outcome.recovery.transport_attempts,
        };

        let stop = match outcome.stop {
            RunStop::Completed => AgentLoopStop::Completed,
            // The model answered with nothing. `AgentLoopStop` is the UI-facing
            // vocabulary, which has no separate variant for it: the run did end
            // where `Completed` ends, and what the caller must not do is treat
            // it as success. That distinction lives on the subagent record,
            // which is the thing that reports "done" to the reader.
            RunStop::EmptyTurn => AgentLoopStop::EmptyTurn,
            RunStop::YieldToHost { .. } => {
                self.runtime.goal_yield_reason = Some(GoalYieldReason::NeedsUser);
                AgentLoopStop::GoalYield(GoalYieldReason::NeedsUser)
            }
            RunStop::MaxTurns => {
                self.max_turns_reached = true;
                AgentLoopStop::MaxTurns
            }
            RunStop::MaxTokens => AgentLoopStop::MaxTokens,
            RunStop::Cancelled => {
                self.dispatch_interrupt_hooks().await?;
                self.runtime.interrupt_hooks_fired = true;
                AgentLoopStop::Cancelled
            }
            RunStop::Blocked { reason, .. } => {
                self.emit_update(AgentUpdate::Info(format!(
                    "[hook stopped the turn] {reason}"
                )));
                AgentLoopStop::BlockedByHook
            }
        };
        self.tool_use_counter = self
            .tool_use_counter
            .saturating_add(usize::try_from(outcome.tool_calls).unwrap_or(usize::MAX));
        Ok(AgentLoopOutcome {
            stop,
            turns: outcome.turns,
            tool_calls: outcome.tool_calls,
        })
    }

    /// The main agent conversation loop.
    ///
    /// 1. Builds the system prompt and primes the context.
    /// 2. Loops: sends context to LLM → processes streaming response →
    ///    dispatches tool-use blocks (native or MCP) → applies permissions →
    ///    writes results back.  Continues until the LLM returns a stop reason
    ///    other than `ToolUse` or an unrecoverable error occurs.
    ///
    /// This is the plain entry point. It delegates to
    /// [`Agent::agent_loop_detailed`] and discards the typed outcome, keeping
    /// the historical `Result<()>` signature and its externally visible effects
    /// (same [`AgentUpdate`]s, same messages persisted, same `Ok(())`).
    ///
    /// For a new user turn, call [`Self::begin_user_turn`] first. Keeping that
    /// reset explicit preserves cancel-before-activation semantics for direct
    /// callers instead of silently clearing a pending cancellation.
    #[tracing::instrument(skip(self), name = "agent_loop")]
    pub async fn agent_loop(&mut self, user_turn_message: Option<Message>) -> Result<()> {
        self.agent_loop_detailed(user_turn_message)
            .await
            .map(|_| ())
    }

    /// One bounded activation of the agent conversation loop.
    ///
    /// Runs the same loop as [`Agent::agent_loop`], but returns an
    /// [`AgentLoopOutcome`] describing *why* the activation returned and how
    /// much budget it consumed — model calls (`turns`) and tool calls actually
    /// executed (`tool_calls`). The driver-owned Goal Runner uses this to decide
    /// whether to run another bounded activation.
    ///
    /// 1. Builds the system prompt and primes the context.
    /// 2. Loops: sends context to LLM → processes streaming response →
    ///    dispatches tool-use blocks (native or MCP) → applies permissions →
    ///    writes results back.  Continues until the LLM returns a stop reason
    ///    other than `ToolUse` or an unrecoverable error occurs.
    #[tracing::instrument(skip(self), name = "agent_loop_detailed")]
    pub async fn agent_loop_detailed(
        &mut self,
        user_turn_message: Option<Message>,
    ) -> Result<AgentLoopOutcome> {
        // `turns` is a delta over *this* activation, measured against the
        // process-lifetime counter carried on `Agent::turns_taken`.
        self.runtime.recovery_state = RecoveryState::default();
        self.runtime.interrupt_hooks_fired = false;
        self.runtime.goal_yield_reason = None;

        self.ensure_session().await?;
        #[cfg(any(test, feature = "test-support"))]
        {
            self.kernel_activations = self.kernel_activations.saturating_add(1);
        }
        self.run_kernel_activation(user_turn_message).await
    }

    pub fn with_session_start(mut self, hook: impl SessionStartFn + 'static) -> Self {
        self.hooks.push(Hook::SessionStart(Arc::new(hook)));
        self
    }

    pub fn with_user_prompt_submit(mut self, hook: impl UserPromptSubmitFn + 'static) -> Self {
        self.hooks.push(Hook::UserPromptSubmit(Arc::new(hook)));
        self
    }

    pub fn with_post_tool(mut self, hook: impl PostToolUseFn + 'static) -> Self {
        // RTK filter is opt-in — defaults to off for privacy.
        if !config::settings().tools.rtk_filter {
            return self;
        }
        self.hooks.push(Hook::PostToolUse(Arc::new(hook)));
        self
    }

    /// Registers a `PostToolUse` hook unconditionally (used for plugin
    /// command hooks; [`Self::with_post_tool`] is gated by `rtk_filter`).
    pub fn with_post_tool_hook(mut self, hook: impl PostToolUseFn + 'static) -> Self {
        self.hooks.push(Hook::PostToolUse(Arc::new(hook)));
        self
    }

    pub fn with_pre_tool(mut self, hook: impl PreToolUseFn + 'static) -> Self {
        self.hooks.push(Hook::PreToolUse(Arc::new(hook)));
        self
    }

    /// Registers a hook that answers the approval prompt.
    pub fn with_permission_request(mut self, hook: impl PermissionRequestFn + 'static) -> Self {
        self.hooks.push(Hook::PermissionRequest(Arc::new(hook)));
        self
    }

    /// Registers a hook that observes a user interrupt.
    pub fn with_interrupt(mut self, hook: impl InterruptFn + 'static) -> Self {
        self.hooks.push(Hook::Interrupt(Arc::new(hook)));
        self
    }

    pub fn with_stop(mut self, hook: impl StopFn + 'static) -> Self {
        self.hooks.push(Hook::Stop(Arc::new(hook)));
        self
    }

    pub fn with_session_end(mut self, hook: impl SessionEndFn + 'static) -> Self {
        self.hooks.push(Hook::SessionEnd(Arc::new(hook)));
        self
    }

    pub fn with_pre_compact(mut self, hook: impl PreCompactFn + 'static) -> Self {
        self.hooks.push(Hook::PreCompact(Arc::new(hook)));
        self
    }

    pub fn with_post_compact(mut self, hook: impl PostCompactFn + 'static) -> Self {
        self.hooks.push(Hook::PostCompact(Arc::new(hook)));
        self
    }

    pub fn with_post_tool_failure(mut self, hook: impl PostToolUseFailureFn + 'static) -> Self {
        self.hooks.push(Hook::PostToolUseFailure(Arc::new(hook)));
        self
    }

    pub fn with_notification(mut self, hook: impl NotificationFn + 'static) -> Self {
        self.hooks.push(Hook::Notification(Arc::new(hook)));
        self
    }

    pub fn with_task_completed(mut self, hook: impl TaskCompletedFn + 'static) -> Self {
        self.hooks.push(Hook::TaskCompleted(Arc::new(hook)));
        self
    }

    /// Runs `SessionStart` hooks once per session.
    ///
    /// Context they collect is stashed on
    /// [`AgentRuntime::pending_session_context`] rather than recorded here: this
    /// runs before [`Self::ensure_session`] has loaded persisted history, and
    /// [`Self::push_message`] would leave the context non-empty and suppress
    /// that restore.
    ///
    /// The hooks run **concurrently** — a plugin hook is a subprocess that can
    /// take seconds (the reference `basic-memory` plugin needs ~8s warm), and
    /// the hooks are independent. Results keep registration order, so the
    /// concatenated context is deterministic.
    pub async fn dispatch_session_start_hooks(&mut self) -> Result<HookControl> {
        if !self.runtime.session_start_hooks_pending {
            return Ok(HookControl::Continue);
        }
        self.runtime.session_start_hooks_pending = false;

        let collected = {
            let view = self.activation_view();
            let runs = self
                .hooks_by_type(HookTypes::SessionStart)
                .into_iter()
                .filter_map(|hook| match hook {
                    Hook::SessionStart(run) => Some(run),
                    _ => None,
                })
                .map(|run| {
                    let view = &view;
                    async move {
                        let mut context = SessionStartContext::default();
                        let control = run(view, &mut context).await?;
                        Ok::<_, anyhow::Error>((control, context.additional_contexts))
                    }
                });
            futures_util::future::join_all(runs).await
        };

        let mut stopped = None;
        for result in collected {
            let (control, contexts) = result?;
            self.runtime.pending_session_context.extend(contexts);
            // First stop in registration order wins, like the sequential run
            // this replaced; the caller decides what a stop means.
            if let HookControl::Block(reason) = control
                && stopped.is_none()
            {
                stopped = Some(reason);
            }
        }
        Ok(match stopped {
            Some(reason) => HookControl::Block(reason),
            None => HookControl::Continue,
        })
    }

    /// Reserves the id for one hook's progress line.
    ///
    /// The caller emits [`AgentUpdate::HookStatus`] twice with the same id —
    /// once when the hook starts, once when it returns — and the TUI rewrites
    /// that one row instead of leaving a stale "Loading…" behind.
    pub fn next_hook_status_id(&self) -> u64 {
        self.shared_services.next_hook_status_id()
    }

    /// Runs [`Hook::Stop`] hooks once at the outer turn boundary and returns
    /// the aggregated control. `Continue` means "stop normally"; `Block(reason)`
    /// means "continue the turn with `reason` as the next prompt" (Codex
    /// continuation-fragment semantics).
    pub async fn dispatch_stop_hooks(&mut self) -> Result<HookControl> {
        invoke_hooks!(Stop, self)
    }

    /// Runs [`Hook::TaskCompleted`] hooks once per completed user task.
    /// Observational only: a `Block` is surfaced as info and ignored.
    pub async fn dispatch_task_completed_hooks(&mut self) -> Result<()> {
        match invoke_hooks!(TaskCompleted, self)? {
            HookControl::Continue | HookControl::Allow => Ok(()),
            HookControl::Block(reason) => {
                self.emit_update(AgentUpdate::Info(format!(
                    "[TaskCompleted hook blocked] {reason}"
                )));
                Ok(())
            }
        }
    }

    /// Runs [`Hook::Interrupt`] hooks once per turn, when the user cancels.
    ///
    /// Observational: a `Block` is surfaced as info, because the turn is being
    /// abandoned anyway.
    pub async fn dispatch_interrupt_hooks(&mut self) -> Result<()> {
        if self.runtime.interrupt_hooks_fired {
            return Ok(());
        }
        self.runtime.interrupt_hooks_fired = true;
        match invoke_hooks!(Interrupt, self)? {
            HookControl::Continue | HookControl::Allow => Ok(()),
            HookControl::Block(reason) => {
                self.emit_update(AgentUpdate::Info(format!("[Interrupt hook] {reason}")));
                Ok(())
            }
        }
    }

    /// Runs [`Hook::SessionEnd`] hooks at real teardown. Observational only:
    /// a `Block` is surfaced as info and ignored because the session is ending.
    pub async fn dispatch_session_end_hooks(&mut self) -> Result<()> {
        match invoke_hooks!(SessionEnd, self)? {
            HookControl::Continue | HookControl::Allow => Ok(()),
            HookControl::Block(reason) => {
                self.emit_update(AgentUpdate::Info(format!(
                    "[SessionEnd hook blocked] {reason}"
                )));
                Ok(())
            }
        }
    }

    /// The last assistant message text, if any — exposed so Stop/SubagentStop
    /// hooks (and the plugin payload) can report what the model just produced.
    #[must_use]
    pub fn last_assistant_message(&self) -> Option<String> {
        self.runtime
            .state
            .transcript
            .iter()
            .rev()
            .find(|message| message.role == AgentRole::Assistant)
            .map(AgentMessage::text_content)
            .filter(|text| !text.is_empty())
    }
    /// Returns hooks registered for the given [`HookTypes`] variant.
    pub fn hooks_by_type(&self, hook_type: HookTypes) -> Vec<&Hook> {
        self.hooks
            .iter()
            .filter(|hook| hook_type == (*hook).into())
            .collect()
    }

    /// Returns all tool specs for the agent.
    pub fn all_tool_specs(&self) -> Vec<ToolSpec> {
        self.cached_tool_specs
            .iter()
            .map(crate::tool::copy_tool_spec)
            .collect()
    }

    // TODO(compact): summarization input is a crude tail-truncation to 80k
    // chars of raw JSON; consider a smarter selection (e.g. drop tool-result
    // bodies first, keep user/assistant text).
    pub async fn compact_history(&mut self, focus: Option<&str>) -> Result<CompactionOutcome> {
        self.compact_history_with_trigger(CompactTrigger::Auto, focus)
            .await
    }

    /// Compacts with an explicit [`CompactTrigger`] (used by the recovery /
    /// manual-compact / slash-command paths so plugin `PreCompact` /
    /// `PostCompact` matchers can distinguish them).
    ///
    /// Returns what actually happened rather than `()`: a `PreCompact` veto or
    /// a context with nothing to compact yields `Skipped`, and a caller that
    /// prints "compacted" for it would be lying to the user.
    pub async fn compact_history_with_trigger(
        &mut self,
        trigger: CompactTrigger,
        focus: Option<&str>,
    ) -> Result<CompactionOutcome> {
        let focus = focus.map(str::to_string);
        let request = match trigger {
            CompactTrigger::Auto => tact_agent_api::CompactionRequest::Auto { focus },
            CompactTrigger::Manual => tact_agent_api::CompactionRequest::Manual { focus },
            CompactTrigger::Recovery => tact_agent_api::CompactionRequest::Recovery { focus },
            CompactTrigger::Command => tact_agent_api::CompactionRequest::Command { focus },
        };
        self.compact_with_kernel(request).await
    }

    #[cfg(test)]
    fn build_system_prompt(&mut self) -> Result<String> {
        self.preview_system_prompt(true)
    }

    /// Typed read-only preview for desktop readers and `/view-system-prompt`.
    /// `assembled = false` shows the base template before project context is injected.
    pub fn preview_system_prompt(&mut self, assembled: bool) -> Result<String> {
        let assembler = self.kernel_prompt_assembler();
        let session = SessionRef::new(self.session_id().unwrap_or_default());
        let model_snapshot = self.active_model_snapshot();
        let capabilities = self.model_capabilities(model_snapshot.as_ref());
        let turns_taken = self.turns_taken();
        let view = ContextView {
            session: &session,
            transcript: &self.runtime.state.transcript,
            cursor: self.runtime.state.cursor.as_ref(),
            total_turns: turns_taken,
            max_total_turns: self.max_turns,
            last_token_total: self.runtime.state.last_token_total,
            pending_inputs: &[],
            capabilities: &capabilities,
            remaining_turns: self.max_turns.map(|max| max.saturating_sub(turns_taken)),
        };
        let rendered = assembler.build_with_mode(&view, assembled)?;
        let caches = assembler.caches();
        self.runtime.cached_dir_snapshot = caches.directory_snapshot;
        self.runtime.cached_agents_md = caches.agents_md;
        Ok(rendered)
    }
}

/// Build the dynamic-context block that appears after `=== DYNAMIC_BOUNDARY ===`.
///
/// The directory snapshot is expensive to compute and its output must be
/// byte-for-byte identical across requests so that DeepSeek's prefix KV-cache
/// can hit.  We compute it once per session and reuse the cached string.
pub(crate) fn load_dynamic_context(
    workdir: &Path,
    cached_snapshot: &mut Option<String>,
    snapshot_limit: usize,
    model: &str,
    advisory: Option<String>,
) -> String {
    let tree = match cached_snapshot {
        Some(cached) => cached.clone(),
        None => {
            let snap = snapshot_dir(workdir, snapshot_limit);
            *cached_snapshot = snap.clone();
            snap.unwrap_or_default()
        }
    };

    let mut lines = vec![
        format!("Current date: {}", Utc::now().date_naive()),
        format!("Working directory: {}", workdir.display()),
        format!("Model: {model}"),
        format!("Platform: {}", std::env::consts::OS),
    ];

    // Kept last: it is the one line here that can change between tasks, and the
    // section is already below `=== DYNAMIC_BOUNDARY ===` for exactly that
    // reason.
    if let Some(advisory) = advisory {
        lines.push(String::new());
        lines.push(advisory);
    }

    if !tree.is_empty() {
        lines.push(String::new());
        lines.push(tree);
    }

    lines.join("\n")
}

/// Directory-only workspace snapshot for the system prompt.
fn snapshot_dir(root: &Path, max_items: usize) -> Option<String> {
    const IGNORE_DIRS: &[&str] = &[
        ".git",
        ".hg",
        ".svn",
        "target",
        "build",
        "node_modules",
        "vendor",
        "dist",
        ".next",
        ".nuxt",
        ".turbo",
        ".cache",
        "coverage",
        ".venv",
        "venv",
        "__pycache__",
        ".gradle",
        "bin",
        "obj",
        "_build",
        "deps",
        ".idea",
        ".DS_Store",
    ];

    use std::collections::BTreeSet;
    use std::{cmp::Ordering, collections::BTreeMap};

    // Directories that never hold code the model would want to open. They are
    // still worth knowing about (a `src/` line, an `examples/` line), but a
    // budget of `max_items` lines spent on `assets/fonts`, `assets/icons`,
    // `assets/linux` and `previews` pushes the real modules off the end: in
    // this repository the tail that got cut was `crates/tact/src/{tool,store,
    // mcp,permission,...}` and `crates/tui/src/render`.
    const PAYLOAD_DIRS: &[&str] = &[
        "assets",
        "fonts",
        "icons",
        "images",
        "img",
        "media",
        "previews",
        "goldens",
        "snapshots",
        "screenshots",
    ];

    // A `src/` whose own children are listed adds a line without adding
    // information: `crates/tact/src` + `tool/` + `store/` says what
    // `crates/tact/src/tool` and `crates/tact/src/store` already say, with one
    // more line. Collapsed below, and kept when nothing beneath it is listed so
    // a crate whose modules are all flat files still shows its `src/`.
    const SCAFFOLD_DIRS: &[&str] = &["src", "tests", "examples", "benches"];

    // filter_entry prunes ignored dirs during the walk, not after.
    let mut items: Vec<std::path::PathBuf> = Vec::new();

    let should_keep = |entry: &walkdir::DirEntry| {
        // `filter_entry` also visits the root, so applying the name rules to it
        // would empty the snapshot for any workdir whose own name starts with a
        // dot (`~/.config/proj`, a `tempfile` `.tmpXXXX`). The root is the one
        // directory the caller asked for: always descend.
        if entry.depth() == 0 {
            return true;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return true;
        };
        (name.eq_ignore_ascii_case(".env.example")
            || name.eq_ignore_ascii_case(".gitignore")
            || !name.starts_with('.'))
            && !IGNORE_DIRS.contains(&name)
            && !PAYLOAD_DIRS.contains(&name)
    };

    for entry in walkdir::WalkDir::new(root)
        .max_depth(4)
        .follow_links(false)
        .into_iter()
        .filter_entry(should_keep)
        .filter_map(|e| e.ok())
    {
        let rel = entry.path().strip_prefix(root).ok()?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        if !entry.file_type().is_dir() {
            continue;
        }
        items.push(rel.to_path_buf());
    }

    if items.is_empty() {
        return None;
    }

    let listed_parents: BTreeSet<std::path::PathBuf> = items
        .iter()
        .filter_map(|p| p.parent().map(Path::to_path_buf))
        .collect();
    items.retain(|p| {
        let is_scaffold = p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| SCAFFOLD_DIRS.contains(&n));
        !(is_scaffold && listed_parents.contains(p))
    });

    items.sort_by(|a, b| {
        let depth = |path: &Path| path.components().count();
        match depth(a).cmp(&depth(b)) {
            Ordering::Equal => a.cmp(b),
            other => other,
        }
    });
    let truncated = if items.len() > max_items {
        items.truncate(max_items);
        true
    } else {
        false
    };

    let mut dirs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for rel in &items {
        let parent = rel
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| ".".to_string());
        let name = rel.file_name().and_then(|n| n.to_str()).unwrap_or("?");
        dirs.entry(parent).or_default().push(format!("{name}/"));
    }

    let mut out = vec!["## Project structure".to_string(), String::new()];
    for (dir, mut children) in dirs {
        out.push(dir);
        children.sort();
        for child in children {
            out.push(format!("  {child}"));
        }
    }

    if truncated {
        out.push(format!("(truncated at {} items)", max_items));
    }

    Some(out.join("\n"))
}

/// Return a session-cached markdown section, computing it once on first use.
///
/// Empty string is still cached so missing files do not re-stat every turn.
pub(crate) fn cached_md_section(
    cached: &mut Option<String>,
    compute: impl FnOnce() -> String,
) -> String {
    if let Some(hit) = cached.as_ref() {
        return hit.clone();
    }
    let value = compute();
    *cached = Some(value.clone());
    value
}

pub(crate) fn assemble_agents_md_prompt(
    workdir: &Path,
    sources: &crate::config::InstructionSources,
) -> String {
    if !sources.agents_md {
        return String::new();
    }

    let mut file_sources = Vec::new();

    let project_agents = workdir.join("AGENTS.md");
    if let Ok(content) = std::fs::read_to_string(&project_agents) {
        file_sources.push((
            "project root (AGENTS.md)".to_string(),
            content.trim().to_string(),
        ));
    }

    if let Ok(cwd) = std::env::current_dir()
        && cwd != workdir
    {
        let subdir_agents = cwd.join("AGENTS.md");
        if let Ok(content) = std::fs::read_to_string(&subdir_agents) {
            file_sources.push((
                format!("subdir ({}/AGENTS.md)", cwd.display()),
                content.trim().to_string(),
            ));
        }
    }

    if file_sources.is_empty() {
        return String::new();
    }

    let mut lines = vec!["## AGENTS.md instructions".to_string(), String::new()];
    for (label, content) in file_sources {
        lines.push(format!("### From {}", label));
        lines.push(String::new());
        lines.push(content);
        lines.push(String::new());
    }
    lines.join("\n").trim().to_string()
}

#[cfg(test)]
mod tests;
