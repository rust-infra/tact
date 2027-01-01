//! Helpers for host and frontend integration tests (mock LLM + channel harness).

use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use tact::{
    Agent, AgentSystemPrompt,
    mcp::MCPToolRouter,
    permission::{PermissionManager, PermissionMode},
    store::{DynSessionStore, open_sqlite_session_store},
    tool::{test_support::test_context, toolset},
};
use tact_llm::{LlmProvider, MockClient, ProviderKind};
use tact_protocol::{AgentUpdate, UpdateSink};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

static WORKSPACE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_workspace_name(prefix: &str) -> String {
    let n = WORKSPACE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{n}")
}

pub(crate) fn default_test_config() -> tact::config::ResolvedConfig {
    tact::config::ResolvedConfig {
        llm: tact::config::LlmSettings {
            provider: ProviderKind::OpenAi,
            protocol: tact_llm::OpenAiProtocol::default(),
            reasoning_effort: None,
            api_key: String::new(),
            base_url: String::new(),
            model: "mock-model".to_string(),
            models: Vec::new(),
            model_profiles: Default::default(),
            responses_compact_threshold: None,
        },
        agent: tact::config::AgentSettings {
            model: "mock-model".to_string(),
            reasoning_effort: None,
            model_context_window: 500_000,
            max_tokens: 8192,
            thinking_budget: 0,
            snapshot_max_items: 80,
            notifications_enabled: false,
            max_token_usage_bodies: tact::store::session_store::MAX_TOKEN_USAGE_BODIES,
            micro_compact_enabled: true,
            memory_enabled: true,
            prompt_suggestions: true,
            // Deterministic and call-free: the product default is `model`,
            // which would add a scripted mock round-trip to every completed
            // turn. Tests that exercise model mode set it explicitly.
            prompt_suggestions_mode: tact::config::PromptSuggestionMode::Rules,
            skill_body_auto_inject: false,
            skill_dirs: Vec::new(),
            skill_description_cap: tact::skill::DEFAULT_SKILL_DESCRIPTION_CAP,
            skill_disable: Vec::new(),
            instruction_sources: tact::config::InstructionSources::default(),
            auto_memory_directory: None,
            subagent: None,
        },
        ui: tact::config::UiSettings {
            theme: "retro".to_string(),
            language: "en".to_string(),
            vision_image: tact::config::VisionImageSettings {
                compress: tact::config::VisionImageSettings::DEFAULT_COMPRESS,
                max_edge: tact::config::VisionImageSettings::DEFAULT_MAX_EDGE,
                jpeg_quality: tact::config::VisionImageSettings::DEFAULT_JPEG_QUALITY,
            },
            hook_output: tact::config::UiSettings::DEFAULT_HOOK_OUTPUT,
            fold_commentary: tact::config::UiSettings::DEFAULT_FOLD_COMMENTARY,
            prompt_queue: tact::config::UiSettings::DEFAULT_PROMPT_QUEUE,
        },
        tools: tact::config::ToolSettings {
            bash_timeout_secs: tact::config::ToolSettings::DEFAULT_BASH_TIMEOUT_SECS,
            bash_nice: tact::config::ToolSettings::DEFAULT_BASH_NICE,
            rtk_filter: false,
            sandbox: false,
        },
        voice: tact::config::VoiceSettings::disabled_defaults(),
        mcp: tact::config::McpSettings::default(),
        goal: tact::config::GoalSettings::default(),
        permission_mode: PermissionMode::Default,
        tokio_console: false,
        config_path: None,
    }
}

/// Install minimal `tact::config` settings required by non-agent code paths.
///
/// Safe to call multiple times in the same process; later calls override the
/// previous configuration. Agent-loop settings should be passed via
/// [`build_test_agent_with_config`] / [`Agent::with_agent_settings`].
pub fn install_test_config() {
    tact::config::install_or_override(default_test_config());
}

/// Install a custom test configuration.
///
/// Use this when a test needs non-default values (e.g. a tiny context limit to
/// force compaction).
pub fn install_test_config_with(config: tact::config::ResolvedConfig) {
    tact::config::install_or_override(config);
}

/// Build an agent wired to a mock LLM and optional UI update channel.
pub fn build_test_agent(
    mock: MockClient,
    ui_tx: Option<UnboundedSender<AgentUpdate>>,
) -> (Agent, std::path::PathBuf) {
    build_test_agent_with_mode(mock, ui_tx, PermissionMode::Auto)
}

/// Like [`build_test_agent`], but selects the permission mode (Plan / Auto / Default).
pub fn build_test_agent_with_mode(
    mock: MockClient,
    ui_tx: Option<UnboundedSender<AgentUpdate>>,
    permission_mode: PermissionMode,
) -> (Agent, std::path::PathBuf) {
    let config = default_test_config();
    build_test_agent_with_config(mock, ui_tx, permission_mode, &config)
}

/// Build an agent with an explicit configuration snapshot for the agent loop.
///
/// Installs `config` for global readers (UI/permissions) and attaches
/// `config.agent` to the returned agent so parallel tests do not race.
pub fn build_test_agent_with_config(
    mock: MockClient,
    ui_tx: Option<UnboundedSender<AgentUpdate>>,
    permission_mode: PermissionMode,
    config: &tact::config::ResolvedConfig,
) -> (Agent, std::path::PathBuf) {
    build_test_agent_with_provider(LlmProvider::Mock(mock), ui_tx, permission_mode, config)
}

/// Build an agent with an explicit LLM provider and configuration snapshot.
///
/// Installs `config` for global readers (UI/permissions) and attaches
/// `config.agent` to the returned agent so parallel tests do not race.
/// Used by driver tests that need a real protocol adapter (e.g. OpenAI
/// Responses) pointed at a local wiremock server.
pub fn build_test_agent_with_provider(
    client: LlmProvider,
    ui_tx: Option<UnboundedSender<AgentUpdate>>,
    permission_mode: PermissionMode,
    config: &tact::config::ResolvedConfig,
) -> (Agent, std::path::PathBuf) {
    tact::config::install_or_override(config.clone());
    let agent_settings = config.agent.clone();
    let context = test_context(&unique_workspace_name("tact-host-integration"));
    let work_dir = context.work_dir.clone();

    let mut tool_context = context;
    tool_context.events = UpdateSink::from_ui(ui_tx.clone());

    let mut agent = Agent::new(
        client,
        tool_context,
        toolset(),
        MCPToolRouter::new(),
        PermissionManager::try_new(permission_mode).expect("permission mode"),
        AgentSystemPrompt::Static("You are a test agent.".to_string()),
    )
    .with_agent_settings(agent_settings);
    if let Some(tx) = ui_tx {
        agent = agent.with_ui_channel(tx);
    }

    (agent, work_dir)
}

/// Build an agent wired to the OpenAI Responses protocol adapter pointed at
/// `base_url` (normally a local wiremock server).
pub fn build_responses_test_agent(
    base_url: &str,
    ui_tx: Option<UnboundedSender<AgentUpdate>>,
) -> (Agent, std::path::PathBuf) {
    let config = default_test_config();
    build_test_agent_with_provider(
        LlmProvider::OpenAiResponses(tact_llm::openai::responses::OpenAiResponsesAdapter::new(
            "test-key", base_url, None,
        )),
        ui_tx,
        PermissionMode::Auto,
        &config,
    )
}

/// Build an agent with a custom MCP router.
///
/// This is useful when integration tests need to exercise `mcp__` prefixed tools
/// without spawning real MCP server child processes.
pub fn build_test_agent_with_mcp(
    mock: MockClient,
    ui_tx: Option<UnboundedSender<AgentUpdate>>,
    permission_mode: PermissionMode,
    mcp_router: MCPToolRouter,
) -> (Agent, std::path::PathBuf) {
    let config = default_test_config();
    tact::config::install_or_override(config.clone());
    let agent_settings = config.agent.clone();
    let context = test_context(&unique_workspace_name("tact-host-mcp"));
    let work_dir = context.work_dir.clone();

    let mut tool_context = context;
    tool_context.events = UpdateSink::from_ui(ui_tx.clone());

    let mut agent = Agent::new(
        LlmProvider::Mock(mock),
        tool_context,
        toolset(),
        mcp_router,
        PermissionManager::try_new(permission_mode).expect("permission mode"),
        AgentSystemPrompt::Static("You are a test agent.".to_string()),
    )
    .with_agent_settings(agent_settings);
    if let Some(tx) = ui_tx {
        agent = agent.with_ui_channel(tx);
    }

    (agent, work_dir)
}

/// Like [`build_test_agent`], but attaches an in-memory SQLite session store.
pub async fn build_test_agent_with_session(
    mock: MockClient,
    ui_tx: Option<UnboundedSender<AgentUpdate>>,
) -> (Agent, PathBuf, DynSessionStore, String) {
    let config = default_test_config();
    tact::config::install_or_override(config.clone());
    let agent_settings = config.agent.clone();
    let context = test_context(&unique_workspace_name("tact-host-session"));
    let work_dir = context.work_dir.clone();
    let db_path = work_dir.join(".tact").join("tact.db");
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).expect("create session db dir");
    }
    let session_store = open_sqlite_session_store(&db_path)
        .await
        .expect("open test session store");
    let session_id = "integration-session".to_string();
    let root_dir = work_dir.display().to_string();
    session_store
        .ensure_session_row(&session_id, &root_dir, "")
        .await
        .expect("ensure session row");

    let mut tool_context = context;
    tool_context.events = UpdateSink::from_ui(ui_tx.clone());

    let mut agent = Agent::new(
        LlmProvider::Mock(mock),
        tool_context,
        toolset(),
        MCPToolRouter::new(),
        PermissionManager::try_new(PermissionMode::Auto).expect("auto permission mode"),
        AgentSystemPrompt::Static("You are a test agent.".to_string()),
    )
    .with_agent_settings(agent_settings)
    .with_session(session_id.clone(), session_store.clone());
    if let Some(tx) = ui_tx {
        agent = agent.with_ui_channel(tx);
    }

    (agent, work_dir, session_store, session_id)
}

/// `(sender, receiver)` pair for driving `run_command_loop` in tests.
pub fn user_command_channels() -> (
    UnboundedSender<tact_protocol::UserCommand>,
    UnboundedReceiver<tact_protocol::UserCommand>,
) {
    unbounded_channel()
}

/// Drain all pending updates from the agent channel (non-blocking after idle).
pub async fn collect_updates(rx: &mut UnboundedReceiver<AgentUpdate>) -> Vec<AgentUpdate> {
    let mut updates = Vec::new();
    while let Ok(update) = rx.try_recv() {
        updates.push(update);
    }
    updates
}

/// Drain updates until idle, waiting briefly for in-flight agent work.
pub async fn collect_updates_after(mut rx: UnboundedReceiver<AgentUpdate>) -> Vec<AgentUpdate> {
    let mut updates = Vec::new();
    loop {
        match tokio::time::timeout(std::time::Duration::from_millis(50), rx.recv()).await {
            Ok(Some(update)) => updates.push(update),
            Ok(None) => break,
            Err(_) => break,
        }
    }
    while let Ok(update) = rx.try_recv() {
        updates.push(update);
    }
    updates
}
