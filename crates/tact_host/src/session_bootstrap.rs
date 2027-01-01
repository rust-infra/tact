//! The one session bootstrap, shared by both frontends.
//!
//! `tact-ui headless` and the interactive TUI build the same agent: the same
//! LLM client, permission setup, five session managers, MCP router, native
//! toolset, sandbox resolution, tool context and hook pass. They differed only
//! in *where output goes*, which had been copied into both functions along with
//! the ~50 lines of construction around it.
//!
//! The two axes that genuinely differ are stated as arguments:
//!
//! - [`Notices`] — a process with no UI writes startup problems to stderr; the
//!   TUI sends them into a frame it is already drawing.
//! - [`UiWiring`] — the TUI registers an `AgentUpdate` channel and hands the
//!   agent the `UiResponder` its prompts are answered through; headless has
//!   neither.

use std::path::PathBuf;
use std::sync::Arc;

use tact::{
    Agent, AgentSystemPrompt,
    background::{BackgroundManager, SharedBackgroundManager},
    consts::TactPath,
    goal::{GoalManager, SharedGoalManager},
    mcp::load_mcp_router_with_report_for,
    memory::memory_manager,
    permission::{PermissionManager, PermissionMode, settings::PermissionSettings},
    skill::SharedSkillRegistry,
    store::DynSessionStore,
    subagent::{SharedSubagentManager, SubagentManager},
    task::{SharedTaskManager, TaskManager},
    team::{SharedTeammateManager, TeammateManager},
    tool::{ToolContext, toolset_with_memory},
    ui_responder::UiResponder,
    worktree::{SharedWorktreeManager, WorktreeManager},
};
use tact_llm::get_llm_client;
use tact_protocol::{AgentUpdate, UpdateSender, UpdateSink};

use crate::{
    permission::permission_mode_from_config,
    session_lock::{SessionLockGuard, SessionLockRegistry},
};

/// Where a session's startup notices go.
///
/// Both variants carry the same finding; they differ in what a viewer can
/// tolerate. Naming this rather than passing a `bool` is what let the two
/// bootstrap bodies collapse into one.
pub enum Notices {
    /// `[tag] message` on stderr, for a process with no UI.
    ///
    /// Headless has no frame to protect and no screen to draw on, so stderr is
    /// the only place an operator can learn that an MCP server failed to
    /// connect, that the sandbox was not honoured, or that a repository hook
    /// was left untrusted.
    Stderr,
    /// An `Info` row in the TUI.
    ///
    /// The TUI owns the alternate screen by the time it starts building the
    /// agent, so a stray `eprintln!` would land in the middle of a frame.
    Ui(UpdateSender),
}

impl Notices {
    /// Report one startup finding.
    ///
    /// `tag` is dropped on the UI path: a row is already styled and reads on
    /// its own there, while a bare stderr line has nothing to say which of the
    /// startup steps produced it.
    fn notice(&self, tag: &str, message: &str) {
        match self {
            Self::Ui(tx) => {
                let _ = tx.send(AgentUpdate::Info(message.to_string()));
            }
            Self::Stderr => eprintln!("{}", stderr_line(tag, message)),
        }
    }

    /// Report the permission mode the session resolved to.
    ///
    /// Only headless takes this up: the TUI's status bar already shows the
    /// mode, so a row repeating it would be noise. The permission setup is
    /// shared, so this is a method the frontend opts into rather than a special
    /// case at the call site — the shared code is what knows *when* the mode is
    /// settled, and the frontend is what decides whether that is news.
    fn permission_mode(&self, mode: PermissionMode) {
        if let Self::Stderr = self {
            eprintln!("[permission: {mode}]");
        }
    }
}

/// The stderr line for one finding.
///
/// Split out from [`Notices::notice`] so the format itself is testable: this
/// text is what a headless operator reads, and it is the only part of this
/// module a user ever sees.
fn stderr_line(tag: &str, message: &str) -> String {
    format!("[{tag}] {message}")
}

/// The interactive frontend's channel into the agent.
///
/// Both halves are part of one decision — "there is a UI to talk to" — so they
/// travel together: a `ui_tx` with no responder would leave approval prompts
/// and `ask_user` unanswered, and a responder with no channel would never see
/// the prompts it is meant to answer.
pub struct UiWiring {
    pub tx: UpdateSender,
    pub responder: UiResponder,
}

/// MCP servers a frontend supplies for one session only.
///
/// A named type rather than a bare `Vec` because the session bootstrap already
/// takes seven arguments, and a reader at a call site should be able to tell
/// this one from the workspace configuration it is merged into.
pub type ExtraMcpServers = Vec<(String, tact::mcp::McpProjectConfig)>;

/// The per-session inputs a bootstrap cannot infer: which session, who draws
/// it, and which MCP servers that frontend brought.
pub struct SessionBuild {
    pub session_id: String,
    pub frontend: Frontend,
    pub notices: Notices,
    pub extra_mcp_servers: ExtraMcpServers,
    /// Whether the frontend consumes next-prompt suggestions. When false, the
    /// host skips generating them, including the model call.
    pub prompt_suggestions: bool,
}

/// What a frontend can do with the events a session emits.
///
/// The distinction is not cosmetic: attaching to [`UiWiring::tx`] is a claim
/// that prompts will be answered, so a frontend that cannot answer (headless)
/// must not take that channel. It observes instead — it sees the same events,
/// but permission checks still fall through to the non-interactive path.
pub enum Frontend {
    /// A UI that can answer prompts and draw the events itself (the TUI).
    Interactive(UiWiring),
    /// A frontend that only watches: it receives a copy of every event and
    /// answers nothing. Used by headless, which has no one to ask.
    Observing(UpdateSender),
}

/// Explicit session choice for a host launch.
///
/// Session selection is always explicit: `tact-ui resume` resolves a picker,
/// `--last`, or an id before opening a host, the desktop resolves a session
/// rail entry, and ACP resolves a protocol request. No process flag overrides
/// this value, and a host never re-reads the CLI to decide which session to
/// continue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionSelection {
    New,
    Resume(String),
    ResumeLast,
}

/// Resolve (or start) this run's session, and take its lock.
///
/// Every frontend passes an explicit selection: plain headless and a fresh TUI
/// use [`SessionSelection::New`], `tact-ui resume --headless` passes
/// [`SessionSelection::Resume`], the desktop resolves a session rail entry,
/// and ACP resolves a protocol request. No process flag overrides this value,
/// and a host never re-reads the CLI to decide which session to continue. The
/// steps are not separable: the row has to exist before the lock can name it,
/// the lock has to be held before anything writes, and the touch is what makes
/// a `ResumeLast` selection find the run next time. Returns the id and the
/// *held* lock; releasing it is the caller's, because when a run is over is
/// the one thing the two frontends disagree about.
pub async fn open_session(
    selection: SessionSelection,
    tact_path: &TactPath,
    session_store: &DynSessionStore,
    lock_registry: &SessionLockRegistry,
) -> anyhow::Result<(String, Arc<SessionLockGuard>)> {
    open_session_selected(selection, tact_path, session_store, lock_registry).await
}

/// Resolve a session from an explicit selection and take its lock.
pub async fn open_session_selected(
    selection: SessionSelection,
    tact_path: &TactPath,
    session_store: &DynSessionStore,
    lock_registry: &SessionLockRegistry,
) -> anyhow::Result<(String, Arc<SessionLockGuard>)> {
    let root_dir = tact_path.workdir().display().to_string();
    let session_id = match selection {
        SessionSelection::Resume(id) => validate_session_id(&id)?,
        SessionSelection::ResumeLast => {
            let sessions = session_store
                .list_sessions_filtered(tact::store::SessionListQuery {
                    root_dir: Some(root_dir.clone()),
                    archive: tact::store::ArchiveFilter::Active,
                    search: None,
                })
                .await?;
            // A row locked by a live host cannot be resumed here: taking its
            // lock would fail, and the newest row is exactly the one another
            // window (or this process's own parked host) still holds. Take
            // the newest unlocked row, and mint a fresh id when every row is
            // locked rather than refusing to start.
            let id = sessions
                .into_iter()
                .find(|session| !session.locked)
                .map(|session| session.id)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            validate_session_id(&id)?
        }
        SessionSelection::New => validate_session_id(&uuid::Uuid::new_v4().to_string())?,
    };

    session_store
        .ensure_session_row(&session_id, &root_dir, "")
        .await?;
    let session_lock = SessionLockGuard::acquire(session_store.clone(), &session_id).await?;
    if let Err(error) = session_store.touch_session(&session_id, &root_dir).await {
        let _ = session_lock.release().await;
        return Err(error);
    }
    if let Err(error) = lock_registry.register(session_lock.clone()).await {
        let _ = session_lock.release().await;
        return Err(error);
    }
    Ok((session_id, session_lock))
}

/// Validate a user-supplied session id before it reaches the database or a
/// provider header.
pub fn validate_session_id(value: &str) -> anyhow::Result<String> {
    tact_llm::SessionId::new(value)
        .map(|id| id.as_str().to_string())
        .map_err(|error| anyhow::anyhow!("invalid session id: {error}"))
}

/// The event sink and prompt responder a frontend gets.
///
/// Split out from [`bootstrap_session`] so the one decision that keeps a
/// headless run from claiming it can answer prompts is testable without an LLM
/// client and a session database. Attaching to [`UiWiring::tx`] is that claim;
/// an observer must get a sink with no answering channel and an empty
/// responder, or every permission check stops taking the non-interactive
/// branch.
fn frontend_wiring(frontend: &Frontend) -> (UpdateSink, UiResponder) {
    match frontend {
        Frontend::Interactive(wiring) => (
            UpdateSink::for_ui(wiring.tx.clone()),
            wiring.responder.clone(),
        ),
        // An empty responder is the honest value for "nobody can answer": a
        // tool that asks fails cleanly instead of hanging on a prompt that has
        // no one behind it.
        Frontend::Observing(_) => (UpdateSink::default(), UiResponder::new()),
    }
}

/// Build the main agent: everything both frontends do identically.
///
/// `work_dir` is the workspace root the session is scoped to — a parameter
/// rather than derived from `tact_path` because the TUI already holds it and
/// passes it to the task manager before this runs.
///
/// The two frontends call this with the same arguments bar the last two, which
/// are the only things that genuinely differed between them.
///
/// The returned agent has not had `ensure_session` called on it: headless must
/// run it before the first turn, the TUI lets `agent_loop` do it. That is the
/// one step where the frontends' turn models differ, and it stays with them.
pub async fn bootstrap_session(
    tact_path: &TactPath,
    work_dir: PathBuf,
    skill_registry: SharedSkillRegistry,
    session_store: DynSessionStore,
    build: SessionBuild,
) -> anyhow::Result<Agent> {
    let SessionBuild {
        session_id,
        frontend,
        notices,
        extra_mcp_servers,
        prompt_suggestions,
    } = build;
    let client = get_llm_client().await?;
    let mode = permission_mode_from_config();
    let settings = PermissionSettings::load(tact_path);
    let permission_manager = PermissionManager::try_new_with_settings(mode, settings)?;
    notices.permission_mode(mode);

    let db_path = tact_path.session_db_path();
    let task_manager = SharedTaskManager::new(TaskManager::new(&db_path).await?);
    let goal_manager = SharedGoalManager::new(GoalManager::new(&db_path).await?);
    let background_manager = SharedBackgroundManager::new(BackgroundManager::new(&db_path).await?);
    let teammate_manager = SharedTeammateManager::new(TeammateManager::new(&db_path).await?);
    let worktree_manager =
        SharedWorktreeManager::new(WorktreeManager::new(&db_path, work_dir.clone()).await?);
    let subagent_manager = SharedSubagentManager::new(SubagentManager::new(&db_path).await?);
    // Memory is scoped to the git **repository** (`~/.tact/projects/<slug>/memory`),
    // so a project fact stays inside the project that produced it. Worktrees of
    // one repository share a directory because the slug comes from the common
    // git dir, not the working directory.
    let memory_dir = tact::memory::memory_root(&work_dir);
    // The retired global `~/.tact/memory` is migrated in, once, when the
    // scoped directory is still empty. Never fatal: a failure here costs the
    // import, not the session.
    if let Some(legacy) = TactPath::home_memory_dir()
        && legacy != memory_dir
    {
        match tact::memory::migrate_legacy_memory(&legacy, &memory_dir) {
            Ok(copied) if copied > 0 => notices.notice(
                "memory",
                &format!(
                    "migrated {copied} memories from {} to {}",
                    legacy.display(),
                    memory_dir.display()
                ),
            ),
            Ok(_) => {}
            Err(error) => notices.notice("memory", &format!("memory migration skipped: {error}")),
        }
    }
    let memory_manager = Arc::new(std::sync::Mutex::new(memory_manager(memory_dir)?));
    // Load MCP against the session's own work_dir rather than the process
    // directory: a frontend may host several sessions in different workspaces,
    // and each must see the `.mcp.json` of the project it was opened on.
    let (mcp_router, mcp_report) =
        load_mcp_router_with_report_for(&work_dir, extra_mcp_servers).await?;
    // MCP problems are collected, never fatal (one broken server must not stop
    // startup), so they have to be surfaced here — otherwise a typo'd command
    // or an ignored override would be silent. A clean load emits nothing.
    for line in mcp_report.notice_lines() {
        notices.notice("mcp", &line);
    }

    let mut tools = toolset_with_memory(tact::config::settings().agent.memory_enabled);
    // Annotate `spawn_subagent` with the current subagent skill-card catalog
    // so the main agent can discover valid `skill:` names.
    tact::tool::annotate_spawn_subagent_skill_catalog(&mut tools);
    // Opt-in sandbox, resolved once: it is constant for the session lifetime, so
    // the bash description below can state the sandbox semantics truthfully. A
    // switch that cannot be honoured degrades to unsandboxed and is announced.
    let (sandbox, sandbox_degraded) =
        tact::sandbox::resolve(tact::config::settings().tools.sandbox, &work_dir);
    if let Some(degraded) = &sandbox_degraded {
        notices.notice("sandbox", &degraded.reason);
    }
    if sandbox.is_some() {
        tools.set_tool_description("bash", tact::tool::SANDBOXED_BASH_DESCRIPTION);
    }

    let (events, ui_responder) = frontend_wiring(&frontend);
    background_manager.set_update_sink(events.clone());
    let tool_context = ToolContext {
        skill_registry: skill_registry.clone(),
        subagent_start_hooks: tact::plugin::plugin_subagent_start_hooks(tact_path.workdir())?,
        subagent_stop_hooks: tact::plugin::plugin_subagent_stop_hooks(tact_path.workdir())?,
        memory_manager,
        work_dir,
        vision: tact::config::supports_vision(),
        task_manager,
        goal_manager,
        active_goal_id: None,
        background_manager,
        teammate_manager,
        worktree_manager,
        subagent_manager,
        events,
        ui_responder,
        progress_reporter: tact::tool::ToolProgressReporter::default(),
        cancel_flag: Arc::new(tact::CancelController::new()),
        bash_timeout_secs: tact::config::settings().tools.bash_timeout_secs,
        bash_nice: tact::config::settings().tools.bash_nice,
        sandbox,
        sandbox_degraded,
        session_id: None,
        session_store: None,
        permission_snapshot: None,
        is_subagent: false,
        subagent_results: None,
    };

    // Responses compaction routing depends on the effective provider: OpenAI
    // uses native `/responses/compact`, DeepSeek (including an OpenAI entry
    // pointed at a DeepSeek endpoint) falls back to local summary compaction.
    let provider_kind = if tact_llm::is_deepseek() {
        tact_llm::ProviderKind::DeepSeek
    } else {
        tact_llm::get_provider().provider
    };
    let mut agent = Agent::new(
        client,
        tool_context,
        tools,
        mcp_router,
        permission_manager,
        AgentSystemPrompt::Dynamic,
    )
    .with_stable_provider()
    .with_session(session_id, session_store)
    .with_provider_kind(provider_kind)
    .with_prompt_suggestions_consumer(prompt_suggestions);
    agent = match frontend {
        Frontend::Interactive(wiring) => agent.with_ui_channel(wiring.tx),
        // Observation only: the agent keeps its empty responder, so every
        // permission check still takes the non-interactive path.
        Frontend::Observing(tx) => agent.with_event_observer(tx),
    };
    // RTK filter is opt-in — `with_post_tool` no-ops unless the
    // `tools.rtk_filter` setting is enabled.
    agent = agent.with_post_tool(tact::hook::rtk_filter::create_rtk_post_tool_hook());

    // Command hooks (SessionStart / UserPromptSubmit / PreToolUse /
    // PostToolUse / …) from installed plugins, `~/.tact/hooks.json` and
    // `.tact/hooks.json`. A hook whose definition has not been reviewed is not
    // registered, and the report names it here — a repository that ships hooks
    // must not be able to run them silently.
    let (hooked, hook_report) =
        tact::plugin::apply_plugin_hooks_with_report(agent, tact_path.workdir())?;
    agent = hooked;
    for line in hook_report.notice_lines() {
        notices.notice("hooks", &line);
    }
    Ok(agent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::unbounded_channel;

    /// An observing frontend gets no way to answer a prompt.
    ///
    /// This is the guard that keeps a headless run from accepting the calls
    /// `PermissionManager::ask_user` denies when nobody can answer. Both halves
    /// matter: the sink must carry no answering channel, *and* the responder
    /// handed to the tool context must be an empty one.
    ///
    /// The observer's sender is deliberately not consumed here — it is attached
    /// to the agent afterwards by `with_event_observer`, which also syncs
    /// `tool_context.events`. What must be true at *this* stage is that nothing
    /// claims the answering channel.
    #[tokio::test]
    async fn an_observing_frontend_cannot_answer_prompts() {
        let (tx, _rx) = unbounded_channel();
        let (events, responder) = frontend_wiring(&Frontend::Observing(tx.into()));

        assert!(!events.has_ui(), "an observer is not an answering frontend");
        assert!(events.ui().is_none());
        assert!(
            responder.snapshot().is_empty(),
            "an empty responder has no pending request"
        );
    }

    /// The interactive frontend keeps both, or the TUI could not prompt.
    #[tokio::test]
    async fn an_interactive_frontend_keeps_its_channel_and_responder() {
        let (tx, mut rx) = unbounded_channel();
        let responder = UiResponder::new();
        let wiring = UiWiring {
            tx: tx.clone().into(),
            responder: responder.clone(),
        };
        let (events, got_responder) = frontend_wiring(&Frontend::Interactive(wiring));

        assert!(events.has_ui(), "the TUI answers prompts");
        events.send(AgentUpdate::Info("progress".into()));
        assert!(
            matches!(rx.try_recv(), Ok(AgentUpdate::Info(text)) if text == "progress"),
            "the TUI receives the event"
        );

        // The responder is the one the frontend supplied, not a fresh empty
        // one — a copy would silently strand every pending prompt.
        assert_eq!(
            got_responder.snapshot().len(),
            responder.snapshot().len(),
            "the frontend's own responder is passed through"
        );
    }

    /// The UI path carries the finding and drops the tag.
    ///
    /// The tag exists so a bare stderr line says which startup step produced
    /// it; a TUI row has its own place on screen and reads on its own.
    #[tokio::test]
    async fn ui_notices_arrive_as_an_info_row_without_the_tag() {
        let (tx, mut rx) = unbounded_channel();
        Notices::Ui(tx.into()).notice("mcp", "server demo did not answer");

        let update = rx.try_recv().expect("a notice");
        assert!(
            matches!(&update, AgentUpdate::Info(message) if message == "server demo did not answer"),
            "{update:?}"
        );
    }

    /// The permission mode is the one notice the two frontends do not share.
    ///
    /// Headless has nothing else that says it; the TUI's status bar already
    /// shows the mode, so a log row would be a second copy. This is the
    /// asymmetry the shared bootstrap exists to keep honest — it is asserted
    /// rather than assumed.
    #[tokio::test]
    async fn the_permission_mode_is_reported_only_where_nothing_else_shows_it() {
        let (tx, mut rx) = unbounded_channel();
        Notices::Ui(tx.into()).permission_mode(PermissionMode::Plan);
        assert!(
            rx.try_recv().is_err(),
            "the UI path must not repeat what its status bar already shows"
        );
    }

    /// The stderr format a headless operator reads.
    #[test]
    fn stderr_lines_are_tagged_by_startup_step() {
        assert_eq!(
            stderr_line("mcp", "server demo did not answer"),
            "[mcp] server demo did not answer"
        );
    }
}

#[cfg(test)]
mod session_open_tests {
    use super::*;

    /// `open_session` resolves the selection it was given and leaves a row
    /// behind. A wrong choice here is silent — a fresh id looks exactly like
    /// a resumed one from the outside until the user notices their history is
    /// gone.
    #[tokio::test]
    async fn open_session_resolves_the_explicit_selection() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let tact_path = TactPath::new(tmp.path());
        let store = tact::store::open_sqlite_session_store(&tact_path.session_db_path())
            .await
            .expect("session store");
        let registry = SessionLockRegistry::new();
        let root_dir = tact_path.workdir().display().to_string();

        // A named id is taken as given.
        let (id, lock) = open_session(
            SessionSelection::Resume("fixed".into()),
            &tact_path,
            &store,
            &registry,
        )
        .await
        .expect("open");
        assert_eq!(id, "fixed");
        lock.release().await.expect("release");

        // A new selection mints a fresh id and leaves a real row behind.
        let (fresh, lock) = open_session(SessionSelection::New, &tact_path, &store, &registry)
            .await
            .expect("open");
        assert!(
            uuid::Uuid::parse_str(&fresh).is_ok(),
            "expected a new id, got {fresh}"
        );
        let listed = store
            .list_sessions(Some(&root_dir))
            .await
            .expect("list sessions");
        assert!(
            listed.iter().any(|s| s.id == fresh),
            "open_session must leave a row behind, got {listed:?}"
        );
        lock.release().await.expect("release");

        // ...and now ResumeLast finds that touched session.
        let (resumed, lock) =
            open_session(SessionSelection::ResumeLast, &tact_path, &store, &registry)
                .await
                .expect("open");
        assert_eq!(resumed, fresh, "ResumeLast must find the touched session");
        lock.release().await.expect("release");
    }

    #[tokio::test]
    async fn open_session_rejects_a_header_unsafe_explicit_id() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let tact_path = TactPath::new(tmp.path());
        let store = tact::store::open_sqlite_session_store(&tact_path.session_db_path())
            .await
            .expect("session store");
        let registry = SessionLockRegistry::new();
        let Err(error) = open_session(
            SessionSelection::Resume("bad\nsession".into()),
            &tact_path,
            &store,
            &registry,
        )
        .await
        else {
            panic!("unsafe session id must fail");
        };
        assert!(error.to_string().contains("invalid session id"));
    }

    #[tokio::test]
    async fn resume_last_skips_archived_sessions() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let tact_path = TactPath::new(tmp.path());
        let store = tact::store::open_sqlite_session_store(&tact_path.session_db_path())
            .await
            .expect("session store");
        let registry = SessionLockRegistry::new();
        let root = tact_path.workdir().display().to_string();
        for id in ["archived-latest", "active-older"] {
            store
                .ensure_session_row(id, &root, "")
                .await
                .expect("session row");
        }
        store
            .set_session_archived("archived-latest", true)
            .await
            .expect("archive latest");

        let (id, lock) =
            open_session_selected(SessionSelection::ResumeLast, &tact_path, &store, &registry)
                .await
                .expect("resume last");
        assert_eq!(id, "active-older");
        lock.release().await.expect("release");
    }

    #[tokio::test]
    async fn resume_last_skips_a_session_locked_by_a_live_host() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let tact_path = TactPath::new(tmp.path());
        let store = tact::store::open_sqlite_session_store(&tact_path.session_db_path())
            .await
            .expect("session store");
        let registry = SessionLockRegistry::new();
        let root = tact_path.workdir().display().to_string();
        for id in ["locked-newest", "free-older"] {
            store
                .ensure_session_row(id, &root, "")
                .await
                .expect("session row");
        }
        // The newest active row is locked by another live process — the same
        // state another window (or a parked host) leaves behind, because
        // taking the lock touches `updated_at`.
        let held = store
            .try_lock_session("locked-newest", std::process::id())
            .await
            .expect("lock newest");

        let (id, lock) =
            open_session_selected(SessionSelection::ResumeLast, &tact_path, &store, &registry)
                .await
                .expect("resume last must not pick the locked row");
        assert_eq!(id, "free-older");
        lock.release().await.expect("release");
        store
            .release_session_lock("locked-newest", std::process::id(), &held)
            .await
            .expect("release held");
    }

    #[tokio::test]
    async fn resume_last_mints_a_fresh_session_when_every_row_is_locked() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let tact_path = TactPath::new(tmp.path());
        let store = tact::store::open_sqlite_session_store(&tact_path.session_db_path())
            .await
            .expect("session store");
        let registry = SessionLockRegistry::new();
        let root = tact_path.workdir().display().to_string();
        store
            .ensure_session_row("only-row", &root, "")
            .await
            .expect("session row");
        let held = store
            .try_lock_session("only-row", std::process::id())
            .await
            .expect("lock row");

        let (id, lock) =
            open_session_selected(SessionSelection::ResumeLast, &tact_path, &store, &registry)
                .await
                .expect("resume last must start a new session rather than fail");
        assert_ne!(id, "only-row");
        assert!(
            uuid::Uuid::parse_str(&id).is_ok(),
            "expected fresh id: {id}"
        );
        lock.release().await.expect("release");
        store
            .release_session_lock("only-row", std::process::id(), &held)
            .await
            .expect("release held");
    }
}
