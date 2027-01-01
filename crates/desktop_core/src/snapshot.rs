use std::{path::PathBuf, sync::Arc};

use chrono::{DateTime, Utc};
use tact::store::ArchiveFilter;
use tact_catalog::{CatalogLocale, CommandId, CommandSearchHit};
use tact_host::ExtensionSnapshot;

use tact_protocol::SurfaceSnapshot;

use crate::{
    Appearance, BackgroundTaskView, DesktopTheme, FailureView, GateCard, GoalView, ProjectId,
    ReducedMotion, RowId, RowStatus, SessionEpoch, SessionSummaryView, SubagentView, TaskView,
    TranscriptView, UsageView,
};

pub type Revision = u64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectView {
    pub id: Option<ProjectId>,
    pub root: Option<PathBuf>,
    pub display_name: Arc<str>,
    /// Checked-out branch (or the short commit when detached), when the
    /// project is a git repository.
    pub branch: Option<Arc<str>>,
    /// Short hash of the commit HEAD points at, when the project is a git
    /// repository.
    pub head: Option<Arc<str>>,
    /// `owner/repo` from the origin remote, when the project is a clone.
    pub repository: Option<Arc<str>>,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionView {
    pub id: Option<SessionId>,
    pub epoch: SessionEpoch,
    pub title: Arc<str>,
    pub root_dir: Option<PathBuf>,
    pub phase: SessionPhase,
    pub locked: bool,
    pub updated_at: Option<DateTime<Utc>>,
}

impl Default for SessionView {
    fn default() -> Self {
        Self {
            id: None,
            epoch: SessionEpoch(0),
            title: Arc::from(""),
            root_dir: None,
            phase: SessionPhase::Empty,
            locked: false,
            updated_at: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionPhase {
    Empty,
    Opening,
    Starting,
    Ready,
    Running,
    Switching,
    Closing,
    Disconnected { reason: Arc<str> },
    Failed { reason: Arc<str> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionListState {
    pub project: Option<ProjectId>,
    pub filter: ArchiveFilter,
    pub query: String,
    pub items: Vec<SessionSummaryView>,
    pub selected: Option<SessionId>,
    pub loading: bool,
    pub error: Option<FailureView>,
}

impl Default for SessionListState {
    fn default() -> Self {
        Self {
            project: None,
            filter: ArchiveFilter::Active,
            query: String::new(),
            items: Vec::new(),
            selected: None,
            loading: false,
            error: None,
        }
    }
}

/// The most recent tool selected for the Run inspector.
///
/// The chip is a view onto a transcript [`ToolRow`](crate::ToolRow): the reducer
/// owns the lifecycle status, and the ids let activating the chip open the same
/// row the transcript renders. It survives a completed run and clears when the
/// next user prompt starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestToolView {
    /// Stable tool-call id from the protocol.
    pub tool_id: Arc<str>,
    /// Transcript rows the chip opens when activated.
    pub group: Option<RowId>,
    pub row: Option<RowId>,
    /// Short mono label: the tool name and its one-line argument summary.
    pub label: Arc<str>,
    /// Muted trailing detail, such as the finished call's duration.
    pub duration_ms: Option<u64>,
    pub status: RowStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeView {
    pub run_started_at: Option<DateTime<Utc>>,
    /// When the current turn started; the UI's elapsed clock counts this, not
    /// the whole session run.
    pub turn_started_at: Option<DateTime<Utc>>,
    pub current_phase: RunPhase,
    /// Compatibility label for consumers that only need the rendered name.
    pub latest_tool: Option<Arc<str>>,
    /// Structured chip state derived from the same transcript row as `latest_tool`.
    pub latest_tool_detail: Option<LatestToolView>,
    pub turns_taken: u32,
    pub model: Option<Arc<str>>,
    pub usage: UsageView,
    pub queue_paused: bool,
}

impl Default for RuntimeView {
    fn default() -> Self {
        Self {
            run_started_at: None,
            turn_started_at: None,
            current_phase: RunPhase::Idle,
            latest_tool: None,
            latest_tool_detail: None,
            turns_taken: 0,
            model: None,
            usage: UsageView::default(),
            queue_paused: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunPhase {
    #[default]
    Idle,
    Waiting,
    Thinking,
    Streaming,
    RunningTools,
    WaitingForGate,
    Cancelling,
    Complete,
    Failed,
}

impl RunPhase {
    /// Whether a turn currently occupies the session.
    ///
    /// `Complete` and `Failed` are how the *last* turn ended, not activity: the
    /// run is over and the next prompt may start at once. Callers that gate on
    /// "can a prompt be sent now" must ask this instead of comparing against
    /// `Idle`. A failed run leaves the phase at `Failed`, and no event moves it
    /// back to `Idle` short of a host `Ready` (a session restart), so an `Idle`
    /// comparison queues the next prompt after every failure and then refuses
    /// to flush that queue: the reader clicks Try again, sees `QUEUED 1`, and
    /// nothing is ever sent.
    pub fn is_live(self) -> bool {
        !matches!(self, Self::Idle | Self::Complete | Self::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerView {
    pub queue: Arc<[QueuedPromptView]>,
    pub model: Arc<str>,
    pub models: Arc<[Arc<str>]>,
    pub subagent_model: Arc<str>,
    pub subagent_models: Arc<[Arc<str>]>,
    pub effort: Option<Arc<str>>,
    pub permission_mode: crate::PermissionModeView,
    pub thinking_budget: Option<u32>,
    /// Recent submitted prompts for this session, newest first.
    pub history: Arc<[Arc<str>]>,
    /// The agent's predicted next prompts for this session.
    ///
    /// Session-scoped and ephemeral: every update replaces the list, an empty
    /// list withdraws it, and nothing is persisted or replayed on resume.
    pub suggestions: Arc<[Arc<str>]>,
    pub slash_catalog: Arc<CommandCatalogView>,
}

impl Default for ComposerView {
    fn default() -> Self {
        Self {
            queue: Arc::from([]),
            model: Arc::from(""),
            models: Arc::from([]),
            subagent_model: Arc::from(""),
            subagent_models: Arc::from([]),
            effort: None,
            permission_mode: crate::PermissionModeView::Default,
            thinking_budget: None,
            history: Arc::from([]),
            suggestions: Arc::from([]),
            slash_catalog: Arc::new(CommandCatalogView::default()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedPromptView {
    pub id: u64,
    pub text: Arc<str>,
    pub attachments: Arc<[PathBuf]>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandCatalogView {
    pub recent: Arc<[CommandId]>,
    pub items: Arc<[CommandSearchHit]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectorView {
    pub tab: InspectorTab,
    pub goals: Arc<[GoalView]>,
    pub tasks: Arc<[TaskView]>,
    pub subagents: Arc<[SubagentView]>,
    pub background: Arc<[BackgroundTaskView]>,
    pub context: UsageView,
}

impl Default for InspectorView {
    fn default() -> Self {
        Self {
            tab: InspectorTab::Run,
            goals: Arc::from([]),
            tasks: Arc::from([]),
            subagents: Arc::from([]),
            background: Arc::from([]),
            context: UsageView::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InspectorTab {
    #[default]
    Run,
    Goals,
    Subagents,
    Background,
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionsView {
    pub tab: ExtensionsTab,
    pub query: String,
    pub snapshot: ExtensionSnapshot,
}

impl Default for ExtensionsView {
    fn default() -> Self {
        Self {
            tab: ExtensionsTab::Mcp,
            query: String::new(),
            snapshot: ExtensionSnapshot {
                skills: Vec::new(),
                plugins: Vec::new(),
                marketplaces: Vec::new(),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExtensionsTab {
    #[default]
    Mcp,
    Skills,
    Plugins,
    Hooks,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountView {
    Balance {
        currency: Arc<str>,
        total: String,
    },
    UsageQuota {
        plan: Option<Arc<str>>,
        used: Option<u64>,
        limit: Option<u64>,
        resets_at: Option<Arc<str>>,
    },
    Error(Arc<str>),
}

#[derive(Debug, Clone)]
pub struct DesktopSnapshot {
    pub revision: Revision,
    pub projects: Arc<[ProjectView]>,
    pub project: ProjectView,
    pub sessions: SessionListState,
    pub session: SessionView,
    pub runtime: RuntimeView,
    pub transcript: TranscriptView,
    pub composer: ComposerView,
    pub inspector: InspectorView,
    pub pending_gates: Arc<[GateCard]>,
    pub catalog: Arc<CommandCatalogView>,
    pub extensions: ExtensionsView,
    pub account: Option<AccountView>,
    pub account_supported: bool,
    pub show_hook_output: bool,
    pub notifications: bool,
    /// `[ui] prompt_queue`: what a prompt sent while a run is live does —
    /// `follow` queues it for the next turn, `steer` injects it into the
    /// active run. Mirrors the TUI's busy-Enter setting.
    pub prompt_queue: tact::config::PromptQueueMode,
    /// Voice input is configured and its worker may be started.
    pub voice_enabled: bool,
    /// Voice is configured but the provider has no credential.
    pub voice_missing_api_key: bool,
    pub failure: Option<FailureView>,
    pub appearance: Appearance,
    pub theme: DesktopTheme,
    pub motion: ReducedMotion,
    pub text_scale: f32,
    pub language: CatalogLocale,
    pub tail_following: bool,
    pub surface: Option<SurfaceSnapshot>,
    pub settings: SettingsView,
}

/// Startup-global settings shown in the Settings surface. Live session
/// settings live in `ComposerView`/`SessionView`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsView {
    pub provider: Arc<str>,
    pub api_key_set: bool,
    pub base_url: Arc<str>,
    pub max_tokens: Option<u32>,
    pub context_window: Option<usize>,
    pub snapshot_max_items: Option<usize>,
    pub micro_compact: bool,
    pub tokio_console: bool,
    pub skill_body_auto_inject: bool,
    pub config_path: Option<String>,
}

/// What the micro-compaction setting should read in the Settings surface.
///
/// Three sources, in order of authority:
///
/// 1. `host` — the desktop override. It is what the next launch passes as
///    `--micro-compact` / `--no-micro-compact`, and that flag beats the config
///    file, so this is the effective value and also the honest pending one: a
///    toggle that requires a restart must not snap back to the old value.
/// 2. `resolved` — the settings the engine actually installed. It answers for
///    a host that has no opinion (`None`), where `config.toml` decides.
/// 3. [`tact::config::AgentSettings::DEFAULT_MICRO_COMPACT_ENABLED`] — the
///    resolver's own default, imported rather than restated. This used to be a
///    `true` literal here against a `false` one in the resolver, so a fresh
///    install offered a switch reading "on" for a pass that never ran.
pub(crate) fn micro_compact_view(host: Option<bool>, resolved: Option<bool>) -> bool {
    host.or(resolved)
        .unwrap_or(tact::config::AgentSettings::DEFAULT_MICRO_COMPACT_ENABLED)
}

/// Build the startup-global settings view from the desktop configuration.
pub fn settings_from(config: &crate::DesktopConfig) -> SettingsView {
    SettingsView {
        provider: Arc::from(config.host.provider.clone().unwrap_or_default()),
        api_key_set: config
            .host
            .api_key
            .as_deref()
            .is_some_and(|key| !key.is_empty()),
        base_url: Arc::from(config.host.base_url.clone().unwrap_or_default()),
        max_tokens: config.host.max_tokens,
        context_window: config.host.model_context_window,
        snapshot_max_items: config.host.snapshot_max_items,
        micro_compact: micro_compact_view(
            config.host.micro_compact,
            tact::config::try_settings()
                .as_ref()
                .map(|settings| settings.agent.micro_compact_enabled),
        ),
        tokio_console: config.host.tokio_console,
        skill_body_auto_inject: config.host.skill_body_auto_inject,
        config_path: config
            .host
            .config_path
            .as_ref()
            .map(|path| path.display().to_string()),
    }
}

impl DesktopSnapshot {
    pub fn empty(config: &crate::DesktopConfig) -> Self {
        Self {
            revision: 0,
            projects: Arc::from([]),
            project: ProjectView::default(),
            sessions: SessionListState::default(),
            session: SessionView::default(),
            runtime: RuntimeView::default(),
            transcript: TranscriptView::default(),
            composer: ComposerView::default(),
            inspector: InspectorView::default(),
            pending_gates: Arc::from([]),
            catalog: Arc::new(CommandCatalogView::default()),
            extensions: ExtensionsView::default(),
            account: None,
            account_supported: false,
            show_hook_output: true,
            notifications: true,
            prompt_queue: tact::config::try_settings()
                .map(|settings| settings.ui.prompt_queue)
                .unwrap_or_default(),
            voice_enabled: false,
            voice_missing_api_key: false,
            failure: None,
            appearance: config.appearance,
            theme: config.theme,
            motion: config.reduced_motion,
            text_scale: config.text_scale,
            language: config.language,
            tail_following: true,
            surface: None,
            settings: settings_from(config),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SectionMask(u16);

impl SectionMask {
    pub const SESSION: Self = Self(1 << 0);
    pub const TRANSCRIPT: Self = Self(1 << 1);
    pub const INSPECTOR: Self = Self(1 << 2);
    pub const GATES: Self = Self(1 << 3);
    pub const COMMANDS: Self = Self(1 << 4);
    pub const EXTENSIONS: Self = Self(1 << 5);
    pub const FAILURE: Self = Self(1 << 6);
    pub const VOICE: Self = Self(1 << 7);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

#[derive(Debug, Clone)]
pub struct StateCommit {
    pub revision: Revision,
    pub snapshot: Arc<DesktopSnapshot>,
    pub dirty_rows: Arc<[RowId]>,
    pub sections: SectionMask,
}
