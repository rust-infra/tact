use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use tact_llm::{OpenAiProtocol, OpenAiReasoningEffort, ProviderInfo, ProviderKind};

use crate::permission::{CapabilityRisk, PermissionMode};

/// How the host produces next-prompt suggestions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptSuggestionMode {
    /// Local rules only; no extra model call. Cheap, but silent unless the
    /// turn left an actionable artifact.
    Rules,
    /// Ask the model with a compact post-turn brief; withdraw the list on
    /// error, timeout, or an unparseable reply instead of showing rule
    /// templates. The default: one bounded extra call per successful turn, so
    /// every turn can suggest something.
    #[default]
    Model,
    /// Never publish suggestions.
    Off,
}

/// What Enter does while a turn is already running.
///
/// `Follow` (the default) queues the message and submits it after the current
/// task finishes. `Steer` injects it into the active run as `SteerTask`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptQueueMode {
    #[default]
    Follow,
    Steer,
}

impl PromptQueueMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Follow => "follow",
            Self::Steer => "steer",
        }
    }
}

/// Top-level TOML config (`.tact/config.toml` or `config.toml`).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TactTomlConfig {
    /// LLM provider configuration
    pub llm: LlmTomlConfig,

    /// Permission settings
    pub permission: PermissionTomlConfig,

    /// Agent settings
    pub agent: AgentTomlConfig,

    /// UI settings
    pub ui: UiTomlConfig,

    /// Tool-specific settings
    pub tools: ToolsTomlConfig,

    /// Voice-to-text input settings (independent of LLM providers).
    pub voice: VoiceTomlConfig,

    /// MCP client settings (OAuth registration identity).
    pub mcp: McpTomlConfig,

    /// Goal runner budgets.
    pub goal: GoalTomlConfig,
}

/// `[goal]` — the per-Run budgets a Goal activation executes under.
///
/// All three keys are optional; an omitted key keeps the built-in default.
/// `0` is rejected rather than silently disabling every activation.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct GoalTomlConfig {
    /// Model calls (loop turns) one Goal run may consume, accumulated across
    /// activations (default: 500).
    pub max_turns: Option<u32>,

    /// Wall-clock ceiling for one Goal run, in seconds (default: 600).
    ///
    /// The execution lease TTL is derived from this value plus a small slack.
    pub max_elapsed_secs: Option<u64>,
}

/// Resolved Goal runner budgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalSettings {
    /// Model calls (loop turns) one Goal run may consume, accumulated across
    /// activations.
    pub max_turns: u32,
    /// Wall-clock ceiling for one Goal run, in seconds.
    pub max_elapsed_secs: u64,
}

impl Default for GoalSettings {
    /// The single source of the built-in Goal budget numbers; `GoalLimits`
    /// derives from this so the config default and the runtime default cannot
    /// drift apart.
    fn default() -> Self {
        Self {
            max_turns: 500,
            max_elapsed_secs: 600,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LlmTomlConfig {
    /// Active provider (`anthropic` | `openai` | `deepseek` | `kimi`).
    pub provider: Option<String>,

    /// **Removed** as a resolution level (2026-09-13) — set `[agent].max_tokens`
    /// instead, or `[llm.providers.<name>].max_tokens` for a per-provider value.
    ///
    /// The key is still in the schema for one reason: so a stale value is a
    /// hard error naming the fix, rather than being dropped silently and
    /// letting the request fall back to the built-in default unnoticed.
    pub max_tokens: Option<u32>,

    /// Global default thinking budget (overridable per provider entry).
    pub thinking_budget: Option<usize>,

    /// Per-provider credentials and optional overrides.
    pub providers: HashMap<String, ProviderEntryToml>,

    /// Per-model thinking parameter options (model id → tiers).
    ///
    /// Arrays list the selectable values for that model in the `/model`
    /// second step; empty = fall back to the default options
    /// (5 budget tiers / provider-default effort tiers).
    #[serde(default)]
    pub model_profiles: HashMap<String, ModelProfileToml>,
}

/// Per-model overrides: thinking parameter options and image capability
/// (TOML / runtime shape).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ModelProfileToml {
    /// Selectable thinking budget tiers for this model (0 = off).
    /// Only meaningful for budget-semantic models (anthropic / kimi coding 系).
    #[serde(default)]
    pub thinking_budgets: Vec<usize>,
    /// Selectable reasoning effort tiers for this model.
    /// Only meaningful for effort-semantic models
    /// (openai 全系 / deepseek 全系 / kimi k3、k3-256k).
    #[serde(default)]
    pub reasoning_efforts: Vec<OpenAiReasoningEffort>,
    /// Override the image-input gate for this exact model id.
    ///
    /// `None` (default) = endpoint heuristic; `Some(true)` / `Some(false)`
    /// force it on / off. Needed because the heuristic keys off the model id
    /// and cannot describe a proxy entry that serves a mixed pool (e.g. one
    /// that hosts both an image-capable and a text-only `deepseek-*` id).
    #[serde(default)]
    pub supports_vision: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProviderEntryToml {
    pub api_key: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub max_tokens: Option<u32>,
    pub thinking_budget: Option<usize>,
    /// OpenAI wire protocol (`chat_completions` or `responses`).
    pub protocol: Option<String>,
    /// Optional OpenAI reasoning effort override.
    pub reasoning_effort: Option<OpenAiReasoningEffort>,
    /// Candidate models for the `/model` picker (optional).
    pub models: Vec<String>,
    /// Optional OpenAI Responses `context_management.compact_threshold`
    /// (tokens). Only meaningful for `protocol = "responses"`. When omitted,
    /// the threshold is derived from `agent.model_context_window`, the resolved
    /// `max_tokens`, and 10% safety headroom.
    pub responses_compact_threshold: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PermissionTomlConfig {
    /// Permission mode: "default", "plan", or "auto"
    pub mode: Option<PermissionMode>,
}

impl Default for PermissionTomlConfig {
    fn default() -> Self {
        Self {
            mode: Some(PermissionMode::Default),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct AgentTomlConfig {
    /// Max output tokens for the main agent.
    ///
    /// Used as a fallback when the active `[llm.providers.<name>]` entry has no
    /// `max_tokens`. Resolution order: `--max-tokens` > provider entry > this
    /// key > built-in default (8000, or 32000 for Kimi K2.x). Subagents without
    /// their own `max_tokens` inherit the result.
    ///
    /// `[llm].max_tokens` used to sit below this key; it was removed (2026-09-13)
    /// because a global could only apply to users who set nothing here, and
    /// setting both silently ignored one of them.
    pub max_tokens: Option<u32>,

    /// Model context window in tokens (auto-compaction + TUI usage meter).
    pub model_context_window: Option<usize>,

    /// Enable desktop notifications (default: true)
    pub notifications_enabled: Option<bool>,

    /// Max entries in the system-prompt project structure snapshot.
    pub snapshot_max_items: Option<usize>,

    /// Enable micro-compaction of old tool results (default: false — see
    /// [`AgentSettings::DEFAULT_MICRO_COMPACT_ENABLED`]).
    pub micro_compact_enabled: Option<bool>,

    /// Enable Tact's persistent memory (default: true).
    ///
    /// When false, no memory index or memory guidance is injected into the
    /// system prompt and neither the `save_memory` nor the `load_memory` tool
    /// is registered. Files under `~/.tact/projects/<slug>/memory` are never
    /// deleted by this switch.
    pub memory_enabled: Option<bool>,

    /// Publish the agent's predicted next prompts after a successful turn
    /// (default: true).
    ///
    /// This is the master switch. The default mode (`model`) adds one bounded
    /// model call per successful turn; `rules` is local and free but fires
    /// only on an actionable artifact (an edit, a failed command, an open
    /// task, or the active Goal). A session with no consumer (headless or an
    /// ACP client that did not advertise the capability) skips generation
    /// entirely, and this switch turns the hint off everywhere.
    pub prompt_suggestions: Option<bool>,

    /// How suggestions are produced (default: `model`).
    ///
    /// `model` asks the active provider with a compact brief (one bounded
    /// extra call per successful turn) and withdraws the list on
    /// error/timeout/unparseable reply. `rules` is local and free. `off` is
    /// equivalent to `prompt_suggestions = false`.
    pub prompt_suggestions_mode: Option<PromptSuggestionMode>,

    /// How many ordinary LLM-call request bodies `token_usages` keeps per
    /// session (default: 1).
    ///
    /// The column stores the *whole serialized request* — system prompt, tool
    /// schemas and, on `/responses`, the entire context — so unbounded growth
    /// measured 8 GB in three weeks. Compaction rows (`compact`,
    /// `responses_compact`) always keep their body regardless of this value,
    /// because that BLOB is the only place a compaction baseline survives.
    /// `0` keeps none: `/view-system-prompt`'s assembled view then reports
    /// "Unavailable" for sessions without a compaction row.
    pub max_token_usage_bodies: Option<usize>,

    /// Auto-inject full skill body into system prompt (default: false)
    pub skill_body_auto_inject: Option<bool>,

    /// Extra skill root directories (optional). Each should contain `*/SKILL.md`.
    /// Relative paths are resolved against the workdir; `~` expands to `$HOME`.
    #[serde(default)]
    pub skill_dirs: Vec<String>,

    /// Cap on each skill description in the system prompt's catalog, in
    /// characters (default: 200; `0` = uncapped).
    ///
    /// A catalog line is a routing hint — the whole description is what
    /// `load_skill` returns. Measured on a machine carrying 79 skills, a
    /// 200-char cap takes the catalog from 22.6 KB to 12.7 KB.
    pub skill_description_cap: Option<usize>,

    /// Skills kept out of the system prompt's catalog, by registry name
    /// (`demo`, `plugin:brainstorming`).
    ///
    /// Hidden from automatic discovery only: `/skill <name>` and `load_skill`
    /// still resolve them, so a typo cannot lock anyone out. Keyed on the name
    /// rather than the path because a plugin skill's path carries the plugin
    /// revision and changes on every update.
    #[serde(default)]
    pub skill_disable: Vec<String>,

    /// Project instruction files to inject into the system prompt (default: `["agents_md"]`).
    ///
    /// Supported values: `agents_md`.
    pub instruction_sources: Option<Vec<String>>,

    /// Where to keep persistent memory (optional).
    ///
    /// Overrides the derived per-repository directory
    /// (`~/.tact/projects/<slug>/memory`). `~` / `~/…` expands to `$HOME`;
    /// a relative path resolves against the workdir. Mirrors Claude Code's
    /// `autoMemoryDirectory`.
    pub auto_memory_directory: Option<String>,

    /// Subagent LLM configuration (optional).
    /// When configured, spawn_subagent uses a separate provider/model.
    pub subagent: Option<SubagentTomlConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SubagentTomlConfig {
    /// References a key from [llm.providers.*] (e.g. "deepseek", "openai").
    pub provider: Option<String>,
    /// Optional model override.
    pub model: Option<String>,
    /// Optional max_tokens override.
    pub max_tokens: Option<u32>,
    /// Optional thinking_budget override.
    pub thinking_budget: Option<usize>,
    /// Optional reasoning effort override for subagent requests
    /// (openai / deepseek / kimi k3 semantics).
    pub reasoning_effort: Option<OpenAiReasoningEffort>,
    /// Optional context-window override, in tokens. Resolution is
    /// `--model-context-window`-style explicit value > the built-in mapping for
    /// the subagent's own model > the main agent's resolved window, so an
    /// overridden model is not measured against the main model's window.
    pub model_context_window: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct UiTomlConfig {
    /// Initial TUI theme name (e.g. "retro", "nord", "dark").
    pub theme: Option<String>,

    /// Initial UI language ("en" | "zh").
    ///
    /// Written by `/lang`'s persist step, but readable from the file at
    /// startup like any other `[ui]` preference — an interactive write the
    /// next session cannot read would not be persistence.
    pub language: Option<String>,

    /// Vision image attachment compression (user `@file` / markdown images).
    pub vision_image: VisionImageTomlConfig,

    /// Render hook-injected content (a hook's progress line and the block of
    /// context it injects) in the log (default: true).
    ///
    /// Display only: a hook still runs, and its stdout still reaches the model
    /// as a `<hook-context>` message — the switch decides whether the TUI draws
    /// it. Off is for readers who find a briefing between every turn noisy, not
    /// for turning hooks off (`[hooks]` / `/hooks` do that).
    pub hook_output: Option<bool>,

    /// Fold mid-turn assistant narration into the activity region (default:
    /// true).
    ///
    /// Display only: the model's text is unaffected. Off restores the old
    /// shape, where every "let me check that" line kept its own rows. The
    /// final answer is never folded either way.
    pub fold_commentary: Option<bool>,

    /// What Enter does while the agent is busy (`"follow"` | `"steer"`).
    ///
    /// `follow` keeps the Codex-style queue: submit after the current task.
    /// `steer` sends the message into the active turn with `SteerTask`.
    /// Written by `/prompt-queue`; absent means `follow`.
    pub prompt_queue: Option<PromptQueueMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct VisionImageTomlConfig {
    /// Downscale and JPEG re-encode user-attached images (default: true).
    pub compress: Option<bool>,

    /// Longest edge in pixels before downscaling (default: 1280).
    pub max_edge: Option<u32>,

    /// JPEG quality 1–100 for re-encoded attachments (default: 80).
    pub jpeg_quality: Option<u8>,
}

/// Transcription provider backend.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceProvider {
    #[default]
    OpenAi,
    WhisperCpp,
    Google,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct VoiceTomlConfig {
    pub enabled: Option<bool>,
    pub provider: Option<VoiceProvider>,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub language: Option<String>,
    pub max_duration_secs: Option<u64>,
    /// Keyboard shortcut to start/stop voice recording, e.g. "ctrl+g".
    /// Format: `ctrl+<lowercase_char>` (e.g. "ctrl+g", "ctrl+r", "ctrl+,").
    /// When unset, voice recording is mouse-only via the title-bar button.
    pub voice_keybind: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ToolsTomlConfig {
    /// Bash wall-clock timeout in seconds. Zero disables the timeout.
    pub bash_timeout_secs: Option<u64>,
    /// Nice increment (0–19) applied to the bash sub-process group so TUI stays
    /// responsive during heavy commands (e.g. `cargo test`). 0 disables.
    pub bash_nice: Option<i32>,
    /// When true, pipe bash outputs through `rtk pipe` to reduce token usage.
    /// Defaults to false — opt-in only, because piping to an external process
    /// has privacy implications.
    pub rtk_filter: Option<bool>,
    /// OS-level sandbox for the `bash` tool. Defaults to `false` (opt-in).
    ///
    /// A plain on/off switch: *which* mechanism implements it is a platform
    /// decision made in `crate::sandbox` (Linux: bubblewrap; any other platform:
    /// not implemented, so enabling the switch there has no effect).
    pub sandbox: Option<bool>,
}

/// `[mcp]` section of `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct McpTomlConfig {
    /// `client_name` sent when Tact registers itself with an OAuth provider
    /// (`mcp.oauth_client_name`). Per-server `auth.clientName` overrides it.
    pub oauth_client_name: Option<String>,

    /// Risk for Tact's own resource *listings* — `list_mcp_resources` and
    /// `list_mcp_resource_templates` (`mcp.resource_list_risk`).
    ///
    /// These tools belong to Tact rather than to a server, which is why an
    /// entry's `tools.<name>.risk` cannot address them and they need a key of
    /// their own. Same vocabulary as there: `read` | `write` | `high`, default
    /// `high`.
    pub resource_list_risk: Option<String>,

    /// Risk for `read_mcp_resource` (`mcp.resource_read_risk`).
    ///
    /// Separate from the listing key because the two acts are not the same: a
    /// listing returns metadata, a read returns third-party content fetched over
    /// the network.
    pub resource_read_risk: Option<String>,

    /// Risk for `list_mcp_prompts` (`mcp.prompt_list_risk`).
    ///
    /// The prompt tools belong to Tact for the same reason the resource tools
    /// do, so they need their own keys too.
    pub prompt_list_risk: Option<String>,

    /// Risk for `get_mcp_prompt` (`mcp.prompt_get_risk`).
    ///
    /// Separate from the listing key for the resource pair's reason: a listing
    /// returns metadata, a get returns server-authored content.
    pub prompt_get_risk: Option<String>,
}

// ---------------------------------------------------------------------------
// Resolved runtime settings
// ---------------------------------------------------------------------------

/// Resolved `[mcp]` settings.
#[derive(Debug, Clone)]
pub struct McpSettings {
    /// Value sent as `client_name` during OAuth dynamic client registration.
    ///
    /// Some providers gate registration on this *exact string* rather than
    /// verifying the client: Figma's registration endpoint answers `200` for
    /// `"Codex"` and `403` for `"Tact"` with an otherwise identical request.
    /// The default is therefore `"Codex"`, which is what makes OAuth work
    /// against providers that only admit clients they already know.
    ///
    /// Be aware of what that means in practice: the provider, and the consent
    /// screen shown to the user, will say "Codex" rather than "Tact". Set
    /// `mcp.oauth_client_name = "Tact"` to identify honestly and accept that
    /// allowlisting providers will refuse registration.
    pub oauth_client_name: String,

    /// Risk for Tact's resource listings; `None` keeps `CapabilityRisk::High`.
    pub resource_list_risk: Option<CapabilityRisk>,

    /// Risk for `read_mcp_resource`; `None` keeps `CapabilityRisk::High`.
    pub resource_read_risk: Option<CapabilityRisk>,

    /// Risk for Tact's prompt listings; `None` keeps `CapabilityRisk::High`.
    pub prompt_list_risk: Option<CapabilityRisk>,

    /// Risk for `get_mcp_prompt`; `None` keeps `CapabilityRisk::High`.
    pub prompt_get_risk: Option<CapabilityRisk>,
}

impl McpSettings {
    /// Default registration name — see [`McpSettings::oauth_client_name`].
    pub const DEFAULT_OAUTH_CLIENT_NAME: &'static str = "Codex";
    /// Honest self-identification, for users who prefer it.
    pub const TACT_OAUTH_CLIENT_NAME: &'static str = "Tact";
}

impl Default for McpSettings {
    fn default() -> Self {
        // Not the derived default: an empty `client_name` is rejected by every
        // provider, so the type's fallback must be the real default.
        Self {
            oauth_client_name: Self::DEFAULT_OAUTH_CLIENT_NAME.to_string(),
            resource_list_risk: None,
            resource_read_risk: None,
            prompt_list_risk: None,
            prompt_get_risk: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LlmSettings {
    pub provider: ProviderKind,
    pub protocol: OpenAiProtocol,
    pub reasoning_effort: Option<OpenAiReasoningEffort>,
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    /// Candidate models for the `/model` TUI picker.
    pub models: Vec<String>,
    /// Per-model thinking parameter options (TOML merged over built-ins).
    /// Used by the `/model` second step to limit selectable tiers.
    pub model_profiles: HashMap<String, ModelProfileToml>,
    /// Resolved OpenAI Responses `context_management.compact_threshold`
    /// (tokens). `Some` only for `protocol = "responses"`: either the
    /// configured `responses_compact_threshold` (validated against
    /// `max_tokens` + 10% headroom) or derived from
    /// `model_context_window`, `max_tokens`, and headroom. `None` for
    /// non-Responses providers and when the model context window is zero.
    pub responses_compact_threshold: Option<u32>,
}

impl LlmSettings {
    pub fn provider_info(&self) -> ProviderInfo {
        ProviderInfo {
            api_key: self.api_key.clone(),
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            provider: self.provider.clone(),
            protocol: self.protocol,
            responses_compact_threshold: self.responses_compact_threshold,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AgentSettings {
    /// Model id for this agent's requests (per-agent, not global).
    /// Snapshot at resolve; `/model` picks update it at runtime via `SetModel`.
    pub model: String,
    /// Explicit reasoning effort for this agent session (openai / deepseek / kimi k3).
    /// None = not configured (wire omits effort). NOT shared with subagents.
    pub reasoning_effort: Option<OpenAiReasoningEffort>,
    pub max_tokens: u32,
    pub thinking_budget: usize,
    pub model_context_window: usize,
    pub notifications_enabled: bool,
    pub snapshot_max_items: usize,
    pub micro_compact_enabled: bool,
    /// Whether Tact's persistent memory is active (prompt + `save_memory`).
    pub memory_enabled: bool,
    /// Whether the host publishes next-prompt suggestions after a turn.
    pub prompt_suggestions: bool,
    /// How those suggestions are produced.
    pub prompt_suggestions_mode: PromptSuggestionMode,
    /// Request bodies kept per session in `token_usages` (see
    /// [`AgentTomlConfig::max_token_usage_bodies`]).
    pub max_token_usage_bodies: usize,
    pub skill_body_auto_inject: bool,
    /// Extra skill roots from `[agent].skill_dirs` (unresolved path strings).
    pub skill_dirs: Vec<String>,
    /// Cap on each catalog description, in characters (`0` = uncapped).
    pub skill_description_cap: usize,
    /// Registry names kept out of the catalog (still loadable by name).
    pub skill_disable: Vec<String>,
    pub instruction_sources: crate::config::InstructionSources,
    /// `[agent].auto_memory_directory` verbatim, or `None` to derive the
    /// per-repository directory. Kept unresolved so path expansion stays at
    /// the point of use, where the workdir is known.
    pub auto_memory_directory: Option<String>,
    /// Optional subagent provider/model configuration.
    pub subagent: Option<SubagentSettings>,
}

impl AgentSettings {
    /// Built-in default for the opt-in Tier-2 micro-compaction pass.
    ///
    /// Off since 2026-07-24 (`5cb59451`): the stub pass invalidates the prompt
    /// prefix cache on providers with automatic prefix caching, and `read_file`
    /// returns bounded pages of its own, so it cost more than it saved.
    ///
    /// Defined here rather than written as a literal at each site, because a
    /// surface that *displays* this setting has to agree with the resolver that
    /// *runs* it. They disagreed once: the desktop view defaulted the unset
    /// field to `true` while this resolver defaulted it to `false`, so a fresh
    /// install offered a switch that read "on" and did nothing.
    pub const DEFAULT_MICRO_COMPACT_ENABLED: bool = false;
    /// Built-in default for next-prompt suggestions.
    pub const DEFAULT_PROMPT_SUGGESTIONS: bool = true;
}

#[derive(Debug, Clone)]
pub struct SubagentSettings {
    /// The resolved provider configuration for subagents (static identity).
    pub provider: ProviderInfo,
    /// Max output tokens.
    pub max_tokens: u32,
    /// The raw `[agent.subagent].max_tokens` / referenced-entry budget, if the
    /// user set one. Kept so a runtime `/model-subagent` switch re-resolves the
    /// budget like startup: an inherited one is recomputed (and clamped into
    /// the new window), an explicit one that no longer fits is refused rather
    /// than silently changed.
    pub max_tokens_override: Option<u32>,
    /// Thinking budget (0 = off).
    pub thinking_budget: usize,
    /// Explicit reasoning effort for subagent requests (openai / deepseek / kimi k3).
    pub reasoning_effort: Option<OpenAiReasoningEffort>,
    /// Context window of THIS agent's model, resolved from the subagent's own
    /// model rather than inherited from the main agent. Auto-compaction and the
    /// tool card's `ctx` meter both read it.
    pub model_context_window: usize,
    /// The raw `[agent.subagent].model_context_window` override, if the user
    /// set one. Kept so a runtime `/model-subagent` switch re-resolves the
    /// window with the SAME priority as startup (`override` > the new model's
    /// mapping > the main agent's window) instead of dropping the pin.
    /// `Some(0)` is an explicit "unknown window", not "unset".
    pub model_context_window_override: Option<usize>,
    /// The raw provider-entry `responses_compact_threshold`, if set. Kept so a
    /// runtime `/model-subagent` switch re-derives or re-validates the
    /// threshold against the new window + budget instead of keeping a number
    /// measured for the old model.
    pub responses_compact_threshold_override: Option<u32>,
    /// Candidate model ids for the /model-subagent picker.
    pub models: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct VisionImageSettings {
    pub compress: bool,
    pub max_edge: u32,
    pub jpeg_quality: u8,
}

impl VisionImageSettings {
    pub const DEFAULT_COMPRESS: bool = true;
    pub const DEFAULT_MAX_EDGE: u32 = 1280;
    pub const DEFAULT_JPEG_QUALITY: u8 = 80;
}

#[derive(Debug, Clone)]
pub struct UiSettings {
    pub theme: String,
    pub language: String,
    pub vision_image: VisionImageSettings,
    /// Whether the TUI renders hook-injected content (progress lines and the
    /// context block). Display only — see `UiTomlConfig::hook_output`.
    pub hook_output: bool,
    /// Whether mid-turn assistant narration folds into the activity region.
    /// See `UiTomlConfig::fold_commentary`.
    pub fold_commentary: bool,
    /// Busy-time Enter behavior. See `UiTomlConfig::prompt_queue`.
    pub prompt_queue: PromptQueueMode,
}

impl UiSettings {
    pub const DEFAULT_HOOK_OUTPUT: bool = true;
    pub const DEFAULT_FOLD_COMMENTARY: bool = true;
    pub const DEFAULT_PROMPT_QUEUE: PromptQueueMode = PromptQueueMode::Follow;
}

#[derive(Debug, Clone)]
pub struct ToolSettings {
    pub bash_timeout_secs: u64,
    pub bash_nice: i32,
    /// Whether to pipe bash outputs through `rtk pipe` (opt-in, default false).
    pub rtk_filter: bool,
    /// Whether the `bash` sandbox is requested (opt-in, default `false`).
    ///
    /// This is the *requested* value: whether a sandbox is actually active is
    /// decided at startup by `crate::sandbox::resolve`, which picks the
    /// platform's implementation and may degrade to unsandboxed, reporting why.
    pub sandbox: bool,
}

impl ToolSettings {
    pub const DEFAULT_BASH_TIMEOUT_SECS: u64 = 1_800;
    pub const DEFAULT_BASH_NICE: i32 = 10;
}

#[derive(Debug, Clone)]
pub struct VoiceSettings {
    pub enabled: bool,
    pub provider: VoiceProvider,
    pub api_key: Option<String>,
    pub base_url: String,
    pub model: String,
    pub language: Option<String>,
    pub max_duration_secs: u64,
    /// Keyboard shortcut to start/stop voice recording, e.g. "ctrl+g".
    pub voice_keybind: Option<String>,
}

impl VoiceSettings {
    pub const DEFAULT_BASE_URL: &'static str = "https://api.openai.com/v1";
    pub const DEFAULT_WHISPER_CPP_BASE_URL: &'static str = "http://127.0.0.1:8080";
    pub const DEFAULT_GOOGLE_BASE_URL: &'static str = "https://speech.googleapis.com/v1";
    pub const DEFAULT_MODEL: &'static str = "gpt-4o-mini-transcribe";
    pub const DEFAULT_GOOGLE_MODEL: &'static str = "latest_short";
    pub const DEFAULT_LANGUAGE: &'static str = "zh";
    pub const DEFAULT_MAX_DURATION_SECS: u64 = 300;
    pub const DEFAULT_GOOGLE_MAX_DURATION_SECS: u64 = 60;

    /// Disabled voice settings used when voice is not configured or invalid.
    pub fn disabled_defaults() -> Self {
        Self {
            enabled: false,
            provider: VoiceProvider::default(),
            api_key: None,
            base_url: Self::DEFAULT_BASE_URL.to_string(),
            model: Self::DEFAULT_MODEL.to_string(),
            language: Some(Self::DEFAULT_LANGUAGE.to_string()),
            max_duration_secs: Self::DEFAULT_MAX_DURATION_SECS,
            voice_keybind: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedConfig {
    pub llm: LlmSettings,
    pub agent: AgentSettings,
    pub ui: UiSettings,
    pub tools: ToolSettings,
    pub voice: VoiceSettings,
    pub mcp: McpSettings,
    pub goal: GoalSettings,
    pub permission_mode: PermissionMode,
    pub tokio_console: bool,
    /// Path of the TOML file loaded at startup (for optional `/model` persist).
    pub config_path: Option<std::path::PathBuf>,
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_minimal_config() {
        let toml_str = r#"
[llm]
provider = "anthropic"
"#;
        let cfg: TactTomlConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(cfg.llm.provider.as_deref(), Some("anthropic"));
        assert!(cfg.llm.providers.is_empty());
        assert_eq!(cfg.permission.mode, Some(PermissionMode::Default));
    }

    #[test]
    fn parse_full_config() {
        let toml_str = r#"
[llm]
provider = "openai"
thinking_budget = 64000

[llm.providers.openai]
model = "gpt-4o"
api_key = "sk-test"
base_url = "https://proxy.example.com/v1"

[permission]
mode = "auto"

[agent]
model_context_window = 500000
snapshot_max_items = 120
micro_compact_enabled = false
memory_enabled = false
max_token_usage_bodies = 3

[ui]
theme = "nord"
prompt_queue = "steer"
vision_image.compress = false
vision_image.max_edge = 1024
vision_image.jpeg_quality = 75
"#;
        let cfg: TactTomlConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(cfg.llm.provider.as_deref(), Some("openai"));
        // Removed key: a normal config leaves it unset (see
        // `parse_removed_llm_max_tokens_is_captured` for the guard case).
        assert_eq!(cfg.llm.max_tokens, None);
        assert_eq!(cfg.llm.thinking_budget, Some(64000));
        let openai = cfg.llm.providers.get("openai").unwrap();
        assert_eq!(openai.model.as_deref(), Some("gpt-4o"));
        assert_eq!(openai.api_key.as_deref(), Some("sk-test"));
        assert!(openai.base_url.is_some());
        assert!(openai.models.is_empty());
        assert_eq!(cfg.permission.mode, Some(PermissionMode::Auto));
        assert_eq!(cfg.agent.model_context_window, Some(500000));
        assert_eq!(cfg.agent.snapshot_max_items, Some(120));
        assert_eq!(cfg.agent.micro_compact_enabled, Some(false));
        assert_eq!(cfg.agent.memory_enabled, Some(false));
        assert_eq!(cfg.agent.max_token_usage_bodies, Some(3));
        assert_eq!(cfg.ui.theme.as_deref(), Some("nord"));
        assert_eq!(cfg.ui.prompt_queue, Some(PromptQueueMode::Steer));
        assert_eq!(cfg.ui.vision_image.compress, Some(false));
        assert_eq!(cfg.ui.vision_image.max_edge, Some(1024));
        assert_eq!(cfg.ui.vision_image.jpeg_quality, Some(75));
    }

    /// The removed key must stay in the schema, otherwise serde would drop it
    /// and `resolve_config` could not raise the "was removed" error.
    #[test]
    fn parse_removed_llm_max_tokens_is_captured() {
        let toml_str = r#"
[llm]
provider = "openai"
max_tokens = 16000
"#;
        let cfg: TactTomlConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(cfg.llm.max_tokens, Some(16000));
    }

    #[test]
    fn parse_provider_models_list() {
        let toml_str = r#"
[llm]
provider = "kimi"

[llm.providers.kimi]
api_key = "sk-test"
model = "kimi-k2.5"
models = ["kimi-k2.5", "kimi-for-coding"]
"#;
        let cfg: TactTomlConfig = toml::from_str(toml_str).unwrap();
        let kimi = cfg.llm.providers.get("kimi").unwrap();
        assert_eq!(
            kimi.models,
            vec!["kimi-k2.5".to_string(), "kimi-for-coding".to_string()]
        );
    }

    #[test]
    fn parse_responses_compact_threshold() {
        let toml_str = r#"
[llm]
provider = "openai"

[llm.providers.openai]
api_key = "sk-test"
model = "gpt-5"
protocol = "responses"
responses_compact_threshold = 160000
"#;
        let cfg: TactTomlConfig = toml::from_str(toml_str).unwrap();
        let openai = cfg.llm.providers.get("openai").unwrap();
        assert_eq!(openai.responses_compact_threshold, Some(160_000));

        // Absent key resolves to None, not a deserialization error.
        let absent: TactTomlConfig = toml::from_str(
            r#"
[llm]
provider = "openai"

[llm.providers.openai]
api_key = "sk-test"
model = "gpt-5"
protocol = "responses"
"#,
        )
        .unwrap();
        let openai = absent.llm.providers.get("openai").unwrap();
        assert_eq!(openai.responses_compact_threshold, None);
    }

    #[test]
    fn parse_google_voice_config() {
        let cfg: TactTomlConfig = toml::from_str(
            r#"
[llm]
provider = "openai"
[llm.providers.openai]
api_key = "sk-test"
model = "gpt-4o"
[voice]
provider = "google"
"#,
        )
        .unwrap();
        assert_eq!(cfg.voice.provider, Some(VoiceProvider::Google));
    }

    #[test]
    fn parse_voice_config_and_defaults() {
        let cfg: TactTomlConfig = toml::from_str(
            r#"
[llm]
provider = "openai"
[llm.providers.openai]
api_key = "sk-test"
model = "gpt-4o"
[voice]
enabled = true
api_key = "voice-test"
base_url = "http://localhost:1234/v1"
model = "gpt-4o-mini-transcribe"
language = "zh"
max_duration_secs = 45
"#,
        )
        .unwrap();
        assert_eq!(cfg.voice.enabled, Some(true));
        assert_eq!(cfg.voice.max_duration_secs, Some(45));
    }

    #[test]
    fn provider_info_carries_responses_compact_threshold() {
        let settings = LlmSettings {
            provider: ProviderKind::OpenAi,
            protocol: tact_llm::OpenAiProtocol::Responses,
            reasoning_effort: None,
            api_key: "sk-test".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-5".to_string(),
            models: Vec::new(),
            model_profiles: Default::default(),
            responses_compact_threshold: Some(160_000),
        };

        let info = settings.provider_info();
        assert_eq!(info.responses_compact_threshold, Some(160_000));

        let settings_without = LlmSettings {
            responses_compact_threshold: None,
            ..settings
        };
        assert_eq!(
            settings_without.provider_info().responses_compact_threshold,
            None
        );
    }
}
