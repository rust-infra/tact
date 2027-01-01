//! Configuration management for tact.
//!
//! Merges configuration from two sources (priority: high to low):
//! 1. CLI arguments
//! 2. TOML config file (`.tact/config.toml`, `config.toml`, or `--config`)
//!
//! Resolved settings are stored in a process-global [`ResolvedConfig`] via
//! [`install`] and accessed through [`settings`].

mod cli;
mod instruction_sources;
mod load;
mod persist;
pub(crate) mod resolve;
mod types;

use std::sync::{LazyLock, RwLock};

use clap::Parser;
pub use cli::{
    CliArgs, CliCommand, HooksSubcommand, MarketplaceSubcommand, McpSubcommand, PluginSubcommand,
};
pub use instruction_sources::{InstructionSource, InstructionSources};
pub use types::{
    AgentSettings, AgentTomlConfig, GoalSettings, GoalTomlConfig, LlmSettings, LlmTomlConfig,
    McpSettings, McpTomlConfig, ModelProfileToml, PermissionTomlConfig, PromptQueueMode,
    PromptSuggestionMode, ResolvedConfig, SubagentSettings, SubagentTomlConfig, TactTomlConfig,
    ToolSettings, ToolsTomlConfig, UiSettings, UiTomlConfig, VisionImageSettings,
    VisionImageTomlConfig, VoiceProvider, VoiceSettings, VoiceTomlConfig,
};

use crate::utils::RwLockExt;
use tact_llm::OpenAiReasoningEffort;

static SETTINGS: RwLock<Option<types::ResolvedConfig>> = RwLock::new(None);

/// Built-in model → thinking parameter defaults (fallback when TOML has no
/// entry for a model). TOML `[llm.model_profiles]` entries override these
/// per model / per field (non-empty field wins).
///
/// Tiers follow the official docs:
/// - openai (developers.openai.com/api/docs/guides/reasoning): gpt-5.6 系列,
///   default medium, model-dependent subsets.
/// - deepseek (api-docs.deepseek.com/guides/thinking_mode): one family table for
///   every id — `low`/`high`/`max` are the meaningful tiers (`none` disables
///   thinking; `minimal`→`low` and `medium`/`xhigh`→`high` are compatibility
///   folds), default `high`. The API reference lists `deepseek-flash` and
///   `deepseek-v4-pro`, so both use that set here; a proxy may serve other ids
///   of the same family (`deepseek-v4-flash`, dot-versioned variants).
/// - kimi (www.kimi.com/code/docs/kimi-code/models.html): k3/k3-256k low/high/max;
///   coding 系 Thinking:ON fixed (budget tiers kept for the picker UI only).
static BUILTIN_MODEL_PROFILES: LazyLock<std::collections::HashMap<String, ModelProfileToml>> =
    LazyLock::new(|| {
        use OpenAiReasoningEffort as E;
        let mut m = std::collections::HashMap::new();
        m.insert(
            "gpt-5.6".into(),
            ModelProfileToml {
                thinking_budgets: vec![],
                reasoning_efforts: vec![E::Low, E::Medium, E::High],
                supports_vision: None,
            },
        );
        m.insert(
            "gpt-5.6-luna".into(),
            ModelProfileToml {
                thinking_budgets: vec![],
                reasoning_efforts: vec![E::Minimal, E::Low, E::Medium, E::High, E::Xhigh, E::Max],
                supports_vision: None,
            },
        );
        m.insert(
            "gpt-5.6-terra".into(),
            ModelProfileToml {
                thinking_budgets: vec![],
                reasoning_efforts: vec![E::Low, E::Medium],
                supports_vision: None,
            },
        );
        m.insert(
            "gpt-5.6-sol".into(),
            ModelProfileToml {
                thinking_budgets: vec![],
                reasoning_efforts: vec![E::Medium, E::High, E::Max],
                supports_vision: None,
            },
        );
        m.insert(
            "gpt-4o".into(),
            ModelProfileToml {
                thinking_budgets: vec![],
                reasoning_efforts: vec![E::Low, E::Medium, E::High],
                supports_vision: None,
            },
        );
        m.insert(
            "deepseek-flash".into(),
            ModelProfileToml {
                thinking_budgets: vec![],
                reasoning_efforts: vec![E::Low, E::High, E::Max],
                supports_vision: None,
            },
        );
        m.insert(
            "deepseek-v4-flash".into(),
            ModelProfileToml {
                thinking_budgets: vec![],
                reasoning_efforts: vec![E::Low, E::High, E::Max],
                supports_vision: None,
            },
        );
        m.insert(
            "deepseek-v4-pro".into(),
            ModelProfileToml {
                thinking_budgets: vec![],
                reasoning_efforts: vec![E::Low, E::High, E::Max],
                supports_vision: None,
            },
        );
        // Legacy reasoning id, kept for older configs. It is not among the ids
        // the current API reference lists (`deepseek-flash`, `deepseek-v4-pro`),
        // so its tiers keep the narrower historical set instead of being
        // widened without evidence.
        m.insert(
            "deepseek-reasoner".into(),
            ModelProfileToml {
                thinking_budgets: vec![],
                reasoning_efforts: vec![E::High, E::Max],
                supports_vision: None,
            },
        );
        m.insert(
            "k3".into(),
            ModelProfileToml {
                thinking_budgets: vec![],
                reasoning_efforts: vec![E::Low, E::High, E::Max],
                supports_vision: None,
            },
        );
        m.insert(
            "k3-256k".into(),
            ModelProfileToml {
                thinking_budgets: vec![],
                reasoning_efforts: vec![E::Low, E::High, E::Max],
                supports_vision: None,
            },
        );
        m.insert(
            "claude-sonnet-4-20250514".into(),
            ModelProfileToml {
                thinking_budgets: vec![0, 8_000, 32_000],
                reasoning_efforts: vec![],
                supports_vision: None,
            },
        );
        m.insert(
            "kimi-for-coding".into(),
            ModelProfileToml {
                thinking_budgets: vec![0, 8_000, 32_000],
                reasoning_efforts: vec![],
                supports_vision: None,
            },
        );
        m.insert(
            "kimi-for-coding-highspeed".into(),
            ModelProfileToml {
                thinking_budgets: vec![0, 8_000, 32_000],
                reasoning_efforts: vec![],
                supports_vision: None,
            },
        );
        m
    });

/// Return a copy of the built-in model profiles (fallback base for TOML merge).
pub fn builtin_model_profiles() -> std::collections::HashMap<String, ModelProfileToml> {
    BUILTIN_MODEL_PROFILES.clone()
}

/// Install resolved settings for the process. Must be called once at startup.
pub fn install(config: types::ResolvedConfig) {
    tact_llm::init_provider(config.llm.provider_info());
    let mut guard = SETTINGS.write_recover();
    assert!(
        guard.is_none(),
        "tact config must be installed exactly once"
    );
    *guard = Some(config);
}

/// Install non-LLM settings for commands that never call the model (e.g. `--list-sessions`).
pub fn install_without_llm(config: types::ResolvedConfig) {
    let mut guard = SETTINGS.write_recover();
    assert!(
        guard.is_none(),
        "tact config must be installed exactly once"
    );
    *guard = Some(config);
}

/// Access the installed runtime settings.
pub fn settings() -> types::ResolvedConfig {
    SETTINGS
        .read_recover()
        .as_ref()
        .expect("tact config not installed; call tact::config::init() first")
        .clone()
}

/// Install or replace the runtime settings.
///
/// This is only available under the `test-support` feature. It allows tests to
/// use different configurations within the same process for code paths that still
/// read global settings (UI, permissions, tools). Agent-loop settings are snapshotted
/// on each [`crate::Agent`] via [`crate::Agent::with_agent_settings`]; parallel tests
/// must pass per-agent settings rather than relying on this alone.
#[cfg(feature = "test-support")]
pub fn install_or_override(config: types::ResolvedConfig) {
    tact_llm::init_provider(config.llm.provider_info());
    let mut guard = SETTINGS.write_recover();
    *guard = Some(config);
}

/// Access installed settings if present (TUI unit tests may run without `install`).
pub fn try_settings() -> Option<types::ResolvedConfig> {
    SETTINGS.read().ok()?.as_ref().cloned()
}

/// The image-input gate for the current model.
///
/// A per-model `[llm.model_profiles."<id>"].supports_vision` wins; otherwise the
/// endpoint heuristic in [`tact_llm::supports_vision`] applies. This is the
/// gate the product uses (`read_image` and the image-attachment check in the UI
/// driver); [`tact_llm::supports_vision`] alone is only the heuristic.
///
/// The override exists because the heuristic keys off the model id: an
/// OpenAI-compatible proxy entry can serve a mixed pool, where one `deepseek-*`
/// id accepts `image_url` parts and another rejects them with a 400.
pub fn supports_vision() -> bool {
    try_settings()
        .and_then(|cfg| vision_override(&cfg.llm.model_profiles, &cfg.llm.model))
        .unwrap_or_else(tact_llm::supports_vision)
}

/// Per-model override lookup: exact model id match, `None` = no override.
fn vision_override(
    profiles: &std::collections::HashMap<String, types::ModelProfileToml>,
    model: &str,
) -> Option<bool> {
    profiles
        .get(model)
        .and_then(|profile| profile.supports_vision)
}

/// Update the in-memory active model (keeps status/help in sync; the running
/// agent is updated via `UserCommand::SetModel`).
pub fn update_llm_model(model: String) {
    let mut guard = SETTINGS.write_recover();
    if let Some(cfg) = guard.as_mut() {
        cfg.llm.model = model.clone();
        cfg.agent.model = model;
        // Refresh the process-global provider snapshot so tool gates that read
        // `tact_llm::supports_vision()` (e.g. `read_image`) see the new model
        // instead of the launch-time one. `/model` otherwise only mutates the
        // in-memory config, leaving the static provider stale.
        tact_llm::update_provider_info(cfg.llm.provider_info());
    }
}

/// Resolve the provider snapshot a `/model` switch would publish, without
/// mutating global config or provider state.
pub fn preview_llm_provider_info(model: &str) -> Option<tact_llm::ProviderInfo> {
    let mut cfg = try_settings()?;
    cfg.llm.model = model.to_string();
    cfg.agent.model = model.to_string();
    Some(cfg.llm.provider_info())
}

/// Update the in-memory active model and reasoning effort for this session.
///
/// Mirrors [`update_llm_model_and_thinking_budget`] for effort-semantic
/// providers: both fields must move together so the running agent, status bar,
/// and config-level `agent.reasoning_effort` stay consistent. Effort and budget
/// semantics are mutually exclusive, so picking an effort clears any stale
/// `thinking_budget` (otherwise the bottom bar would show `think high(32K)`
/// with a meaningless budget for an effort-semantic model).
pub fn update_llm_model_and_reasoning_effort(model: String, effort: Option<OpenAiReasoningEffort>) {
    let mut guard = SETTINGS.write_recover();
    if let Some(cfg) = guard.as_mut() {
        cfg.llm.model = model.clone();
        cfg.agent.model = model;
        cfg.agent.reasoning_effort = effort;
        cfg.agent.thinking_budget = 0;
        tact_llm::update_provider_info(cfg.llm.provider_info());
    }
}

/// Update the in-memory active model and thinking budget for this session.
///
/// When `thinking_budget` is active and not strictly smaller than `max_tokens`,
/// expands `max_tokens` to `budget + 1` so the session settings match the agent
/// auto-expand rule used by [`crate::agent::Agent::set_thinking_budget`].
/// Budget and effort semantics are mutually exclusive, so setting a budget
/// clears any stale `reasoning_effort`.
pub fn update_llm_model_and_thinking_budget(model: String, thinking_budget: usize) {
    let mut guard = SETTINGS.write_recover();
    if let Some(cfg) = guard.as_mut() {
        cfg.llm.model = model.clone();
        cfg.agent.model = model;
        cfg.agent.thinking_budget = thinking_budget;
        cfg.agent.reasoning_effort = None;
        if thinking_budget > 0 && (cfg.agent.max_tokens as usize) <= thinking_budget {
            cfg.agent.max_tokens = u32::try_from(thinking_budget)
                .unwrap_or(u32::MAX)
                .saturating_add(1);
        }
        tact_llm::update_provider_info(cfg.llm.provider_info());
    }
}

/// Update the in-memory subagent model and thinking budget.
///
/// The context window, budget and Responses compaction threshold are
/// re-resolved with the same rules as startup. On error (an explicit setting no
/// longer fits the new model's window) nothing is applied and the caller can
/// report it.
pub fn update_subagent_model(model: String, thinking_budget: usize) -> anyhow::Result<()> {
    let mut guard = SETTINGS.write_recover();
    if let Some(cfg) = guard.as_mut() {
        resolve::apply_subagent_model_switch(&mut cfg.agent, model, thinking_budget)?;
    }
    Ok(())
}

/// Update the in-memory subagent reasoning effort (session level).
pub fn update_subagent_reasoning_effort(effort: Option<OpenAiReasoningEffort>) {
    let mut guard = SETTINGS.write_recover();
    if let Some(cfg) = guard.as_mut()
        && let Some(sa) = cfg.agent.subagent.as_mut()
    {
        sa.reasoning_effort = effort;
        sa.thinking_budget = 0;
    }
}

/// Persist `ui.theme` to the loaded config file.
///
/// `theme` is the canonical name (`ThemeName::as_str`). Without a config file
/// the change stays session-only, which the caller reports as such — the same
/// contract as the `persist_*_model` helpers.
pub fn persist_theme(theme: &str) -> anyhow::Result<()> {
    let settings = settings();
    let path = settings
        .config_path
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no config file to update (session-only theme change)"))?;
    persist::update_ui_theme_in_toml(path, theme)
}

/// Persist `ui.language` to the loaded config file.
///
/// `language` is the canonical name (`Language::as_str`, e.g. `"en"` / `"zh"`).
/// Without a config file the choice stays session-only, reported as such by the
/// caller — the same contract as [`persist_theme`].
pub fn persist_language(language: &str) -> anyhow::Result<()> {
    let settings = settings();
    let path = settings.config_path.as_ref().ok_or_else(|| {
        anyhow::anyhow!("no config file to update (session-only language change)")
    })?;
    persist::update_ui_language_in_toml(path, language)
}

/// Persist `ui.hook_output` to the loaded config file.
///
/// Whether the TUI draws hook-injected content. Without a config file the
/// choice stays session-only, reported as such by the caller — the same
/// contract as [`persist_theme`].
pub fn persist_hook_output(enabled: bool) -> anyhow::Result<()> {
    let settings = settings();
    let path = settings.config_path.as_ref().ok_or_else(|| {
        anyhow::anyhow!("no config file to update (session-only hook output change)")
    })?;
    persist::update_ui_hook_output_in_toml(path, enabled)
}

/// Persist `ui.fold_commentary` to the loaded config file.
///
/// Whether mid-turn assistant narration folds into the activity region. Same
/// contract as [`persist_hook_output`]: no config file means session-only,
/// reported as such by the caller.
pub fn persist_fold_commentary(enabled: bool) -> anyhow::Result<()> {
    let settings = settings();
    let path = settings
        .config_path
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no config file to update (session-only fold change)"))?;
    persist::update_ui_fold_commentary_in_toml(path, enabled)
}

/// Persist `ui.prompt_queue` to the loaded config file.
///
/// `mode` is written as its canonical snake_case name (`"follow"` /
/// `"steer"`). Without a config file the choice stays session-only, reported
/// as such by the caller — the same contract as [`persist_theme`].
pub fn persist_prompt_queue(mode: PromptQueueMode) -> anyhow::Result<()> {
    let settings = settings();
    let path = settings.config_path.as_ref().ok_or_else(|| {
        anyhow::anyhow!("no config file to update (session-only prompt queue change)")
    })?;
    persist::update_ui_prompt_queue_in_toml(path, mode.as_str())
}

/// Persist `[agent].skill_disable` to the loaded config file.
///
/// `names` is the complete set the catalog excludes, not a delta: the writer
/// replaces the key, so a partial list would silently re-enable the rest.
/// Without a config file the change stays session-only, reported as such by the
/// caller — the same contract as [`persist_theme`].
pub fn persist_skill_disable(names: &[String]) -> anyhow::Result<()> {
    let settings = settings();
    let path = settings.config_path.as_ref().ok_or_else(|| {
        anyhow::anyhow!("no config file to update (session-only skill catalog change)")
    })?;
    persist::update_agent_skill_disable_in_toml(path, names)
}

/// Persist `model` under the active `[llm.providers.<name>]` in the loaded config file.
pub fn persist_active_provider_model(model: &str) -> anyhow::Result<()> {
    let settings = settings();
    let path = settings
        .config_path
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no config file to update (session-only model change)"))?;
    persist::update_provider_model_in_toml(path, settings.llm.provider.as_str(), model)
}

/// Persist model and thinking budget under the active provider in the loaded config.
pub fn persist_active_provider_model_and_thinking_budget(
    model: &str,
    thinking_budget: usize,
) -> anyhow::Result<()> {
    let settings = settings();
    let path = settings
        .config_path
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no config file to update (session-only model change)"))?;
    persist::update_provider_model_and_thinking_budget_in_toml(
        path,
        settings.llm.provider.as_str(),
        model,
        thinking_budget,
    )
}

/// Persist subagent model and thinking budget to the loaded config file.
pub fn persist_subagent_model(model: &str, thinking_budget: usize) -> anyhow::Result<()> {
    let settings = settings();
    let path = settings.config_path.as_ref().ok_or_else(|| {
        anyhow::anyhow!("no config file to update (session-only subagent model change)")
    })?;
    persist::update_subagent_model_in_toml(path, model, thinking_budget)
}

/// Persist model + reasoning effort under the active provider in the loaded config.
///
/// Effort-semantic flows (`/model` effort pick) write `reasoning_effort` instead
/// of `thinking_budget`; the model-level mapping (`[llm.model_profiles]`) stays
/// untouched (it is a static option list, not the current value).
pub fn persist_active_provider_model_and_reasoning_effort(
    model: &str,
    effort: &str,
) -> anyhow::Result<()> {
    let settings = settings();
    let path = settings
        .config_path
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no config file to update (session-only model change)"))?;
    persist::update_provider_model_and_reasoning_effort_in_toml(
        path,
        settings.llm.provider.as_str(),
        model,
        effort,
    )
}

/// Persist subagent model + reasoning effort to the loaded config file.
pub fn persist_subagent_model_and_reasoning_effort(
    model: &str,
    effort: &str,
) -> anyhow::Result<()> {
    let settings = settings();
    let path = settings.config_path.as_ref().ok_or_else(|| {
        anyhow::anyhow!("no config file to update (session-only subagent model change)")
    })?;
    persist::update_subagent_model_and_reasoning_effort_in_toml(path, model, effort)
}

/// Parse CLI args, load TOML config, merge with priority CLI > TOML, and install
/// the resolved settings for the process.
pub fn init_config() -> anyhow::Result<CliArgs> {
    let args = CliArgs::parse();
    init_from_args(&args)?;
    Ok(args)
}

/// Install config from options constructed by a non-CLI host.
///
/// This uses the same TOML loading and precedence rules as [`init_config`], but
/// never inspects process argv. Settings are process-global and install once.
pub fn init_from_args(args: &CliArgs) -> anyhow::Result<()> {
    let (toml_cfg, config_path) = load::load_toml_config(args.config.as_ref())?;

    if args.list_sessions
        || matches!(args.command, Some(CliCommand::Plugin { .. }))
        || matches!(args.command, Some(CliCommand::Mcp { .. }))
        || matches!(args.command, Some(CliCommand::Hooks { .. }))
        || matches!(args.command, Some(CliCommand::Upgrade { .. }))
    {
        install_without_llm(resolve::resolve_non_llm_settings(
            args,
            &toml_cfg,
            config_path,
        )?);
        return Ok(());
    }

    let resolved = resolve::resolve_config(args, &toml_cfg, config_path)?;
    install(resolved);
    Ok(())
}

/// Resolve the configuration these arguments describe, without installing it.
///
/// The eval harness's CLI runner spawns `tact-ui`, so it never sees the settings
/// the child resolves; it knows only the flags it passed. A run driven by
/// `--config` therefore recorded `model: null`, and [`crate::RunIdentity`] made
/// two such runs incomparable — the doc's advice was to check the config files
/// by hand.
///
/// This applies the *same* resolution the child will apply, read-only, so the
/// report can name the model and endpoint the run actually used. It does not
/// install anything: a library caller that already called [`init_from_args`]
/// keeps its global settings untouched.
///
/// The result is what the arguments *resolve to*, which is what `tact-ui` will
/// agree with unless it is a different build with different defaults. The
/// recorded value is therefore still "as resolved by this harness", and the
/// identity check stays the authority on whether two reports are comparable.
pub fn resolve_without_installing(args: &CliArgs) -> anyhow::Result<types::ResolvedConfig> {
    let (toml_cfg, config_path) = load::load_toml_config(args.config.as_ref())?;
    resolve::resolve_config(args, &toml_cfg, config_path)
}

/// Convenience: initialize config and return CLI args.
/// Call this at the very start of `main()`.
pub fn init() -> anyhow::Result<CliArgs> {
    init_config()
}

/// Test-only helpers for code that reads the process-wide settings.
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::Once;

    use tact_llm::{OpenAiProtocol, ProviderKind};

    static INSTALL: Once = Once::new();

    /// Installs a minimal resolved config once per process.
    ///
    /// [`super::settings`] panics without one and `Agent::new` reads it, so any
    /// test that builds an agent starts here. Shared rather than duplicated
    /// because several modules need it (`agent`, `plugin::hooks`, …).
    pub(crate) fn install_default() {
        INSTALL.call_once(|| {
            super::install(resolved_config());
        });
    }

    /// A minimal resolved config, for tests that need one without installing it
    /// into the process-global slot.
    ///
    /// Returned by value so a caller can tweak one field (for example
    /// `agent.auto_memory_directory`) without mutating the process-global
    /// settings that other tests are concurrently reading.
    pub(crate) fn resolved_config() -> super::types::ResolvedConfig {
        super::types::ResolvedConfig {
            llm: super::types::LlmSettings {
                provider: ProviderKind::OpenAi,
                protocol: OpenAiProtocol::default(),
                reasoning_effort: None,
                api_key: String::new(),
                base_url: String::new(),
                model: "mock-model".to_string(),
                models: Vec::new(),
                model_profiles: Default::default(),
                responses_compact_threshold: None,
            },
            agent: super::types::AgentSettings {
                model: "mock-model".to_string(),
                reasoning_effort: None,
                model_context_window: 500_000,
                max_tokens: 8192,
                thinking_budget: 0,
                snapshot_max_items: 120,
                notifications_enabled: false,
                max_token_usage_bodies: crate::store::session_store::MAX_TOKEN_USAGE_BODIES,
                micro_compact_enabled: true,
                memory_enabled: true,
                prompt_suggestions: true,
                prompt_suggestions_mode: Default::default(),
                skill_body_auto_inject: false,
                skill_dirs: Vec::new(),
                skill_description_cap: crate::skill::DEFAULT_SKILL_DESCRIPTION_CAP,
                skill_disable: Vec::new(),
                instruction_sources: super::InstructionSources::default(),
                auto_memory_directory: None,
                subagent: None,
            },
            ui: super::types::UiSettings {
                theme: "retro".to_string(),
                language: "en".to_string(),
                vision_image: super::types::VisionImageSettings {
                    compress: super::types::VisionImageSettings::DEFAULT_COMPRESS,
                    max_edge: super::types::VisionImageSettings::DEFAULT_MAX_EDGE,
                    jpeg_quality: super::types::VisionImageSettings::DEFAULT_JPEG_QUALITY,
                },
                hook_output: super::types::UiSettings::DEFAULT_HOOK_OUTPUT,
                fold_commentary: true,
                prompt_queue: super::types::UiSettings::DEFAULT_PROMPT_QUEUE,
            },
            tools: super::types::ToolSettings {
                bash_timeout_secs: super::types::ToolSettings::DEFAULT_BASH_TIMEOUT_SECS,
                bash_nice: super::types::ToolSettings::DEFAULT_BASH_NICE,
                rtk_filter: false,
                sandbox: false,
            },
            voice: super::types::VoiceSettings::disabled_defaults(),
            mcp: super::types::McpSettings::default(),
            goal: super::types::GoalSettings::default(),
            permission_mode: crate::permission::PermissionMode::Default,
            tokio_console: false,
            config_path: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::builtin_model_profiles;
    use super::types::ModelProfileToml;
    use super::vision_override;
    use tact_llm::OpenAiReasoningEffort as E;

    #[test]
    fn gpt_5_6_luna_exposes_all_reasoning_effort_tiers() {
        let profiles = builtin_model_profiles();
        let profile = profiles
            .get("gpt-5.6-luna")
            .expect("built-in gpt-5.6-luna profile");
        assert_eq!(
            profile.reasoning_efforts,
            vec![E::Minimal, E::Low, E::Medium, E::High, E::Xhigh, E::Max]
        );
    }

    #[test]
    fn deepseek_ids_share_the_official_tier_table() {
        let profiles = builtin_model_profiles();
        // The API reference lists `deepseek-flash` and `deepseek-v4-pro`; the
        // thinking-mode guide gives one table for the family (`none`/`low`/
        // `high`/`max`, default `high`), so every current id offers the same
        // three meaningful tiers. A narrower table here silently hides `low`.
        for id in ["deepseek-flash", "deepseek-v4-flash", "deepseek-v4-pro"] {
            let profile = profiles
                .get(id)
                .unwrap_or_else(|| panic!("built-in {id} profile"));
            assert_eq!(
                profile.reasoning_efforts,
                vec![E::Low, E::High, E::Max],
                "{id} must expose the documented DeepSeek tiers"
            );
        }
    }

    #[test]
    fn vision_override_lookup_is_exact_and_tri_state() {
        let mut profiles = std::collections::HashMap::new();
        profiles.insert(
            "deepseek-flash".to_string(),
            ModelProfileToml {
                supports_vision: Some(true),
                ..Default::default()
            },
        );
        profiles.insert(
            "deepseek-v4-flash".to_string(),
            ModelProfileToml {
                supports_vision: Some(false),
                ..Default::default()
            },
        );
        profiles.insert("gpt-5.6".to_string(), ModelProfileToml::default());

        // Exact id match only: siblings in a mixed pool keep their own value.
        assert_eq!(vision_override(&profiles, "deepseek-flash"), Some(true));
        assert_eq!(vision_override(&profiles, "deepseek-v4-flash"), Some(false));
        assert_eq!(vision_override(&profiles, "deepseek"), None);
        // A profile without the field means "no override", not "false".
        assert_eq!(vision_override(&profiles, "gpt-5.6"), None);
    }
}
