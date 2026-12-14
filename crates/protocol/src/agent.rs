//! Agent–TUI protocol types.
//!
//! These messages flow between the agent runtime and the terminal UI:
//! execution status updates, user commands, step results, token usage, errors,
//! and streaming output.
//!
//! State machine transitions: see [book/25_chapter_protocol_zh.html](../../book/25_chapter_protocol_zh.html).

use std::fmt;

use serde::{Deserialize, Serialize};
use tact_agent_api::ReasoningEffort;

use crate::tool_output::ToolOutputChunk;

/// The active permission policy for one agent session.
///
/// This is a closed wire and configuration set. Unknown values are rejected at
/// the boundary rather than being interpreted as the permissive `Auto` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Default,
    Plan,
    Auto,
}

impl PermissionMode {
    /// Every mode, in the order a picker should offer them.
    pub const ALL: [Self; 3] = [Self::Default, Self::Plan, Self::Auto];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Plan => "plan",
            Self::Auto => "auto",
        }
    }

    /// The mode's name in the Claude Code / plugin-hook vocabulary.
    pub const fn hook_name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Plan => "plan",
            Self::Auto => "acceptEdits",
        }
    }
}

impl std::fmt::Display for PermissionMode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::Default => "default - ask for writes",
            Self::Plan => "plan - read only",
            Self::Auto => "auto - allow all operations (including high risk)",
        };
        formatter.write_str(label)
    }
}

impl std::str::FromStr for PermissionMode {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "default" => Ok(Self::Default),
            "plan" => Ok(Self::Plan),
            "auto" => Ok(Self::Auto),
            other => Err(format!(
                "invalid permission mode {other:?}; expected default, plan, or auto"
            )),
        }
    }
}

/// Execution status of a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepStatus {
    Success,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolVisualKind {
    #[default]
    Generic,
    FileWrite,
    FileRead,
    FileEdit,
    Command,
    Task,
    Subagent,
    Sleep,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ToolDetailKind {
    #[default]
    None,
    Result,
    InputField(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolPopupKind {
    #[default]
    None,
    SubagentTranscript,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPresentationInfo {
    pub visual_kind: ToolVisualKind,
    pub display_name: String,
    pub keep_full_live_output: bool,
    pub detail: ToolDetailKind,
    pub popup: ToolPopupKind,
    pub compact_result_to_meta: bool,
    /// Keep the tool card live after `StepFinished` so later `ToolProgress`
    /// updates keep streaming and a follow-up event finalizes it. Used by
    /// fire-and-forget tools such as `background_run`, whose invocation
    /// returns immediately but whose underlying work continues.
    pub keep_live: bool,
}

impl ToolPresentationInfo {
    pub fn generic(name: impl Into<String>) -> Self {
        Self {
            visual_kind: ToolVisualKind::Generic,
            display_name: name.into(),
            keep_full_live_output: false,
            detail: ToolDetailKind::Result,
            popup: ToolPopupKind::None,
            compact_result_to_meta: false,
            keep_live: false,
        }
    }
}

/// The MCP server an `mcp__<server>__<tool>` name belongs to.
///
/// Splits on the **last** `__` because a server key may itself contain them
/// (plugin-scoped servers arrive as `mcp__plugin__canva__canva__list_designs`
/// with server `plugin__canva__canva`). The prefix check is case-insensitive:
/// TUI display names capitalize an unknown tool's first letter, so the label
/// reaches folded summaries as `Mcp__server__tool`.
pub fn mcp_server_name(tool_name: &str) -> Option<&str> {
    let prefix = tool_name.get(..5)?;
    if !prefix.eq_ignore_ascii_case("mcp__") {
        return None;
    }
    let (server, tool) = tool_name[5..].rsplit_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then_some(server)
}

/// The shared label for tool families that fold into one counted entry.
///
/// Task calls are all one family regardless of operation or task id, and the
/// three background tools (`background_run`, `check_background`,
/// `wait_background`) are one family too. A folded row counts the family once
/// (`# Task ×3`, `⚙️ Background ×2`) instead of listing each `# Task.<id>` or
/// each background verb.
///
/// Accepts either a raw tool name (`task_create`, what desktop rows carry) or
/// the display label a TUI title carries (`# Task.2`, `⏳ Wait Background`).
pub fn folded_tool_family_label(name_or_label: &str) -> Option<&'static str> {
    let family = match name_or_label {
        "task_create" | "task_update" | "task_get" | "task_list" => Some("# Task"),
        "background_run" | "check_background" | "wait_background" => Some("⚙️ Background"),
        _ => None,
    };
    if family.is_some() {
        return family;
    }
    if name_or_label == "# Task"
        || name_or_label == "📋 Task"
        || name_or_label
            .strip_prefix("# Task.")
            .is_some_and(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
    {
        return Some("# Task");
    }
    let bare = name_or_label
        .strip_prefix("⚙️ ")
        .or_else(|| name_or_label.strip_prefix("⏳ "))
        .unwrap_or(name_or_label);
    match bare {
        "Background Run" | "Background Check" | "Wait Background" => Some("⚙️ Background"),
        _ => None,
    }
}

/// Structured result of a step execution.
#[derive(Debug, Clone)]
pub struct StepResult {
    pub tool: String,
    pub arg_summary: String,
    /// Full tool argument summary (untruncated), used by detailed UI views.
    pub arg_full: Option<String>,
    pub status: StepStatus,
    pub message: String,
    /// Additional details, e.g. full content of a written file or raw command output.
    pub detail: Option<String>,
    /// Tool execution duration in microseconds. None for non-tool steps.
    pub duration_us: Option<u64>,
    /// Permission choice label when the user was prompted (e.g. "Allow once").
    pub permission_label: Option<String>,
    /// Presentation metadata for the TUI rendering layer.
    pub presentation: ToolPresentationInfo,
}

/// Parameters for a model API call.
#[derive(Debug, Clone)]
pub struct ModelCallParams {
    pub model: String,
    pub max_tokens: u32,
    pub thinking_budget: Option<u32>,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub extra_body: Option<String>,
}

/// Error classification — lets the frontend decide how to render a failed
/// turn, and lets an ACP client report the protocol's own stop reason.
///
/// The typed variants exist because a generic `Other` loses the one fact a
/// client needs: whether the provider stopped for a reason of its own, and
/// which. ACP names `max_tokens` and `refusal` separately, and without these a
/// truncated or refused turn reached the client as a plain failure — with no
/// sentence explaining it, and no way to offer the right next step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentErrorKind {
    /// Generic error (catch-all).
    Other(String),
    /// The reply was cut off by the output token limit.
    ///
    /// Carries the reader-facing sentence, which names the turn count and the
    /// limit that was hit.
    Truncated(String),
    /// The provider's safety classifier declined to answer.
    Refused(String),
}

impl AgentErrorKind {
    /// The reader-facing sentence, whatever the class.
    pub fn message(&self) -> &str {
        match self {
            Self::Other(message) | Self::Truncated(message) | Self::Refused(message) => message,
        }
    }
}

impl fmt::Display for AgentErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for AgentErrorKind {}

/// Token usage info returned from an LLM API call.
#[derive(Debug, Clone, Default)]
pub struct TokenUsageInfo {
    pub prompt: u32,
    pub completion: u32,
    pub total: u32,
    /// DeepSeek KV cache hit prompt tokens (0 for non-DeepSeek providers)
    pub prompt_cache_hit_tokens: u32,
    /// DeepSeek KV cache miss prompt tokens
    pub prompt_cache_miss_tokens: u32,
    /// Reasoning tokens consumed by the model (R1 / V3 thinking).
    /// This is a subset of `completion` exposed by the usage object's
    /// `completion_tokens_details.reasoning_tokens` field.
    pub reasoning_tokens: u32,
}

/// UI-facing task status (excludes soft-deleted records).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskStatusSnapshot {
    #[default]
    Pending,
    InProgress,
    Completed,
}

impl TaskStatusSnapshot {
    pub fn marker(self) -> &'static str {
        match self {
            Self::Pending => "[ ]",
            Self::InProgress => "[>]",
            Self::Completed => "[x]",
        }
    }
}

/// Why a [`AgentUpdate::TasksChanged`] was emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TasksChangeReason {
    Created,
    Updated,
}

/// One non-deleted persistent task for TUI progress surfaces.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskSnapshot {
    pub id: u64,
    pub subject: String,
    pub status: TaskStatusSnapshot,
    pub session_id: String,
    pub owner: String,
    /// Task ids that this task blocks (outgoing edges for DAG).
    pub blocks: Vec<u64>,
    /// Task ids that block this task (incoming edges).
    pub blocked_by: Vec<u64>,
    pub created_at: Option<i64>,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
}

/// UI-facing Goal lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatusSnapshot {
    #[default]
    Draft,
    Queued,
    Running,
    WaitingUser,
    WaitingPermission,
    Paused,
    Verifying,
    Succeeded,
    Failed,
    Cancelled,
}

impl GoalStatusSnapshot {
    pub fn marker(self) -> &'static str {
        match self {
            Self::Draft => "◇",
            Self::Queued => "◷",
            Self::Running => "▶",
            Self::WaitingUser | Self::WaitingPermission => "?",
            Self::Paused => "Ⅱ",
            Self::Verifying => "◎",
            Self::Succeeded => "✓",
            Self::Failed => "✗",
            Self::Cancelled => "⏹",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

/// UI-facing Goal execution phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GoalPhaseSnapshot {
    #[default]
    Planning,
    Execution,
    Verification,
}

/// UI-facing acceptance-criterion status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GoalCriterionStatusSnapshot {
    #[default]
    Pending,
    Passed,
    Rejected,
}

/// One acceptance criterion projected for protocol consumers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GoalCriterionSnapshot {
    pub id: String,
    pub description: String,
    pub required: bool,
    pub human: bool,
    pub status: GoalCriterionStatusSnapshot,
    pub evidence_count: usize,
}

/// Aggregate acceptance counts shown in compact Goal surfaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GoalAcceptanceSnapshot {
    pub required: usize,
    pub passed: usize,
    pub pending: usize,
    pub rejected: usize,
}

/// Budget usage for the Goal's current activation.
///
/// `GoalSnapshot::run_budget` is `Some` exactly while an activation is in
/// flight (the store's active-run rows are the source), and `None` when the
/// Goal has no run: a `running` Goal without a budget is idle, waiting for the
/// next explicit resume, and surfaces draw it as such.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GoalRunBudgetSnapshot {
    pub turns_used: u32,
    pub turn_limit: u32,
    pub tool_calls_used: u32,
    pub elapsed_ms: u64,
    pub wall_clock_limit_ms: u64,
}

/// Full durable Goal projection. `GoalsChanged` always replaces the previous
/// collection so reconnect/recovery never depends on missed deltas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GoalSnapshot {
    pub id: String,
    pub title: String,
    pub objective: String,
    pub status: GoalStatusSnapshot,
    pub phase: GoalPhaseSnapshot,
    pub criteria: Vec<GoalCriterionSnapshot>,
    pub task_total: usize,
    pub task_completed: usize,
    pub wait_reason: Option<String>,
    pub acceptance: GoalAcceptanceSnapshot,
    pub run_budget: Option<GoalRunBudgetSnapshot>,
    /// Filed out of the default list / sticky panel (see
    /// [`UserCommand::SetGoalArchived`]). The status is unchanged, so a surface
    /// that does show an archived Goal still reports how it finished.
    #[serde(default)]
    pub archived: bool,
}

/// UI-facing subagent run status for the sticky 总览 (mirrors
/// [`TaskStatusSnapshot`] but keeps terminal states visible: a finished child
/// still has a summary worth showing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SubagentStatusSnapshot {
    #[default]
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl SubagentStatusSnapshot {
    pub fn marker(self) -> &'static str {
        match self {
            Self::Running => "▶",
            Self::Completed => "✓",
            Self::Failed => "✗",
            Self::Cancelled => "⏹",
        }
    }
}

/// One subagent run for the sticky total-overview strip. The snapshot is
/// scoped to runs started by the **current process** (a `SubagentManager`
/// in-memory known set) — unlike `subagent_runs` rows, which accumulate across
/// sessions and orphan-repair noise. Live detail still lives on the parent
/// `spawn_subagent` tool card / popup; this is status-level only.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubagentRunSnapshot {
    /// Child session id (the `async_launched { id }` handle).
    pub child_id: String,
    pub status: SubagentStatusSnapshot,
    /// First line of the run summary (single-line safe for the sticky body).
    pub summary_first: String,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

/// Semantic reason a frontend is being asked for a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiRequestPurpose {
    Permission,
    Question,
    PlanApproval,
    #[default]
    Other,
}

/// Agent that raised a UI request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UiAgentRef {
    #[default]
    Main,
    Subagent {
        child_id: String,
    },
}

/// Typed attribution for a gate, independent of prompt text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UiRequestOrigin {
    pub agent: UiAgentRef,
    pub tool_id: Option<String>,
}

impl UiRequestOrigin {
    pub fn main() -> Self {
        Self::default()
    }

    pub fn subagent(child_id: impl Into<String>, tool_id: Option<String>) -> Self {
        Self {
            agent: UiAgentRef::Subagent {
                child_id: child_id.into(),
            },
            tool_id,
        }
    }
}

/// Typed read-only surface requested by desktop readers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurfaceQuery {
    McpServers,
    McpPrompts { server: Option<String> },
    Hooks,
    Stats,
    SystemPrompt { assembled: bool },
    History,
}

/// Typed response for one [`SurfaceQuery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurfaceSnapshot {
    McpServers(Vec<McpServerSnapshot>),
    McpPrompts(Vec<McpPromptSnapshot>),
    Hooks(HookSnapshot),
    Stats(StatsSnapshot),
    SystemPrompt(String),
    History(Vec<HistoryEntrySnapshot>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerSnapshot {
    pub name: String,
    pub transport: String,
    pub source: String,
    pub status: McpServerStatusSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpServerStatusSnapshot {
    Connected { tools: usize },
    NeedsAuthorization,
    NotConnected,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPromptSnapshot {
    pub server: String,
    pub name: String,
    pub description: Option<String>,
    pub arguments: Vec<McpPromptArgumentSnapshot>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPromptArgumentSnapshot {
    pub name: String,
    pub description: Option<String>,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HookSnapshot {
    pub trusted: Vec<HookItemSnapshot>,
    pub pending: Vec<HookItemSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookItemSnapshot {
    pub source: String,
    pub event: String,
    pub matcher: Option<String>,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatsSnapshot {
    pub turns_taken: u32,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    pub cache_hit_tokens: u32,
    pub reasoning_tokens: u32,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntrySnapshot {
    pub task: String,
    pub timestamp: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundTaskSnapshot {
    pub id: String,
    pub command: String,
    pub status: BackgroundTaskStatusSnapshot,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub output_tail: String,
    pub output_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackgroundTaskStatusSnapshot {
    #[default]
    Running,
    Completed,
    Error,
}

/// Status update messages sent from the Agent to the TUI.
///
/// `Clone` because an event can have more than one destination: the interactive
/// frontend consumes the original on the sink's ui channel, while a frontend
/// that merely *observes* (headless) gets its own copy. Cloning is what keeps
/// the observer from stealing the update the real UI needs. See
/// [`UpdateSink`](crate::UpdateSink).
#[derive(Debug, Clone)]
pub enum AgentUpdate {
    /// Dynamically append a step to the existing plan (does not reset selection state)
    StepAdded(PlanStep),
    /// A step was dispatched but is still waiting for an earlier wave: the
    /// scheduler runs conflicting calls one wave at a time.
    ///
    /// Emitted for every accepted call up front, followed by
    /// [`Self::StepStarted`] for the same `tool_id` when its wave actually
    /// begins. The card renders as *queued* (dim, no elapsed clock) in
    /// between, so a card never claims to be running while the kernel has not
    /// started it.
    StepQueued {
        idx: usize,
        tool_id: String,
        tool_name: String,
        arg_summary: String,
        /// Full tool argument summary (untruncated), used by detailed UI views.
        arg_full: String,
        /// Presentation metadata for the TUI rendering layer.
        presentation: ToolPresentationInfo,
    },
    /// A step has started execution.
    StepStarted {
        idx: usize,
        tool_id: String,
        tool_name: String,
        arg_summary: String,
        /// Full tool argument summary (untruncated), used by detailed UI views.
        arg_full: String,
        /// Presentation metadata for the TUI rendering layer.
        presentation: ToolPresentationInfo,
    },
    /// A step succeeded, with structured result.
    StepFinished {
        idx: usize,
        run_id: Option<String>,
        tool_id: String,
        result: StepResult,
    },
    /// A step failed, with error message.
    StepFailed {
        idx: usize,
        run_id: Option<String>,
        tool_id: String,
        /// Tool argument summary (e.g. the web-search query) so a failed
        /// card keeps a distinguishable title even when the failure arrives
        /// without one. The TUI falls back to the `StepStarted` summary when
        /// this is empty.
        arg_summary: String,
        error: String,
    },
    /// Incremental text produced while a tool invocation is still running.
    ToolProgress {
        run_id: Option<String>,
        tool_id: String,
        chunks: Vec<ToolOutputChunk>,
    },
    /// One structured entry of a subagent's transcript, addressed to the
    /// parent `spawn_subagent` card's popup.
    ///
    /// Emitted by the child's tagged forwarder **alongside** the flattened
    /// [`Self::ToolProgress`] chunk for the same event: the flat text still
    /// feeds the card's live preview and the popup's copy fallback, while this
    /// carries the structure the popup renders. The flat stream cannot be
    /// reversed into structure, which is why both exist.
    ToolTranscript {
        /// Parent-side tool id of the `spawn_subagent` card this belongs to.
        tool_id: String,
        entry: crate::subagent_transcript::SubagentTranscriptEntry,
    },
    /// The assistant text accumulated so far in the child's current turn.
    ///
    /// Sent while the text still streams, so the popup grows like the main log
    /// instead of staying empty until the turn ends. The payload is the **whole
    /// turn's** text, not a delta: it replaces the previous in-flight assistant
    /// body, and it is redacted whole rather than chunk by chunk — a secret
    /// split across two `StreamChunk`s would slip past a per-chunk scan.
    /// When the turn ends it is replaced by the final [`Self::ToolTranscript`]
    /// `Assistant` entry, identical once nothing was redacted.
    ToolTranscriptStream { tool_id: String, text: String },
    /// The entire task is complete
    TaskComplete(String),
    /// The next prompts the agent predicts the user will send.
    ///
    /// Session-scoped: the list replaces the previous one, and an empty list
    /// withdraws it. This is not transcript content — it is never persisted and
    /// never replayed on resume. A frontend shows it where the next prompt is
    /// written (the composer), not as part of the answer.
    PromptSuggestions { suggestions: Vec<String> },
    /// The in-flight task was cancelled by the user. TUI must leave
    /// `Planning` / `Executing` so a new prompt can be submitted.
    /// Emitted by the command driver after `agent_loop` returns with
    /// cancellation requested — not by `agent_loop` itself.
    TaskCancelled,
    /// An out-of-band turn (a Goal activation) finished without a completion
    /// payload. TUI must leave `Planning` / `Executing` so queued messages are
    /// flushed instead of waiting on a busy state that no `TaskComplete` will
    /// ever clear. Emitted by the command driver after `GoalRunner::run_once`.
    TaskIdle,
    /// Agent error, with classification for the TUI to decide display style
    Error(AgentErrorKind),
    /// Token usage stats
    TokenUsage(TokenUsageInfo),
    /// Agent-loop turn counter for the current task, emitted once per loop
    /// iteration (one LLM call). `max_turns` is the loop cap when the agent
    /// has one (`Agent::max_turns`; `None` = unbounded, which is the case for
    /// the main agent — only subagents set it today).
    TurnStats {
        /// The kernel activation this turn belongs to. Older producers may omit it.
        run_id: Option<String>,
        turns_taken: u32,
        max_turns: Option<u32>,
    },
    /// Model call parameters (name, max_tokens, thinking budget, etc.)
    ModelInfo(ModelCallParams),
    /// One kernel activation started. This is a pending boundary: compaction
    /// and Goal activations also emit it, so consumers promote it only when a
    /// turn follows.
    RunStarted { run_id: String },
    /// The matching kernel activation completed or was cancelled.
    RunFinished { run_id: String },
    /// The matching kernel activation failed before producing a successful result.
    ///
    /// Carries the failure text and its retry class, not just the id: the
    /// kernel already knows both (`RuntimeErrorInfo`), and dropping them here
    /// was why the desktop firewall banner could only say "failed" while the
    /// TUI log said *why*. Consumers that only need the boundary can still read
    /// `run_id`, and producers that have no detail emit `None`.
    RunFailed {
        run_id: String,
        /// True when resending unchanged could plausibly succeed.
        retryable: bool,
        /// One line naming the cause and the next step, when known.
        message: Option<String>,
    },
    /// A model response started. It precedes that response's first delta when
    /// the provider emits an identity hint.
    MessageStarted { message_id: String },
    /// The model response completed. `phase` labels its assistant text as
    /// mid-turn commentary or the turn's final answer when the provider says
    /// so; `None` leaves the consumer to infer it from turn position.
    MessageFinished {
        message_id: String,
        phase: Option<tact_agent_api::MessagePhase>,
    },
    /// A UI response arrived after its request was answered or withdrawn.
    UiResponseRejected { request_id: u64 },
    /// Informational notice (does not change state)
    Info(String),
    /// Markdown-formatted informational notice, delivered whole (one shot).
    ///
    /// Rendered by the TUI as a single Markdown cell (headings / lists /
    /// tables / fenced code keep their formatting), unlike [`Info`] which is
    /// treated as short single-line system text.
    MdInfo(String),
    /// Hook-injected context, delivered whole (one shot) and **labelled**.
    ///
    /// Same body rendering as [`Self::MdInfo`], different provenance: a hook's
    /// stdout is neither a user turn nor Tact's own notice. The message is
    /// recorded with `<hook-context>` framing, but the TUI strips that before
    /// rendering, so without a label the reader cannot tell a plugin's briefing
    /// from a system message Tact wrote itself. `source` names the hook that
    /// produced the text (`plugin codex`, `~/.tact/hooks.json`) when the caller
    /// knows it; the label itself is the TUI's to draw.
    HookContext {
        source: Option<String>,
        text: String,
    },
    /// A plugin hook's own progress line, with a lifetime.
    ///
    /// A plugin declares `statusMessage` because its hook is a subprocess that
    /// can take seconds (a cold `uv run --script` has taken ~100s on this
    /// machine): the reader has to see that something is running, and has to see
    /// it stop claiming that once the hook returned. The row is keyed by `id`
    /// and rewritten in place — never removed, because removing a log row
    /// shifts every physical index the TUI keys selection and cards on.
    ///
    /// `elapsed_ms` is the state: `None` while the hook runs, the measured time
    /// once it returned (success or failure — the line is a trace either way).
    HookStatus {
        id: u64,
        source: Option<String>,
        message: String,
        elapsed_ms: Option<u64>,
    },
    /// Pre-rendered Markdown to show in the modal popup instead of the
    /// transcript, headed by `title`.
    ///
    /// Same rendering as [`Self::MdInfo`], different destination: a read-out you
    /// open, read and dismiss (`/stats`, `/background`) should not push the
    /// conversation off the log. The title travels with the body because the
    /// producer also owns the text — the TUI does not have to know which command
    /// it is answering.
    PopupMarkdown { title: String, source: String },

    /// Request user to choose **one** option; returns option index (None = cancelled).
    /// Used by permission prompts and single-choice `ask_user`.
    ///
    /// The request carries a unique `request_id`; the TUI answers over the
    /// reverse [`UserCommand::UiResponse`] channel rather than an in-message
    /// oneshot sender, so [`AgentUpdate`] no longer carries a transport handle
    /// (pure data, transport-agnostic).
    RequestSelect {
        request_id: u64,
        prompt: String,
        options: Vec<String>,
        /// When true, TUI appends a "Selected: …" system line after confirm.
        /// Permission prompts keep this `false` (choice already shown on the tool meta row).
        log_confirm: bool,
        /// True when the request came from a `spawn_subagent` child rather than
        /// the main agent. The popup says whose permission is being asked
        /// ("Select from subagent"); the prompt body stays clean, so the marker
        /// is a title and not a line the model's own text could imitate.
        from_subagent: bool,
        purpose: UiRequestPurpose,
        origin: UiRequestOrigin,
    },
    /// Request user to choose **zero or more** options (Space toggles, Enter confirms).
    /// Used by `ask_user` when `multi_select` is true. Does not affect [`RequestSelect`].
    RequestMultiSelect {
        request_id: u64,
        prompt: String,
        options: Vec<String>,
        /// See [`Self::RequestSelect`]'s `from_subagent`.
        from_subagent: bool,
        purpose: UiRequestPurpose,
        origin: UiRequestOrigin,
    },
    /// Streaming output text fragment (appended to Log in real time)
    StreamChunk(String),
    /// Streaming thinking / reasoning lifecycle event
    ThinkingChunk(ThinkingChunk),
    /// Persistent task list changed (`task_create` / `task_update`).
    /// `tasks` excludes soft-deleted records.
    TasksChanged {
        tasks: Vec<TaskSnapshot>,
        reason: TasksChangeReason,
    },
    /// Full Goal snapshot after creation, lifecycle mutation, recovery, or an
    /// explicit list/show request.
    GoalsChanged { goals: Vec<GoalSnapshot> },
    /// Update tool-card metadata (model name, token usage, task id) without
    /// cluttering the output stream. Emitted by subagents (model / tokens, to
    /// keep the parent tool card header up to date) and by `background_run`
    /// (the id of the task it just started, which the card shows while the task
    /// keeps running after the invocation returned).
    ToolMeta {
        tool_id: String,
        model: Option<String>,
        token_usage: Option<TokenUsageInfo>,
        /// Context window of the agent that sent this, so a subagent card can
        /// render the same `ctx {pct}% {used}/{window}` meter as the main bar
        /// instead of a bare token total. `None` from senders with no window to
        /// report (e.g. `background_run`), which leaves the meter off.
        context_window: Option<usize>,
        /// Background task started by this tool call, shown next to the card's
        /// phase so the id can be read (and polled) while the task runs.
        task_id: Option<String>,
        /// Child session id of the subagent this tool call spawned. Sent by
        /// `spawn_subagent` itself (the id is minted by the tool, before the
        /// child exists), so every subagent card — synchronous or background —
        /// carries the same handle the child's metadata arrives under. The card
        /// shows its short form, matching the sticky Subagent overview.
        subagent_id: Option<String>,
    },
    /// Finalize a tool card that stayed live after its invocation returned
    /// (see [`ToolPresentationInfo::keep_live`]). Emitted by background tasks
    /// when the underlying process finishes.
    BackgroundTaskFinished {
        tool_id: String,
        /// `true` when the command exited successfully.
        success: bool,
        /// One-line summary (e.g. `Background task 018f3a2c completed`).
        message: String,
        /// Final combined stdout+stderr output (already capped).
        output: String,
    },
    /// Finalize a subagent tool card after a `run_in_background` child finishes.
    /// The subagent analog of [`Self::BackgroundTaskFinished`]; the TUI reuses
    /// the same "finalize a keep-live card" path but must also carry over the
    /// full transcript into the popup.
    ///
    /// Emitted on the **parent**'s sink (never the child's tagged forwarder,
    /// which drops unknown variants).
    SubagentFinished {
        tool_id: String,
        /// Child session id (the `async_launched { id }` handle).
        child_id: String,
        /// `true` when the child completed successfully.
        success: bool,
        /// One-line summary; the full transcript stays in the popup.
        summary: String,
    },
    /// The set of subagent runs started by the current process changed
    /// (a spawn started / a sync or async child finished / a cancel was
    /// requested). `runs` is the full visible snapshot for the TUI sticky
    /// strip (Running first, then newest-finished, capped). The subagent
    /// analog of [`Self::TasksChanged`]; read-only tools do not emit.
    SubagentsChanged { runs: Vec<SubagentRunSnapshot> },
    /// Typed response to [`UserCommand::QuerySurface`].
    SurfaceSnapshot {
        request_id: u64,
        snapshot: SurfaceSnapshot,
    },
    /// Full replacement snapshot for the desktop background-task list.
    BackgroundTasksChanged { tasks: Vec<BackgroundTaskSnapshot> },
    /// One compaction's lifecycle, as data.
    ///
    /// Emitted alongside the `Info` line that names the compaction
    /// ("[auto compact]", "Compaction complete (Command)."), which stays
    /// because the TUI and desktop render it and it costs nothing to keep two
    /// views of the same fact. A host that draws a compaction card (ACP) needs
    /// the lifecycle, not a log line: it must know when the card opens *and*
    /// when it closes, and text matching cannot tell a `/compact` failure from
    /// an unrelated model error.
    Compaction(tact_agent_api::CompactionEvent),
}

/// Lifecycle of a streaming thinking / reasoning block.
///
/// Producers emit `Started` once, zero or more `Delta` fragments, then `Finished`.
/// Adapters that only expose deltas (e.g. OpenAI `reasoning_content`) must synthesize
/// `Started` / `Finished` around the delta stream.
#[derive(Debug, Clone)]
pub enum ThinkingChunk {
    /// A new thinking block is opening (title / region start).
    Started,
    /// Incremental reasoning text.
    Delta(String),
    /// The thinking block is complete; TUI should flush and collapse it.
    Finished,
}

/// Response to a UI request, sent from the TUI back to the agent runtime over
/// the reverse channel ([`UserCommand::UiResponse`]).
///
/// Carries the [`AgentUpdate::RequestSelect`] / [`AgentUpdate::RequestMultiSelect`]
/// `request_id` so the runtime can route it to the waiting caller. Keeping this
/// separate from the request enum (rather than embedding a oneshot sender) is
/// what lets [`AgentUpdate`] stay pure data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiResponse {
    /// Answer a single-choice request; `choice` is `None` when cancelled.
    Select {
        request_id: u64,
        choice: Option<usize>,
    },
    /// Answer a multi-choice request; `choices` is `None` when cancelled.
    MultiSelect {
        request_id: u64,
        choices: Option<Vec<usize>>,
    },
}

impl UiResponse {
    /// The request this response answers.
    pub fn request_id(&self) -> u64 {
        match self {
            UiResponse::Select { request_id, .. } => *request_id,
            UiResponse::MultiSelect { request_id, .. } => *request_id,
        }
    }
}

/// User commands sent from the TUI to the Agent.
#[derive(Debug)]
pub enum UserCommand {
    /// Submit a new natural-language task
    SubmitTask(String),
    /// Add a user message to the active task without starting a new turn.
    ///
    /// Hosts that cannot steer a running task treat this as a queued
    /// [`Self::SubmitTask`] rather than dropping the message.
    SteerTask(String),
    /// Cancel the current in-flight task through the session cancellation
    /// controller.
    /// The agent loop exits cooperatively at the next check point and does not
    /// emit `TaskComplete`. The command driver emits [`AgentUpdate::TaskCancelled`]
    /// so the TUI can leave the busy state. The next `SubmitTask` clears the flag.
    Cancel,
    /// Compact the session history (triggered by `/compact` slash command).
    /// Runs compaction on the existing context and stops — does not start a
    /// new task.
    Compact,
    /// Query account balance (DeepSeek/Kimi)
    QueryBalance,
    /// Query session statistics (triggered by the /stats command)
    QueryStats,
    /// Query background task status (triggered by the `/background` slash
    /// command). `None` lists all tasks one line per task; `Some(id)` shows a
    /// single task as pretty JSON.
    QueryBackground(Option<String>),
    /// Create a durable Goal. Empty `criteria` lets the driver install its
    /// default human-acceptance criterion for interactive use.
    CreateGoal {
        title: String,
        objective: String,
        criteria: Vec<String>,
    },
    /// List every durable Goal as a full replacement snapshot.
    ///
    /// `include_archived` is the difference between "my working set" (the
    /// sticky panel) and "everything this workspace ever recorded": an archived
    /// Goal is finished and filed, so it leaves the default list rather than
    /// deleting its record.
    ListGoals { include_archived: bool },
    /// Show one Goal while still refreshing the full replacement snapshot.
    ShowGoal { goal_id: String },
    /// Persist user steering text in the Goal event stream.
    ///
    /// `goal_id` is `None` when the user omitted it; the driver resolves the
    /// target against the store (the single running Goal, or a leading
    /// id/prefix in `text`).
    SteerGoal {
        goal_id: Option<String>,
        text: String,
    },
    /// Pause a non-terminal Goal after any active activation releases it.
    PauseGoal { goal_id: String },
    /// Resume a paused/waiting Goal and start one bounded activation.
    ResumeGoal { goal_id: String },
    /// Cancel a non-terminal Goal after any active activation releases it.
    CancelGoal { goal_id: String },
    /// Record explicit human acceptance and resume one bounded activation.
    AcceptGoal { goal_id: String, text: String },
    /// File a finished Goal out of the panel (`archived: true`), or bring it
    /// back (`false`). Not a lifecycle change: the Goal keeps its status.
    SetGoalArchived { goal_id: String, archived: bool },
    /// Set the active permission mode.
    /// The TUI sends this after the user picks through the `/permission` popup.
    /// Only affects the in-memory session; config is never written.
    SetPermissionMode(PermissionMode),
    /// Set the active session's thinking budget for subsequent LLM requests.
    /// The TUI sends this after `/model` budget confirmation; config persistence
    /// is a separate optional local flow.
    SetThinkingBudget(usize),
    /// Set the active agent session's reasoning effort (openai / deepseek / kimi k3).
    /// `Some("low"|"medium"|...)` sets it; `None` clears (wire omits effort).
    /// The TUI sends this after `/model` effort confirmation; config persistence
    /// is a separate optional local flow.
    SetReasoningEffort(Option<ReasoningEffort>),
    /// Set the active agent session's model (per-agent, not global).
    /// The TUI sends this after `/model` model confirmation.
    SetModel(String),
    /// A background subagent finished while the parent may be idle. The driver
    /// decides whether to drop it (parent is mid-turn — the result is already
    /// in `pending_subagent_results`) or submit a synthetic wake-up turn.
    SubagentFinishedNotification {
        child_id: String,
        summary: String,
        success: bool,
    },
    /// Cancel a running background subagent (triggered by `/subagent_cancel`
    /// or the TUI tool-card cancel button). The driver flips the child's
    /// cooperative cancel flag and marks its run record Cancelled.
    CancelSubagent { child_id: String },
    /// Run the interactive OAuth authorization flow for a remote MCP server
    /// (triggered by `/mcp auth <server>`). On success the driver reloads the
    /// MCP router so the server becomes usable without restarting.
    McpAuth { server: String },
    /// List the configured MCP servers with their live status (triggered by
    /// `/mcp list`). The driver renders it from the agent's **already-connected**
    /// router, so it never reconnects and cannot disturb in-flight work.
    McpList,
    /// List the prompts connected servers publish (triggered by
    /// `/mcp prompts [server]`). Read-only; the driver answers it from the
    /// agent's **already-connected** router, like [`UserCommand::McpList`].
    McpPrompts { server: Option<String> },
    /// Fetch one MCP prompt and run it (triggered by
    /// `/mcp prompt <server> <name> [key=value …]`). The driver owns the fetch
    /// because only it can see the router, and submits the rendered messages
    /// through the ordinary task path — a prompt is a starting message, not a
    /// new turn shape. An empty `name` is refused by the driver, which is where
    /// "no such prompt" can also be said.
    RunMcpPrompt {
        server: String,
        name: String,
        arguments: std::collections::BTreeMap<String, String>,
    },
    /// List every configured command hook with its review status (triggered by
    /// `/hooks list`). Read-only; the driver answers it because only the Tact
    /// crate can read the hook sources and the review store.
    HooksList,
    /// Approve hooks that are waiting for review (triggered by
    /// `/hooks trust --all` or `/hooks trust --source <label>`). One of the two
    /// is required — approving a hook by accident is the failure the review
    /// step exists to prevent.
    HooksTrust { all: bool, source: Option<String> },
    /// Revoke every hook approval (triggered by `/hooks forget --all`).
    HooksForget,
    /// Answer a pending [`AgentUpdate::RequestSelect`] / [`RequestMultiSelect`]
    /// (see [`UiResponse`]). Routed by the driver to the shared responder.
    UiResponse(UiResponse),
    /// Query a read-only runtime surface without parsing TUI Markdown.
    QuerySurface {
        request_id: u64,
        query: SurfaceQuery,
    },
    /// Ask the host to re-publish the current background task collection.
    SyncBackgroundTasks,
    /// Cancel exactly one background task.
    CancelBackgroundTask { task_id: String },
}

/// A single step in the execution plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanStep {
    /// Human-readable step description
    pub description: String,
    /// Tool name, e.g. `read_file` / `write_file` / `run_command`
    pub tool: String,
    /// LLM-assigned tool-use id from the assistant message.
    #[serde(default)]
    pub tool_id: String,
    /// Tool arguments as sent by the model (order-preserving, lossless JSON).
    #[serde(default)]
    pub args: serde_json::Map<String, serde_json::Value>,
    /// Output after execution (populated by TUI; defaults to None on JSON deserialization)
    #[serde(default)]
    pub output: Option<String>,
}

impl PlanStep {
    /// Construct a plan step for the streaming agent loop.
    pub fn new<I, K, V>(
        description: impl Into<String>,
        tool: impl Into<String>,
        tool_id: impl Into<String>,
        args: I,
    ) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<serde_json::Value>,
    {
        Self {
            description: description.into(),
            tool: tool.into(),
            tool_id: tool_id.into(),
            args: args
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
            output: None,
        }
    }
}

impl UserCommand {
    /// The command's own name, for an error a user can act on.
    ///
    /// A transport that cannot carry a command reports this rather than
    /// accepting it silently, so the name is what the user sees.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::SubmitTask(_) => "submit",
            Self::SteerTask(_) => "steer",
            Self::Cancel => "cancel",
            Self::Compact => "compact",
            Self::QueryBalance => "balance",
            Self::QueryStats => "stats",
            Self::QueryBackground(_) => "background",
            Self::CreateGoal { .. } => "goal create",
            Self::ListGoals { .. } => "goal list",
            Self::ShowGoal { .. } => "goal show",
            Self::SteerGoal { .. } => "goal steer",
            Self::PauseGoal { .. } => "goal pause",
            Self::ResumeGoal { .. } => "goal resume",
            Self::CancelGoal { .. } => "goal cancel",
            Self::AcceptGoal { .. } => "goal accept",
            Self::SetGoalArchived { .. } => "goal archive",
            Self::SetPermissionMode(_) => "permission",
            Self::SetThinkingBudget(_) => "thinking budget",
            Self::SetReasoningEffort(_) => "reasoning effort",
            Self::SetModel(_) => "model",
            Self::SubagentFinishedNotification { .. } => "subagent finished",
            Self::CancelSubagent { .. } => "subagent cancel",
            Self::McpAuth { .. } => "mcp auth",
            Self::McpList => "mcp list",
            Self::McpPrompts { .. } => "mcp prompts",
            Self::RunMcpPrompt { .. } => "mcp prompt",
            Self::HooksList => "hooks list",
            Self::HooksTrust { .. } => "hooks trust",
            Self::HooksForget => "hooks forget",
            Self::UiResponse(_) => "ui response",
            Self::QuerySurface { .. } => "surface query",
            Self::SyncBackgroundTasks => "sync background tasks",
            Self::CancelBackgroundTask { .. } => "background cancel",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AgentUpdate, GoalAcceptanceSnapshot, GoalCriterionSnapshot, GoalCriterionStatusSnapshot,
        GoalPhaseSnapshot, GoalRunBudgetSnapshot, GoalSnapshot, GoalStatusSnapshot, TaskSnapshot,
        TaskStatusSnapshot, TasksChangeReason, ToolDetailKind, ToolPopupKind, ToolPresentationInfo,
        ToolVisualKind, UserCommand, folded_tool_family_label, mcp_server_name,
    };

    #[test]
    fn mcp_server_name_extracts_the_server_from_every_spelling() {
        assert_eq!(mcp_server_name("mcp__demo__search"), Some("demo"));
        assert_eq!(mcp_server_name("Mcp__demo__search"), Some("demo"));
        assert_eq!(
            mcp_server_name("mcp__plugin__canva__canva__list_designs"),
            Some("plugin__canva__canva"),
            "a server key may contain double underscores"
        );
        for not_mcp in [
            "read_file",
            "mcp__demo",
            "mcp____search",
            "mcp__demo__",
            "mcp_",
        ] {
            assert_eq!(mcp_server_name(not_mcp), None, "{not_mcp:?}");
        }
    }

    #[test]
    fn folded_tool_family_label_groups_task_and_background_variants() {
        for task in [
            "task_create",
            "task_update",
            "task_get",
            "task_list",
            "# Task",
            "# Task.1",
            "📋 Task",
        ] {
            assert_eq!(folded_tool_family_label(task), Some("# Task"), "{task}");
        }
        for background in [
            "background_run",
            "check_background",
            "wait_background",
            "⚙️ Background Run",
            "⚙️ Background Check",
            "⏳ Wait Background",
        ] {
            assert_eq!(
                folded_tool_family_label(background),
                Some("⚙️ Background"),
                "{background}"
            );
        }
        assert_eq!(folded_tool_family_label("read_file"), None);
        assert_eq!(folded_tool_family_label("# Task.abc"), None);
        assert_eq!(folded_tool_family_label("⏳ Wait"), None);
    }

    #[test]
    fn generic_tool_presentation_has_no_native_privileges() {
        let presentation = ToolPresentationInfo::generic("mcp__demo__search");

        assert_eq!(presentation.visual_kind, ToolVisualKind::Generic);
        assert_eq!(presentation.display_name, "mcp__demo__search");
        assert_eq!(presentation.detail, ToolDetailKind::Result);
        assert_eq!(presentation.popup, ToolPopupKind::None);
        assert!(!presentation.keep_full_live_output);
        assert!(!presentation.keep_live);
        assert!(!presentation.compact_result_to_meta);
    }

    #[test]
    fn tasks_changed_snapshot_round_trips_fields() {
        let update = AgentUpdate::TasksChanged {
            tasks: vec![TaskSnapshot {
                id: 1,
                subject: "Fix auth".into(),
                status: TaskStatusSnapshot::InProgress,
                owner: String::new(),
                blocks: vec![2],
                blocked_by: vec![],
                ..Default::default()
            }],
            reason: TasksChangeReason::Created,
        };
        match update {
            AgentUpdate::TasksChanged { tasks, reason } => {
                assert_eq!(tasks.len(), 1);
                assert_eq!(tasks[0].id, 1);
                assert_eq!(tasks[0].status, TaskStatusSnapshot::InProgress);
                assert!(matches!(reason, TasksChangeReason::Created));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn task_status_snapshot_markers() {
        assert_eq!(TaskStatusSnapshot::Pending.marker(), "[ ]");
        assert_eq!(TaskStatusSnapshot::InProgress.marker(), "[>]");
        assert_eq!(TaskStatusSnapshot::Completed.marker(), "[x]");
    }

    #[test]
    fn goals_changed_carries_a_full_serializable_snapshot() {
        let goal = GoalSnapshot {
            id: "goal-1".into(),
            title: "Ship Goal UI".into(),
            objective: "Expose supervised goal execution".into(),
            status: GoalStatusSnapshot::WaitingUser,
            phase: GoalPhaseSnapshot::Verification,
            criteria: vec![GoalCriterionSnapshot {
                id: "criterion-1".into(),
                description: "User accepts the result".into(),
                required: true,
                human: true,
                status: GoalCriterionStatusSnapshot::Pending,
                evidence_count: 0,
            }],
            task_total: 3,
            task_completed: 2,
            wait_reason: Some("needs acceptance".into()),
            acceptance: GoalAcceptanceSnapshot {
                required: 1,
                passed: 0,
                pending: 1,
                rejected: 0,
            },
            run_budget: Some(GoalRunBudgetSnapshot {
                turns_used: 2,
                turn_limit: 8,
                tool_calls_used: 5,
                elapsed_ms: 100,
                wall_clock_limit_ms: 60_000,
            }),
            archived: false,
        };
        let encoded = serde_json::to_string(&goal).unwrap();
        let decoded: GoalSnapshot = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, goal);

        let update = AgentUpdate::GoalsChanged {
            goals: vec![goal.clone()],
        };
        match update {
            AgentUpdate::GoalsChanged { goals } => assert_eq!(goals, vec![goal]),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn goal_commands_keep_ids_and_user_text_typed() {
        let commands = [
            UserCommand::CreateGoal {
                title: "Ship it".into(),
                objective: "Finish the feature".into(),
                criteria: vec!["Tests pass".into()],
            },
            UserCommand::ListGoals {
                include_archived: false,
            },
            UserCommand::ShowGoal {
                goal_id: "goal-1".into(),
            },
            UserCommand::SteerGoal {
                goal_id: Some("goal-1".into()),
                text: "Prefer the smaller design".into(),
            },
            UserCommand::PauseGoal {
                goal_id: "goal-1".into(),
            },
            UserCommand::ResumeGoal {
                goal_id: "goal-1".into(),
            },
            UserCommand::CancelGoal {
                goal_id: "goal-1".into(),
            },
            UserCommand::AcceptGoal {
                goal_id: "goal-1".into(),
                text: "Accepted after manual review".into(),
            },
        ];

        assert!(matches!(
            commands[1],
            UserCommand::ListGoals {
                include_archived: false
            }
        ));
        assert!(matches!(
            &commands[3],
            UserCommand::SteerGoal { goal_id, text }
                if goal_id.as_deref() == Some("goal-1") && text == "Prefer the smaller design"
        ));
        assert!(matches!(
            &commands[7],
            UserCommand::AcceptGoal { goal_id, text }
                if goal_id == "goal-1" && text == "Accepted after manual review"
        ));
    }

    #[test]
    fn subagents_changed_snapshot_round_trips_fields() {
        use super::{SubagentRunSnapshot, SubagentStatusSnapshot};
        let update = AgentUpdate::SubagentsChanged {
            runs: vec![SubagentRunSnapshot {
                child_id: "child-abc".into(),
                status: SubagentStatusSnapshot::Completed,
                summary_first: "all done".into(),
                started_at: Some(1),
                finished_at: Some(2),
            }],
        };
        match update {
            AgentUpdate::SubagentsChanged { runs } => {
                assert_eq!(runs.len(), 1);
                assert_eq!(runs[0].child_id, "child-abc");
                assert_eq!(runs[0].status, SubagentStatusSnapshot::Completed);
                assert_eq!(runs[0].summary_first, "all done");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn compaction_update_carries_the_whole_lifecycle() {
        use tact_agent_api::{CompactionEvent, CompactionKind, CompactionState};

        let started = AgentUpdate::Compaction(CompactionEvent {
            kind: CompactionKind::Auto,
            state: CompactionState::Started,
        });
        assert!(matches!(
            started,
            AgentUpdate::Compaction(CompactionEvent {
                kind: CompactionKind::Auto,
                state: CompactionState::Started,
            })
        ));

        let completed = AgentUpdate::Compaction(CompactionEvent {
            kind: CompactionKind::Command,
            state: CompactionState::Completed {
                summary: Some("summary text".into()),
            },
        });
        match completed {
            AgentUpdate::Compaction(event) => {
                assert_eq!(event.kind, CompactionKind::Command);
                assert!(event.is_terminal());
                assert!(matches!(
                    event.state,
                    CompactionState::Completed { summary: Some(text) } if text == "summary text"
                ));
            }
            other => panic!("unexpected {other:?}"),
        }

        // A failed compaction must be able to say why: `Error(AgentErrorKind)`
        // carries no attribution, which is why `/compact` failures used to be
        // indistinguishable from an unrelated model error.
        let failed = CompactionEvent::failed(CompactionKind::Command, "summarizer exploded");
        assert!(failed.is_terminal());
        assert!(matches!(
            failed.state,
            CompactionState::Failed { error } if error == "summarizer exploded"
        ));
        assert!(!CompactionEvent::started(CompactionKind::Micro).is_terminal());
    }

    #[test]
    fn subagent_status_snapshot_markers() {
        use super::SubagentStatusSnapshot as S;
        assert_eq!(S::Running.marker(), "▶");
        assert_eq!(S::Completed.marker(), "✓");
        assert_eq!(S::Failed.marker(), "✗");
        assert_eq!(S::Cancelled.marker(), "⏹");
    }
}
