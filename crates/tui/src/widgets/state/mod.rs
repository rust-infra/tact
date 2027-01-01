use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
};

use tact::{
    plugin::{PluginEvent, PluginRequest},
    skill::SharedSkillRegistry,
};
use tact_protocol::{AccountUpdate, UserCommand};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::{i18n::Language, theme::Theme};

pub(crate) mod app;
#[allow(unused_imports)] // `OverlayPopup` names the overlay identity; tests assert on it.
pub(crate) use app::surface::{MainSurface, OverlayPopup};
mod file_picker;
mod input_history;
mod slash_command;

mod voice;

pub(crate) use agent_tui_kit::state::account::AccountState;
pub(crate) use file_picker::FilePicker;
pub(crate) use input_history::InputHistory;
pub(crate) use slash_command::{Candidate, SlashCommandState};

pub(crate) use agent_tui_kit::state::chrome_hits::{ChromeAction, SubagentChromeAction};
pub(crate) use agent_tui_kit::state::log::{LogCoordinator, LogItem, LogItemKind, SystemMsgStyle};
pub(crate) use agent_tui_kit::state::log_scroll::LogScroll;
#[allow(unused_imports)] // PopupHitRow is re-exported for tui's test code (hit-row helpers)
pub(crate) use agent_tui_kit::state::mouse_state::{
    CardSelection, LogSelection, LogTarget, MouseState, PopupHitRow, PopupTextHit, SurfaceId,
    TextPosition,
};
pub(crate) use agent_tui_kit::state::select_popup::SelectPopup;
pub(crate) use agent_tui_kit::state::selection::PopupTextSelection;
pub(crate) use agent_tui_kit::state::task_dag::{
    DEFAULT_DAG_RENDER_WIDTH, TaskDagPopup, render_task_dag_lines,
};
pub(crate) use agent_tui_kit::state::thinking::{
    ActiveThinkingBlock, ThinkingBlock, ThinkingPopup,
};
pub(crate) use agent_tui_kit::state::tool_state::{DiffPopup, SubagentPopup, SubagentTranscript};
pub(crate) use agent_tui_kit::state::ui_types::{
    CodeBlock, CodePopup, FocusedPanel, InputMode, MermaidBlock, MermaidPopup, Status,
    SystemPromptPopup,
};
pub use agent_tui_kit::state::ui_types::{HistoryEntry, SkillEntry};
pub(crate) use app::messages::{find_task_stats_copy_button, is_task_stats_line};
pub(crate) use app::pending::PendingMessage;
pub(crate) use voice::{VoiceEventOutcome, VoicePhase, VoiceStartResult, VoiceState};

// ========== Basic Types ==========

mod slash;

#[allow(unused_imports)] // Re-exported for tui's test code (the subcommand guard)
pub(crate) use slash::Subcommand;
pub(crate) use slash::{SlashCommand, catalog_locale};

/// Which agent a `/model` flow targets: the main agent or the configured
/// subagent. The two-step model/effort/budget flow is expressed once and
/// parameterized by this, instead of as two parallel variant families.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModelTarget {
    Main,
    Subagent,
}

/// Why the select popup is open (agent permission vs `/model` flow).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SelectKind {
    /// Agent `RequestSelect` — confirm emits a `UiResponse` on the command channel.
    Agent,
    /// `/model` first step — choose a model before applying either value.
    /// `target` selects the main agent or the subagent flow.
    ModelPick(ModelTarget),
    /// Second step (effort-semantic models: openai/deepseek/kimi k3) — choose a
    /// reasoning effort before applying. `efforts` = selectable tiers for this
    /// model (mapped or provider default).
    ModelProfileEffortPick {
        target: ModelTarget,
        model: String,
        efforts: Vec<tact_llm::OpenAiReasoningEffort>,
    },
    /// Second step — choose a thinking budget before applying. `budgets` =
    /// selectable tiers for this model (mapped or default 5).
    ThinkBudgetPick {
        target: ModelTarget,
        model: String,
        budgets: Vec<usize>,
    },
    /// Optional combined "save to config?" prompt after session application.
    PersistModelAndBudget {
        target: ModelTarget,
        model: String,
        thinking_budget: usize,
    },
    /// Optional "save model + reasoning effort to config?" prompt.
    PersistModelAndEffort {
        target: ModelTarget,
        model: String,
        effort: tact_llm::OpenAiReasoningEffort,
    },
    /// Prompt source selection for `/view-system-prompt`.
    ViewSystemPrompt,
    /// `/permission` picker — choose Default / Plan / Auto.
    PermissionModePick,
    /// `/theme` picker — choose one of the built-in themes.
    ThemePick,
    /// `/theme` second step — offer to write `[ui] theme` to `config.toml`,
    /// mirroring what `/model` asks before persisting.
    PersistTheme { name: crate::theme::ThemeName },
    /// `/lang` second step — offer to write `[ui] language` to `config.toml`.
    ///
    /// Separate from [`Self::PersistTheme`] rather than one "which `[ui]` key"
    /// variant: the two write different spellings (a theme's canonical name vs
    /// a locale tag) and report in their own words.
    PersistLang { language: crate::i18n::Language },
}

/// A queued agent-originated select (`RequestSelect` / `RequestMultiSelect`)
/// waiting behind the currently-open one. Concurrent subagents can each ask
/// for permission; a single [`SelectPopup`] would overwrite the first waiter
/// and hang it, so these queue up and are shown one at a time.
pub(crate) struct AgentSelectRequest {
    pub prompt: String,
    pub options: Vec<String>,
    pub request_id: u64,
    pub multi: bool,
    pub log_confirm: bool,
    /// The queued request belongs to a `spawn_subagent` child; the popup shows
    /// that in its title once the request reaches the front of the queue.
    pub from_subagent: bool,
}

// ========== Main State ==========

/// TUI application main state, holding all UI state, scroll positions,
/// communication channels, and current mode.
pub struct App {
    // Input
    pub(crate) input: String,
    pub(crate) input_cursor: usize,
    pub(crate) input_scroll: u16,
    /// Messages queued while the agent is busy (Codex-style "submit after the
    /// current task"); auto-submitted on Idle/Done, or immediately on Esc.
    pub(crate) pending_messages: Vec<PendingMessage>,
    /// The agent's predicted next prompts, shown above the input box while it
    /// is empty. Session-scoped and ephemeral: a new run clears it.
    pub(crate) prompt_suggestions: Vec<String>,
    pub(crate) cmd_line: String,
    /// Model context window in tokens (from agent config `model_context_window`).
    pub(crate) model_context_window: Option<usize>,
    pub(crate) log: LogCoordinator,
    pub(crate) status: Status,
    /// The one typed session log: plan, tool cards, streaming parse state,
    /// status-bar stats and the sticky panels. Every agent update is applied
    /// here (`apply_session_update`), and a tool card owns its log rows from
    /// the moment it exists.
    pub(crate) session: agent_tui_kit::state::TuiSessionLog,
    pub(crate) agent_rx: tact_protocol::UpdateReceiver,
    pub(crate) account_rx: Option<UnboundedReceiver<AccountUpdate>>,
    pub(crate) plugin_rx: UnboundedReceiver<PluginEvent>,
    pub(crate) plugin_tx: UnboundedSender<PluginRequest>,
    pub(crate) user_cmd_tx: UnboundedSender<UserCommand>,
    pub(crate) task_history: Vec<HistoryEntry>,
    pub(crate) theme: Theme,
    // Scroll
    pub(crate) log_scroll: LogScroll,
    // Panels
    /// The one surface that owns the main area (`surface.rs`).
    ///
    /// Replaces the four `show_*` booleans this used to carry: a page switch is
    /// now an assignment, so an opener cannot leave another surface set.
    pub(crate) surface: app::surface::MainSurface,
    /// Which modal overlay owns the popup layer. Payloads stay with their
    /// domain state; this enum is the sole authority for routing and lifecycle.
    pub(crate) overlay_owner: Option<OverlayPopup>,
    /// The run's ledger. Filled at ingestion because several fields it needs
    /// are discarded downstream; see `agent_tui_kit::state::trajectory`.
    pub(crate) trajectory: agent_tui_kit::state::trajectory::TrajectoryLog,
    /// The reader's place in that ledger.
    pub(crate) trajectory_page: agent_tui_kit::render::trajectory::TrajectoryPageState,
    pub(crate) focused_panel: FocusedPanel,
    // Mouse interaction
    pub(crate) mouse: MouseState,
    // Mode
    pub(crate) input_mode: InputMode,
    // Command palette
    pub(crate) palette_selected: usize,
    /// User input history.
    pub(crate) input_history: InputHistory,
    /// Project root directory.
    pub(crate) work_dir: PathBuf,
    /// Current session id for scoping persisted input history.
    pub(crate) session_id: String,
    /// Channel for persisting input history to sqlite.
    pub(crate) history_save_tx: tokio::sync::mpsc::UnboundedSender<(String, String)>,
    pub(crate) should_quit: bool,
    /// Dirty flag: set to true on input events, agent updates, or size changes;
    /// skips pointless repaints while idle.
    pub(crate) dirty: bool,
    /// Internal clipboard buffer (used when system clipboard is unavailable).
    pub(crate) clipboard_buffer: String,
    /// Long-lived native clipboard handle (lazily created on first copy).
    ///
    /// On Linux (X11/Wayland) the app that copies is the *owner* of the
    /// CLIPBOARD selection and must keep serving it for other programs to be
    /// able to paste. Creating and dropping an `arboard::Clipboard` per copy
    /// releases that ownership immediately, so the text would only survive if
    /// a clipboard manager happened to grab it — hence we must hold one
    /// instance for the whole lifetime of the TUI instead.
    pub(crate) system_clipboard: Option<arboard::Clipboard>,
    /// Current task start time (for bottom status bar timer).
    pub(crate) task_start_time: Option<chrono::DateTime<chrono::Local>>,
    /// Frozen elapsed seconds from the most recent submitted prompt.
    /// Kept until a new prompt is submitted.
    pub(crate) last_prompt_elapsed_secs: Option<i64>,
    /// Task completion time (for top status bar Done highlight timer;
    /// auto-reverts to Idle display after 2s).
    pub(crate) task_done_time: Option<chrono::DateTime<chrono::Local>>,
    /// Process start time (for bottom status bar showing total TUI uptime).
    pub(crate) process_start_time: chrono::DateTime<chrono::Local>,
    /// Last uptime whole-second that triggered an idle dirty tick (dedupe redraws).
    pub(crate) last_uptime_tick_secs: Option<i64>,
    /// Last git branch refresh time (throttle to avoid running `git` too often).
    pub(crate) last_git_refresh: Option<std::time::Instant>,
    /// In-flight off-loop git-branch refresh (join handle + result receiver).
    pub(crate) git_branch_task: Option<app::background::GitBranchTask>,
    /// In-flight off-loop skills reload (join handle + result receiver).
    pub(crate) skills_task: Option<app::background::SkillsTask>,
    /// Current working directory.
    pub(crate) workspace_dir: String,
    /// Completed LLM code block overlays.
    pub(crate) code_blocks: Vec<CodeBlock>,
    /// Monotonic identity source for code block overlays.
    pub(crate) next_code_block_id: u64,
    /// Code block popup preview (fullscreen independent scroll viewer).
    pub(crate) code_popup: Option<CodePopup>,
    /// Successfully rendered Mermaid diagrams (source retained for copy popup).
    pub(crate) mermaid_blocks: Vec<MermaidBlock>,
    /// Monotonic identity source for Mermaid diagrams.
    pub(crate) next_mermaid_block_id: u64,
    /// Mermaid source popup opened from the diagram's `[Open]` affordance.
    pub(crate) mermaid_popup: Option<MermaidPopup>,
    /// `/tasks-dag` Mermaid→Unicode dependency graph popup.
    pub(crate) task_dag_popup: Option<TaskDagPopup>,
    /// Subagent live-output / markdown summary popups, keyed by tool id so
    /// concurrent subagents each keep their own scroll / selection / cached
    /// layout when the user switches between them.
    pub(crate) subagent_popups: HashMap<String, SubagentPopup>,
    /// Tool id of the currently-visible subagent popup (an entry in
    /// [`Self::subagent_popups`]).
    pub(crate) active_subagent_popup: Option<String>,
    pub(crate) system_prompt_popup: Option<SystemPromptPopup>,
    // Selection popup
    pub(crate) select: SelectPopup,
    /// Distinguishes agent permission selects from `/model` UX.
    pub(crate) select_kind: SelectKind,
    /// Agent-originated selects queued behind the currently-open one
    /// (concurrent subagents asking for permission simultaneously).
    pub(crate) pending_agent_selects: VecDeque<AgentSelectRequest>,
    /// Authoritative in-process pending UI requests. When set, the TUI
    /// reconciles its select popup from this snapshot instead of treating
    /// individual `RequestSelect` events as the source of truth.
    pub(crate) pending_ui: Option<tact::ui_responder::UiResponder>,
    // File picker popup (triggered by @ in insert mode)
    pub(crate) file_picker: FilePicker,
    pub(crate) slash_command: SlashCommandState,
    /// Voice-to-text title-bar button and worker channels.
    pub(crate) voice: VoiceState,
    /// Keyboard shortcut to start/stop voice recording, parsed from config.
    /// `None` means mouse-only (no keyboard shortcut).
    pub(crate) voice_parsed_keybind:
        Option<(crossterm::event::KeyModifiers, crossterm::event::KeyCode)>,
    /// Cached account balance / usage quota state from the account service.
    pub(crate) account: AccountState,
    /// List of available skills (name + description lines).
    pub(crate) skills_description: String,
    /// Skills for `/name` slash + palette picker.
    pub(crate) skills_data: Vec<SkillEntry>,
    /// Same mutex as agent `ToolContext.skill_registry` (interactive mode).
    pub(crate) skill_registry: SharedSkillRegistry,
    /// Shared session store used to inspect persisted request payloads.
    pub(crate) session_store: Option<tact::store::DynSessionStore>,
    /// Animation tick, advanced once per painted frame in an active state.
    ///
    /// **Monotonic, not `% 10`.** The tool/loading spinners only need a frame
    /// index and take `% LEN` themselves; the live stats mascot needs a counter
    /// longer than one animation cycle, so the wrap lives at each consumer.
    /// Wrapping at `u32` is ~20 years of 150 ms frames — never observed, and a
    /// wrap would only be a one-column jump.
    pub(crate) spinner_frame: u32,
    /// Loading placeholder index in messages (spinner row while waiting for output).
    pub(crate) loading_idx: Option<usize>,
    /// Current interface language.
    pub(crate) language: Language,
    /// Config file a `[ui]` preference can be written back to, captured once at
    /// startup by [`Self::set_ui_config_path`].
    ///
    /// Held here rather than re-read from the process-global settings on every
    /// keystroke: `/theme`, `/lang`, `Ctrl+T` and `Ctrl+L` all need to know
    /// whether there is a file to write, and they must all answer the same way.
    /// `None` (the test default) means every one of them reports "this session
    /// only" and nothing is written.
    pub(crate) ui_config_path: Option<PathBuf>,
    /// Whether hook-injected content is drawn in the log — a hook's progress
    /// line (`LogItemKind::HookStatus`) and the block of context it injects
    /// (`LogItemKind::HookContext`).
    ///
    /// Seeded once at startup from `[ui] hook_output` and flipped by
    /// `/hook-output`. **Display only**: the agent still runs the hook and still
    /// injects its stdout as a `<hook-context>` message, so turning this off
    /// changes what the reader sees, never what the model gets. Gated at the
    /// point the rows are appended, not in the renderer — a hidden row would
    /// still take a physical index, and the log's indices are the key for
    /// selection, cards and scroll anchors.
    pub(crate) hook_output: bool,
    /// Whether mid-turn assistant narration folds into the activity region.
    ///
    /// Seeded once at startup from `[ui] fold_commentary` (default `true`) and
    /// flipped by `/fold-commentary`. **Display only**: the model's text is
    /// unaffected, and the final answer is never folded — the switch decides
    /// whether the "let me check that" lines *before* the tool calls share the
    /// region's summary row.
    ///
    /// Off restores the old shape: narration keeps its own rows, so a reader can
    /// watch the model think out loud between calls.
    pub(crate) fold_commentary: bool,
    /// Busy-time Enter policy, seeded from `[ui] prompt_queue` and toggled by
    /// `/prompt-queue`. `Follow` keeps the pending-message queue; `Steer`
    /// sends `UserCommand::SteerTask` into the active run.
    pub(crate) prompt_queue: tact::config::PromptQueueMode,
    /// First physical log row of the assistant message currently streaming.
    ///
    /// `MessageStarted` opens it and `MessageFinished` closes it; the range is
    /// what that update turns into `LogItemKind::AssistantCommentary` when the
    /// provider labelled the text as narration. `None` between messages, and
    /// for hosts that never send the pair.
    pub(crate) streaming_message_start: Option<usize>,
    /// Brief status bar notification (auto-clears after 3s).
    pub(crate) flash_msg: Option<(String, std::time::Instant)>,
    /// When the last copy landed; drives the popup footer's `✓ Copied` flash
    /// (cleared after `COPY_FLASH_MS`).
    pub(crate) copy_flash_at: Option<std::time::Instant>,
    /// Input box undo stack (max 100, snapshot saved before each change).
    pub(crate) undo_stack: Vec<(String, usize)>,
    /// Input box redo stack.
    pub(crate) redo_stack: Vec<(String, usize)>,
}
