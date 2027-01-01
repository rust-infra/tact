//! ACP (Agent Client Protocol) v2 frontend for Tact.
//!
//! T3 Code launches this binary as a local ACP agent and drives it over
//! newline-delimited JSON-RPC on stdin/stdout. There is deliberately no TUI
//! here: T3 renders the transcript from `session/update` notifications.
//!
//! The adapter owns one [`HostSession`] per ACP session. A per-session actor
//! pump translates [`AgentUpdate`] events into ACP updates and routes
//! `UserCommand`s back to the host. The actor is the only writer of the
//! per-session state (`SessionState`): the manager holds immutable session
//! handles and reaches state through actor commands.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use agent_client_protocol::schema::IndexMap;
use agent_client_protocol::v2::{ConnectionTo, Responder, schema};
use agent_client_protocol::{Agent, Client, Error, Result as AcpResult, Stdio};
use base64::Engine as _;
use clap::Parser;
use tact::config::CliArgs;
use tact::store::{ArchiveFilter, SessionListQuery, open_sqlite_session_store, t3_user_request};
use tact::ui_responder::PendingUiRequestKind;
use tact_agent_api::{AgentContentBlock, AgentRole, MessageOrigin, ToolResultStatus};
use tact_host::{
    HostEvent, HostSession, HostSessionConfig, SessionLockRegistry, SessionSelection, TactPath,
    ThoughtKind, UserCommand,
};
use tact_protocol::{
    AgentErrorKind, AgentUpdate, BackgroundTaskSnapshot, BackgroundTaskStatusSnapshot,
    GoalSnapshot, GoalStatusSnapshot, PermissionMode, StepResult, StepStatus, TaskSnapshot,
    TaskStatusSnapshot, ThinkingChunk, ToolPresentationInfo, ToolVisualKind, UiRequestPurpose,
    UiResponse,
};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

/// Bounded progress channel for one host session. Tool output can be chatty;
/// 1024 matches the headless observer used by `tact-ui`.
const PROGRESS_CAPACITY: usize = 1024;
/// How long `session/close` waits for the host driver to drain.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);
/// The only session config option this adapter serves.
const MODEL_CONFIG_ID: &str = "model";
/// Property name inside the elicitation form schema.
const ELICITATION_FIELD: &str = "selections";

/// Run the ACP agent until stdin closes.
pub async fn run() -> anyhow::Result<()> {
    init_logging();

    // T3 passes its hidden `commandArgs` through `AcpAgentConfig`, so argv is
    // the only way `--config` reaches this frontend. A parse failure is
    // reported through the session handlers like any other config error.
    let (args, parse_error) = match CliArgs::try_parse() {
        Ok(args) => (args, None),
        Err(error) => (CliArgs::default(), Some(error.to_string())),
    };
    let config_error = parse_error.or_else(|| {
        tact::config::init_from_args(&args)
            .err()
            .map(|error| format!("{error:#}"))
    });

    serve(Stdio::new(), config_error).await
}

/// Serve ACP over any transport, in-process or stdio.
///
/// The protocol does not require a child process: `agent-client-protocol`'s
/// `Channel` is a transport like `Stdio`, so an embedder can run this agent in
/// its own process and see identical traffic. `config_error` is the
/// argv/config failure to report through the session handlers; an embedder
/// that already installed process config passes `None`.
pub async fn serve(
    transport: impl agent_client_protocol::ConnectTo<agent_client_protocol::Agent> + 'static,
    config_error: Option<String>,
) -> anyhow::Result<()> {
    let manager = SessionManager::new(config_error);

    let result = Agent
        .v2()
        .name("tact-acp")
        .on_receive_request(
            {
                let manager = manager.clone();
                async move |request: schema::InitializeRequest,
                            responder: Responder<schema::InitializeResponse>,
                            _connection: ConnectionTo<Client>| {
                    let form = request
                        .capabilities
                        .elicitation
                        .as_ref()
                        .is_some_and(|elicitation| elicitation.supports_form());
                    manager.set_elicitation_form(form);
                    manager.set_child_sessions(client_renders_child_sessions(&request.info));
                    let steer_prompts = client_can_steer(&request.info, &request.capabilities);
                    manager.set_steer_prompts(steer_prompts);
                    let prompt_suggestions = request
                        .capabilities
                        .session
                        .as_ref()
                        .and_then(|session| session.prompt_suggestions.as_ref())
                        .is_some();
                    manager.set_prompt_suggestions(prompt_suggestions);
                    responder.respond(
                        schema::InitializeResponse::new(
                            request.protocol_version,
                            schema::Implementation::new("tact-acp", env!("CARGO_PKG_VERSION")),
                        )
                        .capabilities(
                            // v2 treats `session/list`, `session/resume` and
                            // `session/close` as baseline: a non-null
                            // `capabilities.session` advertises them, so only
                            // the optional ones are named here. T3 derives
                            // `canList`/`canResume`/`canResumeAfterRestart`
                            // from exactly that reading (`normalizeInitializeResponse`),
                            // which is what turns on resume after a restart.
                            schema::AgentCapabilities::new()
                                .session(
                                    schema::SessionCapabilities::new()
                                        .mcp(
                                            schema::McpCapabilities::new()
                                                .stdio(schema::McpStdioCapabilities::new())
                                                .http(schema::McpHttpCapabilities::new()),
                                        )
                                        .delete(schema::SessionDeleteCapabilities::new())
                                        .fork(schema::SessionForkCapabilities::new())
                                        .prompt(
                                            schema::PromptCapabilities::new()
                                                .image(schema::PromptImageCapabilities::new())
                                                .embedded_context(
                                                    schema::PromptEmbeddedContextCapabilities::new(
                                                    ),
                                                ),
                                        ),
                                )
                                .meta(steering_capability_meta()),
                        ),
                    )
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let manager = manager.clone();
                async move |request: schema::ForkSessionRequest,
                            responder: Responder<schema::ForkSessionResponse>,
                            connection: ConnectionTo<Client>| {
                    let mcp_servers = match session_mcp_servers(&request.mcp_servers) {
                        Ok(servers) => servers,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    let fork_manager = manager.clone();
                    let fork_connection = connection.clone();
                    let cwd = request.cwd.0.clone();
                    let session_id = request.session_id.clone();
                    if connection
                        .spawn(async move {
                            match fork_manager
                                .fork_session(cwd, session_id, fork_connection, mcp_servers)
                                .await
                            {
                                Ok(response) => drop(responder.respond(response)),
                                Err(error) => drop(responder.respond_with_error(error)),
                            }
                            Ok(())
                        })
                        .is_err()
                    {
                        debug!("failed to spawn session/fork task");
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let manager = manager.clone();
                async move |request: schema::NewSessionRequest,
                            responder: Responder<schema::NewSessionResponse>,
                            connection: ConnectionTo<Client>| {
                    let mcp_servers = match session_mcp_servers(&request.mcp_servers) {
                        Ok(servers) => servers,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    let cwd = request.cwd.0.clone();
                    match manager.new_session(cwd, connection, mcp_servers).await {
                        Ok(response) => responder.respond(response),
                        Err(error) => responder.respond_with_error(error),
                    }
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let manager = manager.clone();
                async move |request: schema::ListSessionsRequest,
                            responder: Responder<schema::ListSessionsResponse>,
                            _connection: ConnectionTo<Client>| {
                    if request.cursor.is_some() {
                        return responder.respond_with_error(invalid_params(
                            "session/list pagination is not supported",
                        ));
                    }
                    let cwd = request.cwd.as_ref().map(|path| path.0.clone());
                    match manager.list_sessions(cwd).await {
                        Ok(sessions) => {
                            responder.respond(schema::ListSessionsResponse::new(sessions))
                        }
                        Err(error) => responder.respond_with_error(error),
                    }
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let manager = manager.clone();
                async move |request: schema::ResumeSessionRequest,
                            responder: Responder<schema::ResumeSessionResponse>,
                            connection: ConnectionTo<Client>| {
                    let mcp_servers = match session_mcp_servers(&request.mcp_servers) {
                        Ok(servers) => servers,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    let cwd = request.cwd.0.clone();
                    let session_id = request.session_id.clone();
                    let replay_from = request.replay_from.clone();
                    // A live session's options are an actor read. Spawning the
                    // whole resume keeps that round trip off the dispatch loop,
                    // where it would delay the next inbound request.
                    let resume_connection = connection.clone();
                    let resume_manager = manager.clone();
                    if connection
                        .spawn(async move {
                            match resume_manager
                                .resume_session(
                                    cwd,
                                    session_id,
                                    replay_from,
                                    resume_connection,
                                    mcp_servers,
                                )
                                .await
                            {
                                Ok(response) => drop(responder.respond(response)),
                                Err(error) => drop(responder.respond_with_error(error)),
                            }
                            Ok(())
                        })
                        .is_err()
                    {
                        debug!("failed to spawn session/resume task");
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let manager = manager.clone();
                async move |request: schema::SetSessionConfigOptionRequest,
                            responder: Responder<schema::SetSessionConfigOptionResponse>,
                            connection: ConnectionTo<Client>| {
                    let reply = match manager.set_config_option(
                        &request.session_id,
                        &request.config_id,
                        &request.value,
                    ) {
                        Ok(reply) => reply,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    // The actor answers without awaiting the host, but the
                    // reply still crosses a task boundary. Spawn so a busy
                    // dispatch loop cannot serialize every session behind it.
                    if connection
                        .spawn(async move {
                            match reply.await {
                                Ok(Ok(options)) => {
                                    drop(responder.respond(
                                        schema::SetSessionConfigOptionResponse::new(options),
                                    ))
                                }
                                Ok(Err(error)) => {
                                    drop(responder.respond_with_error(set_config_error(error)));
                                }
                                Err(_) => drop(
                                    responder.respond_with_error(internal("session actor stopped")),
                                ),
                            }
                            Ok(())
                        })
                        .is_err()
                    {
                        debug!("failed to spawn session/set_config_option task");
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let manager = manager.clone();
                async move |request: schema::CloseSessionRequest,
                            responder: Responder<schema::CloseSessionResponse>,
                            _connection: ConnectionTo<Client>| {
                    manager.close_session(&request.session_id).await;
                    responder.respond(schema::CloseSessionResponse::new())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let manager = manager.clone();
                async move |request: schema::DeleteSessionRequest,
                            responder: Responder<schema::DeleteSessionResponse>,
                            _connection: ConnectionTo<Client>| {
                    match manager.delete_session(&request.session_id).await {
                        Ok(()) => responder.respond(schema::DeleteSessionResponse::new()),
                        Err(error) => responder.respond_with_error(error),
                    }
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let manager = manager.clone();
                async move |request: schema::PromptRequest,
                            responder: Responder<schema::PromptResponse>,
                            connection: ConnectionTo<Client>| {
                    let session_id = request.session_id.clone();
                    let cwd = match manager.handle(&session_id) {
                        Ok(handle) => handle.cwd,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    // ACP validates the key's shape in the schema. Taking it as
                    // a string keeps the actor cache free of protocol types.
                    let key = request
                        .idempotency_key
                        .as_ref()
                        .map(|key| key.as_str().to_string());
                    // Read the key before anything else for a keyed prompt: the
                    // actor is the authority, but a retry must not write its
                    // images into the workspace only to discard them. An
                    // unkeyed prompt skips this round trip.
                    if let Some(key) = key.as_deref()
                        && let Some(existing) = manager.inserted_for_key(&session_id, key).await?
                    {
                        return responder.respond(schema::PromptResponse::new(existing));
                    }
                    let message_id = manager.next_message_id("user");
                    let image_stem = format!("{}-{}", session_id.0, message_id.0);
                    let text = match prompt_text(&request.prompt, &cwd, &image_stem) {
                        Ok(text) => text,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    let steer = manager.support().steer_prompts
                        || request
                            .meta
                            .as_ref()
                            .and_then(|meta| meta.get("tact"))
                            .and_then(|tact| tact.get("steer"))
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(false);
                    let echoed = match manager
                        .submit_prompt(&session_id, text, message_id.clone(), key, steer)
                        .await
                    {
                        Ok(echoed) => echoed,
                        Err(error) => return responder.respond_with_error(error),
                    };
                    // A retried key was already inserted. ACP says the retry
                    // must answer with that message's id and insert nothing, so
                    // the user-message echo and the command list are skipped
                    // too: re-sending them would show the prompt twice.
                    let message_id = match echoed {
                        Some(existing) => existing,
                        None => {
                            // A v2 prompt response means "inserted", not
                            // "finished".
                            responder.respond(schema::PromptResponse::new(message_id.clone()))?;
                            let _ = send_update(
                                &connection,
                                &session_id,
                                schema::SessionUpdate::UserMessage(
                                    schema::UserMessage::new(message_id.clone())
                                        .content(request.prompt.clone()),
                                ),
                            );
                            // A client subscribes to session updates while
                            // handling the session/new response, so the command
                            // list sent before that response can be missed and
                            // its `/` menu stays empty. Send it again once a
                            // prompt proves the subscription is live.
                            let _ = send_update(
                                &connection,
                                &session_id,
                                schema::SessionUpdate::AvailableCommandsUpdate(
                                    schema::AvailableCommandsUpdate::new(available_commands(
                                        &available_skills(&cwd),
                                    )),
                                ),
                            );
                            return Ok(());
                        }
                    };
                    responder.respond(schema::PromptResponse::new(message_id))?;
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            {
                let manager = manager.clone();
                async move |notification: schema::CancelSessionNotification,
                            _connection: ConnectionTo<Client>| {
                    manager.cancel(&notification.session_id);
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_to(transport)
        .await;

    manager.shutdown_all().await;
    result.map_err(|error| anyhow::anyhow!("ACP connection failed: {error}"))
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}

#[derive(Clone)]
struct SessionManager {
    inner: Arc<ManagerInner>,
}

struct ManagerInner {
    sessions: Mutex<HashMap<schema::SessionId, SessionHandle>>,
    /// Workspace each session id was opened in. `session/delete` carries no
    /// cwd, and a session that is no longer live has no handle to read one
    /// from; this is the lookup that keeps the delete on the session's own
    /// store instead of the process directory.
    known_roots: Mutex<HashMap<schema::SessionId, PathBuf>>,
    lock_registry: Arc<SessionLockRegistry>,
    next_message: Arc<AtomicU64>,
    config_error: Option<String>,
    /// Connection-scoped, captured once in `initialize`. ACP has one
    /// connection per process, so this is not per session.
    elicitation_form: AtomicBool,
    /// Whether the client advertised `session.promptSuggestions`. Suggestions
    /// must not be sent to a client that did not opt in.
    prompt_suggestions: AtomicBool,
    /// Whether the client can steer a running turn with a second prompt.
    steer_prompts: AtomicBool,
    /// Whether the client renders child sessions, also from `initialize`. A
    /// `OnceLock` rather than an atomic because there is no meaningful "unset"
    /// value to publish: before `initialize` no session exists.
    child_sessions: OnceLock<bool>,
}

/// Address for one live session. Immutable after creation, so the manager can
/// clone it freely without owning state.
#[derive(Clone)]
struct SessionHandle {
    id: schema::SessionId,
    /// The cwd the session was opened with. Read back on live resume to reject
    /// a mismatched directory.
    cwd: PathBuf,
    commands: mpsc::UnboundedSender<SessionCommand>,
}

/// Everything `initialize` settled about the client, carried to each session.
///
/// Read once at session creation rather than on demand: it is connection
/// state, and a session's actor must never re-read the connection.
#[derive(Clone, Copy, Debug)]
struct ClientSupport {
    /// The client advertised form elicitation.
    elicitation_form: bool,
    /// The client advertised `session.promptSuggestions`.
    prompt_suggestions: bool,
    /// The client can steer a running turn with a second `session/prompt`.
    steer_prompts: bool,
    /// The client renders ACP v2 child sessions.
    child_sessions: bool,
}

/// Whether the client that sent `initialize` renders child sessions.
///
/// ACP tells clients to ignore updates they do not understand, but T3 renders
/// every unrecognised `sessionUpdate` as an `Unsupported ACP update` tool card
/// in the middle of the transcript. Its ACP driver normalizes a fixed set of
/// kinds and `subagent_update` is not in that set (the child-session extraction
/// it does have is gated to its Claude flavor), so announcing a child session to
/// T3 costs every subagent two junk cards.
///
/// The implementation name is the only signal available: ACP v2 has no
/// capability for child sessions, and T3 sends no `_meta` that could carry one.
/// This repo already keys behaviour on T3 elsewhere (`t3_user_request`,
/// `t3_safe_config_command_names`), so the same check is used here instead of
/// inventing a private capability T3 would ignore.
///
/// Delete this gate once T3 handles `subagent_update` for non-Claude agents.
fn client_renders_child_sessions(client: &schema::Implementation) -> bool {
    client.name != T3_CLIENT_NAME
}

fn client_can_steer(
    client: &schema::Implementation,
    capabilities: &schema::ClientCapabilities,
) -> bool {
    capabilities
        .meta
        .as_ref()
        .and_then(|meta| meta.get("tact"))
        .and_then(|tact| tact.get("steering"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
        || client.name == T3_CLIENT_NAME
}

fn steering_capability_meta() -> schema::Meta {
    let mut meta = schema::Meta::new();
    meta.insert("tact".to_string(), serde_json::json!({ "steering": true }));
    meta
}

/// The `name` T3 puts in `initialize.info`.
const T3_CLIENT_NAME: &str = "t3-code";

impl ManagerInner {
    fn support(&self) -> ClientSupport {
        ClientSupport {
            elicitation_form: self.elicitation_form.load(Ordering::Acquire),
            prompt_suggestions: self.prompt_suggestions.load(Ordering::Acquire),
            steer_prompts: self.steer_prompts.load(Ordering::Acquire),
            // `initialize` runs once per connection, so the first answer is the
            // one every session gets. A client that never identified itself
            // keeps the full protocol behaviour.
            child_sessions: self.child_sessions.get().copied().unwrap_or(true),
        }
    }
}

impl SessionManager {
    fn new(config_error: Option<String>) -> Self {
        let lock_registry = SessionLockRegistry::new();
        lock_registry.spawn_exit_listener();
        Self {
            inner: Arc::new(ManagerInner {
                sessions: Mutex::new(HashMap::new()),
                known_roots: Mutex::new(HashMap::new()),
                lock_registry,
                next_message: Arc::new(AtomicU64::new(1)),
                config_error,
                elicitation_form: AtomicBool::new(false),
                prompt_suggestions: AtomicBool::new(false),
                steer_prompts: AtomicBool::new(false),
                child_sessions: OnceLock::new(),
            }),
        }
    }

    fn set_elicitation_form(&self, form: bool) {
        self.inner.elicitation_form.store(form, Ordering::Release);
    }

    fn set_prompt_suggestions(&self, supported: bool) {
        self.inner
            .prompt_suggestions
            .store(supported, Ordering::Release);
    }

    fn set_steer_prompts(&self, supported: bool) {
        self.inner.steer_prompts.store(supported, Ordering::Release);
    }

    fn set_child_sessions(&self, child_sessions: bool) {
        // A duplicate `initialize` must not rewrite an answer sessions were
        // already created from.
        let _ = self.inner.child_sessions.set(child_sessions);
    }

    /// What `initialize` learned about this client.
    fn support(&self) -> ClientSupport {
        self.inner.support()
    }

    fn ensure_config(&self) -> Result<(), Error> {
        match &self.inner.config_error {
            Some(error) => Err(internal(format!(
                "Tact configuration could not be loaded: {error}"
            ))),
            None => Ok(()),
        }
    }

    fn next_message_id(&self, kind: &str) -> schema::MessageId {
        let value = self.inner.next_message.fetch_add(1, Ordering::Relaxed);
        schema::MessageId::new(format!("{kind}-{value}"))
    }

    /// Immutable lookup. Returns a full handle so callers never reconstruct
    /// one field by field.
    fn handle(&self, session_id: &schema::SessionId) -> Result<SessionHandle, Error> {
        self.live_handle(session_id)
            .ok_or_else(|| session_not_found(session_id))
    }

    fn live_handle(&self, session_id: &schema::SessionId) -> Option<SessionHandle> {
        self.inner
            .sessions
            .lock()
            .expect("session map poisoned")
            .get(session_id)
            .cloned()
    }

    /// Read the initial option state from global config. `HostSession::start`
    /// returns before bootstrap finishes, so setup responses must advertise
    /// from config rather than from the built agent.
    fn initial_state(&self) -> Result<SessionState, Error> {
        let settings = tact::config::try_settings()
            .ok_or_else(|| internal("Tact configuration is not installed"))?;
        Ok(SessionState::from_settings(&settings))
    }

    async fn new_session(
        &self,
        cwd: PathBuf,
        connection: ConnectionTo<Client>,
        mcp_servers: Vec<(String, tact::mcp::McpProjectConfig)>,
    ) -> Result<schema::NewSessionResponse, Error> {
        self.ensure_config()?;
        let state = self.initial_state()?;
        let options = state.config_options();
        let skill_cwd = cwd.clone();
        let session_id = self
            .start_host(
                cwd,
                connection.clone(),
                SessionSelection::New,
                state,
                self.support(),
                mcp_servers,
            )
            .await?;
        let commands = available_commands(&available_skills(&skill_cwd));
        // A client that shows a `/` menu learns about commands from the
        // notification, not the setup response: T3 reads the response only when
        // probing a provider and listens for this update on a real session. The
        // response still carries the list, because that is the protocol's
        // stated place for it.
        send_update(
            &connection,
            &session_id,
            schema::SessionUpdate::AvailableCommandsUpdate(schema::AvailableCommandsUpdate::new(
                commands.clone(),
            )),
        )?;
        // A new ACP session starts idle. Sending an idle here would be a
        // second, spurious turn boundary for the client.
        Ok(schema::NewSessionResponse::new(session_id)
            .config_options(options)
            .available_commands(commands))
    }

    async fn resume_session(
        &self,
        cwd: PathBuf,
        session_id: schema::SessionId,
        replay_from: Option<schema::ReplayFrom>,
        connection: ConnectionTo<Client>,
        mcp_servers: Vec<(String, tact::mcp::McpProjectConfig)>,
    ) -> Result<schema::ResumeSessionResponse, Error> {
        self.ensure_config()?;
        let replay = match replay_from {
            None => false,
            Some(schema::ReplayFrom::Start(_)) => true,
            Some(schema::ReplayFrom::Other(other)) => {
                return Err(invalid_params(format!(
                    "unsupported replay cursor `{}`",
                    other.type_
                )));
            }
            Some(_) => {
                return Err(invalid_params("unsupported replay cursor"));
            }
        };

        if let Some(handle) = self.live_handle(&session_id) {
            if handle.cwd != cwd {
                return Err(invalid_params(
                    "session cwd does not match the live session",
                ));
            }
            let options = self.config_options_of(&handle).await?;
            if replay {
                replay_history(&connection, &handle.id, &handle.cwd).await?;
                send_update(
                    &connection,
                    &handle.id,
                    schema::SessionUpdate::ReplayComplete(schema::ReplayComplete::new()),
                )?;
            }
            let commands = available_commands(&available_skills(&handle.cwd));
            send_update(
                &connection,
                &handle.id,
                schema::SessionUpdate::AvailableCommandsUpdate(
                    schema::AvailableCommandsUpdate::new(commands.clone()),
                ),
            )?;
            send_update(&connection, &handle.id, idle(None))?;
            return Ok(schema::ResumeSessionResponse::new()
                .config_options(options)
                .available_commands(commands));
        }

        let state = self.initial_state()?;
        let options = state.config_options();
        let skill_cwd = cwd.clone();
        // A resume of a session this workspace no longer has is `-32002`, not a
        // fresh session. Opening a host inserts the row when it is missing
        // (`ensure_session_row`), so the check has to happen before that: a
        // client that deleted a thread and then resumed a stale id would
        // otherwise be told the thread came back with an empty transcript.
        //
        // Only an unknown id is refused. A session whose transcript is empty
        // because nothing was ever prompted is a live session the client is
        // resuming, and it must open normally.
        let store = open_session_store(&TactPath::new(cwd.clone())).await?;
        let known = store
            .session_exists(session_id.0.as_ref())
            .await
            .map_err(|error| internal(format!("failed to look up session: {error:#}")))?;
        if !known {
            return Err(session_not_found(&session_id));
        }
        let actual = self
            .start_host(
                cwd,
                connection.clone(),
                SessionSelection::Resume(session_id.to_string()),
                state,
                self.support(),
                mcp_servers,
            )
            .await?;
        if actual != session_id {
            return Err(internal(format!(
                "resumed session id changed from `{session_id}` to `{actual}`"
            )));
        }
        if replay {
            replay_history(&connection, &session_id, &skill_cwd).await?;
            send_update(
                &connection,
                &session_id,
                schema::SessionUpdate::ReplayComplete(schema::ReplayComplete::new()),
            )?;
        }
        // Resume keeps its idle: T3 races it against a two second replay gap
        // and uses the idle to learn that the session settled.
        let commands = available_commands(&available_skills(&skill_cwd));
        send_update(
            &connection,
            &session_id,
            schema::SessionUpdate::AvailableCommandsUpdate(schema::AvailableCommandsUpdate::new(
                commands.clone(),
            )),
        )?;
        send_update(&connection, &session_id, idle(None))?;
        Ok(schema::ResumeSessionResponse::new()
            .config_options(options)
            .available_commands(commands))
    }

    async fn fork_session(
        &self,
        cwd: PathBuf,
        source_id: schema::SessionId,
        connection: ConnectionTo<Client>,
        mcp_servers: Vec<(String, tact::mcp::McpProjectConfig)>,
    ) -> Result<schema::ForkSessionResponse, Error> {
        self.ensure_config()?;
        let store = open_session_store(&TactPath::new(cwd.clone())).await?;
        let messages = store
            .load_agent_session(source_id.0.as_ref())
            .await
            .map_err(|error| internal(format!("failed to load source session: {error:#}")))?;
        if messages.is_empty() {
            return Err(invalid_params("session to fork has no stored transcript"));
        }
        let new_id = uuid::Uuid::new_v4().to_string();
        store
            .create_session(&new_id, &cwd.to_string_lossy(), source_id.0.as_ref())
            .await
            .map_err(|error| internal(format!("failed to create forked session: {error:#}")))?;
        for (ordinal, message) in messages.iter().enumerate() {
            store
                .append_agent_message(&new_id, message, ordinal as i64)
                .await
                .map_err(|error| {
                    internal(format!("failed to copy forked session message: {error:#}"))
                })?;
        }
        let state = self.initial_state()?;
        let options = state.config_options();
        let skill_cwd = cwd.clone();
        let actual = self
            .start_host(
                cwd,
                connection,
                SessionSelection::Resume(new_id.clone()),
                state,
                self.support(),
                mcp_servers,
            )
            .await?;
        let commands = available_commands(&available_skills(&skill_cwd));
        Ok(schema::ForkSessionResponse::new(actual)
            .config_options(options)
            .available_commands(commands))
    }

    /// The live-session options read. Only called from the spawned resume
    /// task, never from the dispatch loop.
    async fn config_options_of(
        &self,
        handle: &SessionHandle,
    ) -> Result<Vec<schema::SessionConfigOption>, Error> {
        let (reply, reply_rx) = oneshot::channel();
        handle
            .commands
            .send(SessionCommand::ConfigOptions { reply })
            .map_err(|_| internal("session driver is closed"))?;
        reply_rx
            .await
            .map_err(|_| internal("session actor stopped"))
    }

    async fn start_host(
        &self,
        cwd: PathBuf,
        connection: ConnectionTo<Client>,
        selection: SessionSelection,
        state: SessionState,
        support: ClientSupport,
        mcp_servers: Vec<(String, tact::mcp::McpProjectConfig)>,
    ) -> Result<schema::SessionId, Error> {
        let tact_path = TactPath::new(cwd.clone());
        let store = open_session_store(&tact_path).await?;
        let config = HostSessionConfig {
            tact_path,
            work_dir: cwd.clone(),
            session: selection,
            prompt_suggestions: support.prompt_suggestions,
            session_store: store,
            lock_registry: self.inner.lock_registry.clone(),
            progress_capacity: PROGRESS_CAPACITY,
            account_polling: false,
            extra_mcp_servers: mcp_servers,
        };
        let host = HostSession::start(config)
            .await
            .map_err(|error| internal(format!("failed to start session: {error}")))?;
        let session_id = schema::SessionId::new(host.session_id().to_string());
        let (commands, command_rx) = mpsc::unbounded_channel();
        let handle = SessionHandle {
            id: session_id.clone(),
            cwd: cwd.clone(),
            commands: commands.clone(),
        };
        self.inner
            .sessions
            .lock()
            .expect("session map poisoned")
            .insert(session_id.clone(), handle);
        self.inner
            .known_roots
            .lock()
            .expect("session roots poisoned")
            .insert(session_id.clone(), cwd.clone());
        spawn_actor(
            host,
            session_id.clone(),
            cwd.clone(),
            connection,
            commands,
            command_rx,
            self.inner.next_message.clone(),
            state,
            support,
        );
        info!(%session_id, "ACP session started");
        Ok(session_id)
    }

    /// Hand a prompt to the actor. A slash command is a session action, not a
    /// model turn, so the actor decides which it is; the manager only routes.
    /// Hand a prompt to the actor. A slash command is a session action, not a
    /// model turn, so the actor decides which it is; the manager only routes.
    ///
    /// The reply is what the request handler responds with: `Ok(Some(id))` when
    /// an `idempotencyKey` was already inserted (nothing was submitted), and
    /// `Ok(None)` when the prompt was inserted under `message_id`. The caller
    /// must not invent an answer on its own, because the actor owns the key map.
    async fn submit_prompt(
        &self,
        session_id: &schema::SessionId,
        text: String,
        message_id: schema::MessageId,
        key: Option<String>,
        steer: bool,
    ) -> Result<Option<schema::MessageId>, Error> {
        let (reply, reply_rx) = oneshot::channel();
        self.handle(session_id)?
            .commands
            .send(SessionCommand::Prompt {
                text,
                message_id,
                key,
                steer,
                reply,
            })
            .map_err(|_| internal("session driver is closed"))?;
        reply_rx
            .await
            .map_err(|_| internal("session actor stopped"))?
            .map_err(internal)
    }

    /// The message an `idempotencyKey` already inserted, if any.
    ///
    /// A read, not the authority: `insert_prompt` re-checks under the actor so
    /// two concurrent retries cannot both insert. This exists so a retried
    /// keyed prompt can be answered before its images are written.
    async fn inserted_for_key(
        &self,
        session_id: &schema::SessionId,
        key: &str,
    ) -> Result<Option<schema::MessageId>, Error> {
        let (reply, reply_rx) = oneshot::channel();
        self.handle(session_id)?
            .commands
            .send(SessionCommand::LookupPromptKey {
                key: key.to_string(),
                reply,
            })
            .map_err(|_| internal("session driver is closed"))?;
        reply_rx
            .await
            .map_err(|_| internal("session actor stopped"))
    }

    fn set_config_option(
        &self,
        session_id: &schema::SessionId,
        config_id: &schema::SessionConfigId,
        value: &schema::SessionConfigOptionValue,
    ) -> Result<oneshot::Receiver<Result<Vec<schema::SessionConfigOption>, SetConfigFailure>>, Error>
    {
        let id = config_id.0.as_ref();
        if !matches!(
            id,
            MODEL_CONFIG_ID | PERMISSION_CONFIG_ID | THOUGHT_LEVEL_CONFIG_ID
        ) {
            return Err(invalid_params(format!(
                "unknown config option `{config_id}`"
            )));
        }
        let schema::SessionConfigOptionValue::Id { value } = value else {
            return Err(invalid_params(format!(
                "config option `{config_id}` requires a string id value"
            )));
        };
        let handle = self.handle(session_id)?;
        let (reply, reply_rx) = oneshot::channel();
        handle
            .commands
            .send(SessionCommand::SetConfig {
                config_id: id.to_string(),
                value: value.0.to_string(),
                reply,
            })
            .map_err(|_| internal("session driver is closed"))?;
        Ok(reply_rx)
    }

    fn cancel(&self, session_id: &schema::SessionId) {
        if let Ok(handle) = self.handle(session_id) {
            let _ = handle.commands.send(SessionCommand::Cancel);
        }
    }

    async fn close_session(&self, session_id: &schema::SessionId) {
        let handle = self
            .inner
            .sessions
            .lock()
            .expect("session map poisoned")
            .remove(session_id);
        let Some(handle) = handle else {
            return;
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        if handle
            .commands
            .send(SessionCommand::Close(reply_tx))
            .is_ok()
        {
            match tokio::time::timeout(CLOSE_TIMEOUT, reply_rx).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(error))) => warn!(%session_id, %error, "session close failed"),
                Ok(Err(_)) => warn!(%session_id, "session close reply dropped"),
                Err(_) => warn!(%session_id, "session close timed out"),
            }
        }
    }

    /// Delete one stored session.
    ///
    /// A live session is closed first, and its cwd is read before that: the
    /// workspace is what locates the store, and closing removes the handle that
    /// carries it. Deleting the row under a running host would otherwise leave
    /// its driver writing into a session the client can no longer see.
    async fn delete_session(&self, session_id: &schema::SessionId) -> Result<(), Error> {
        self.ensure_config()?;
        let cwd = match self.live_handle(session_id) {
            Some(handle) => {
                self.close_session(session_id).await;
                handle.cwd
            }
            None => match self
                .inner
                .known_roots
                .lock()
                .expect("session roots poisoned")
                .get(session_id)
                .cloned()
            {
                Some(cwd) => cwd,
                None => std::env::current_dir()
                    .map_err(|error| internal(format!("failed to resolve cwd: {error}")))?,
            },
        };
        let store = open_session_store(&TactPath::new(cwd)).await?;
        store
            .delete_session(session_id.0.as_ref())
            .await
            .map_err(|error| internal(format!("failed to delete session: {error:#}")))?;
        self.inner
            .known_roots
            .lock()
            .expect("session roots poisoned")
            .remove(session_id);
        Ok(())
    }

    async fn list_sessions(&self, cwd: Option<PathBuf>) -> Result<Vec<schema::SessionInfo>, Error> {
        self.ensure_config()?;
        let cwd = match cwd {
            Some(cwd) => cwd,
            None => std::env::current_dir()
                .map_err(|error| internal(format!("failed to resolve cwd: {error}")))?,
        };
        let tact_path = TactPath::new(cwd.clone());
        let store = open_session_store(&tact_path).await?;
        let summaries = store
            .list_sessions_filtered(SessionListQuery {
                root_dir: Some(tact_path.workdir().display().to_string()),
                archive: ArchiveFilter::Active,
                search: None,
            })
            .await
            .map_err(|error| internal(format!("failed to list sessions: {error:#}")))?;
        {
            let mut roots = self
                .inner
                .known_roots
                .lock()
                .expect("session roots poisoned");
            for summary in &summaries {
                roots
                    .entry(schema::SessionId::new(summary.id.clone()))
                    .or_insert_with(|| cwd.clone());
            }
        }
        Ok(summaries
            .into_iter()
            .map(|summary| {
                schema::SessionInfo::new(summary.id, cwd.clone())
                    .title(summary.title)
                    .updated_at(summary.updated_at.to_rfc3339())
            })
            .collect())
    }

    async fn shutdown_all(&self) {
        let handles: Vec<SessionHandle> = self
            .inner
            .sessions
            .lock()
            .expect("session map poisoned")
            .drain()
            .map(|(_, handle)| handle)
            .collect();
        for handle in handles {
            let (reply_tx, reply_rx) = oneshot::channel();
            if handle
                .commands
                .send(SessionCommand::Close(reply_tx))
                .is_ok()
            {
                let _ = tokio::time::timeout(CLOSE_TIMEOUT, reply_rx).await;
            }
        }
    }
}

/// One select-valued session config option with an explicit in-flight overlay.
///
/// `applied` is what the runtime last reported, `requested` is what the client
/// last asked for, and `sent` marks the value already handed to the host. Three
/// states instead of a second boolean: "queued behind a turn", "sent, awaiting
/// the runtime's report", and "settled" are each representable once, so a
/// confirmation and an unrelated report cannot be confused.
#[derive(Clone, Debug)]
struct SelectOption {
    id: &'static str,
    name: &'static str,
    description: Option<&'static str>,
    category: Option<schema::SessionConfigOptionCategory>,
    applied: String,
    requested: Option<String>,
    sent: Option<String>,
    candidates: Vec<String>,
}

impl SelectOption {
    fn shown(&self) -> &str {
        self.requested.as_deref().unwrap_or(&self.applied)
    }

    fn accepts(&self, value: &str) -> bool {
        self.candidates.iter().any(|candidate| candidate == value)
    }

    fn to_acp(&self) -> schema::SessionConfigOption {
        let shown = self.shown();
        let mut values = Vec::with_capacity(self.candidates.len() + 1);
        // Defensive: ACP requires the current value to be one of the values, so
        // a writer cannot produce an option the client would reject.
        if !self.candidates.iter().any(|candidate| candidate == shown) {
            values.push(schema::SessionConfigSelectOption::new(
                shown.to_string(),
                shown.to_string(),
            ));
        }
        values.extend(
            self.candidates
                .iter()
                .map(|value| schema::SessionConfigSelectOption::new(value.clone(), value.clone())),
        );
        let option =
            schema::SessionConfigOption::select(self.id, self.name, shown.to_string(), values);
        match (self.description, &self.category) {
            (None, None) => option,
            (None, Some(category)) => option.category(category.clone()),
            (Some(description), None) => option.description(Some(description.to_string())),
            (Some(description), Some(category)) => option
                .description(Some(description.to_string()))
                .category(category.clone()),
        }
    }

    /// Returns whether the advertised value moved.
    fn begin_request(&mut self, value: String) -> bool {
        let changed = value != self.shown();
        self.requested = Some(value);
        changed
    }

    /// The runtime's report. Returns true when the client needs a
    /// `config_option_update`: the advertised value moved, or a queued change
    /// was confirmed. Only a matching report clears the overlay, because the
    /// runtime reports the same field for other reasons mid-turn.
    fn commit(&mut self, reported: String) -> bool {
        let advertised = self.shown().to_string();
        let applied_before = self.applied.clone();
        self.applied = reported.clone();
        let confirmed = self.requested.as_deref() == Some(reported.as_str());
        if confirmed {
            self.requested = None;
            self.sent = None;
        }
        advertised != self.shown() || (confirmed && applied_before != self.applied)
    }
}

/// The permission-mode option. Tact's `PermissionMode` labels are its values,
/// and the ids are the same three strings the config file uses.
const PERMISSION_CONFIG_ID: &str = "permission_mode";
/// The reasoning-effort option, shown by clients as a reasoning control.
const THOUGHT_LEVEL_CONFIG_ID: &str = "thought_level";
/// The single plan id this adapter uses, so each task-list update replaces the
/// previous checklist rather than accumulating plans.
const TACT_PLAN_ID: &str = "tasks";

/// What [`plan_message`] decided an incoming task list means to the client.
///
/// The three cases are separate because they are three different conclusions,
/// not one "changed" flag: a plan the client already shows must not be re-sent,
/// a plan that emptied out must be *removed* rather than replaced by an empty
/// list, and only the remaining case is an ordinary content change.
enum PlanMessage {
    /// The client already shows this exact list.
    Unchanged,
    /// The list is now empty and the client shows a plan, so drop it.
    Remove,
    /// Send the list as the plan's new contents.
    Replace,
}

/// Decide what to tell the client about `next`.
///
/// `current` is the plan the client shows, or `None` when none was published.
/// An empty list is only a removal when something is showing: a client that
/// never saw this plan has nothing to drop, and ACP's own `plan_removed` is a
/// removal notice for a plan identified by id, not a way to say "no tasks".
fn plan_message(
    current: Option<&[(String, schema::PlanEntryStatus)]>,
    next: &[(String, schema::PlanEntryStatus)],
) -> PlanMessage {
    match current {
        Some(current) if current == next => PlanMessage::Unchanged,
        Some(_) if next.is_empty() => PlanMessage::Remove,
        None if next.is_empty() => PlanMessage::Unchanged,
        _ => PlanMessage::Replace,
    }
}

/// Tact's task snapshots as the `(content, status)` pairs a plan entry needs.
///
/// The pair is the comparison key as well as the content: two task lists that
/// produce the same pairs look identical to the client, so there is no reason
/// to send the second one.
fn plan_entries(tasks: &[TaskSnapshot]) -> Vec<(String, schema::PlanEntryStatus)> {
    tasks
        .iter()
        .map(|task| {
            (
                task.subject.clone(),
                match task.status {
                    TaskStatusSnapshot::Pending => schema::PlanEntryStatus::Pending,
                    TaskStatusSnapshot::InProgress => schema::PlanEntryStatus::InProgress,
                    TaskStatusSnapshot::Completed => schema::PlanEntryStatus::Completed,
                },
            )
        })
        .collect()
}

/// The entries a client should hold for this snapshot.
///
/// A task list with nothing left to do is not a plan the client should keep
/// showing: the TUI hides its task panel under the same rule, and ACP has one
/// stable plan id whose only dismissal is `plan_removed`. Returning an empty
/// list here lets `publish_plan` retire the plan once the last open task
/// completes, while still carrying completed steps alongside open ones during
/// a run.
fn plan_entries_for_client(tasks: &[TaskSnapshot]) -> Vec<(String, schema::PlanEntryStatus)> {
    let has_open = tasks.iter().any(|task| {
        matches!(
            task.status,
            TaskStatusSnapshot::Pending | TaskStatusSnapshot::InProgress
        )
    });
    if has_open {
        plan_entries(tasks)
    } else {
        Vec::new()
    }
}

/// `_meta` key carrying the structured Goal list beside the Goal notice text.
///
/// ACP has no Goal update, and a Plan cannot hold one: a `PlanEntry` is a step
/// with three statuses, while a Goal is a durable intention with ten. So the
/// notice stays the surface, and this key is the machine-readable copy a client
/// that recognizes it can draw a native panel from. ACP asks for a namespaced
/// key; this one is namespaced by the adapter name rather than a domain Tact
/// does not own. If the payload ever needs a shape it cannot grow into, use a
/// new key instead of redefining this one.
const GOALS_META_KEY: &str = "tact/goals";
/// Workspace-relative directory prompt images are written to.
const ACP_IMAGE_DIR: &str = ".tact-acp-images";
/// How long a non-turn slash command may take to produce its answer.
///
/// These are answered from shared snapshots, so the wait is one channel hop;
/// the bound exists only so a command that emits nothing cannot leave the
/// client's prompt open forever.
const COMMAND_SETTLE_TIMEOUT: Duration = Duration::from_millis(750);
/// Give the client a moment to auto-answer a permission before announcing
/// `requires_action`; otherwise every auto-approved tool leaves a stale row.
const REQUIRES_ACTION_DELAY: Duration = Duration::from_millis(300);
/// Extra user-turn continuations the adapter may submit after Tact's own
/// in-kernel continuation budget (`MAX_CONTINUATION_ATTEMPTS`) is exhausted.
/// Kept small: each one is a real model request, and a response that keeps
/// truncating after this many pauses is better reported than retried forever.
const MAX_OUTPUT_CONTINUATIONS: u32 = 3;
/// Extra continuation attempts when a turn fails without producing any
/// visible answer (network error, empty turn, or only reasoning). Smaller
/// than the truncation budget: most permanent failures reach this arm too,
/// so the retry is a second chance, not a loop.
const MAX_EMPTY_REPLY_CONTINUATIONS: u32 = 2;
/// Prompt for an attempt that produced no visible answer. Distinct from the
/// output-limit prompt: there is no partial answer to resume, only a request
/// for the answer the failed attempt never wrote.
const EMPTY_REPLY_CONTINUATION_MESSAGE: &str = "The previous attempt ended without producing an answer. \
Write the complete answer now; do not repeat the reasoning, and do not repeat a tool call whose \
effect is already reflected in the conversation.";

/// Delay before an automatic continuation. It grows per attempt so a provider
/// rate limit, a client backlog, or the user's own next prompt has time to
/// settle before another request is sent. Attempts are 1-based.
fn output_continuation_delay(attempt: u32) -> Duration {
    match attempt {
        0 | 1 => Duration::from_secs(2),
        2 => Duration::from_secs(4),
        _ => Duration::from_secs(8),
    }
}
// The two shapes a thought control can take (effort tier vs token budget) and
// the tier ladders each model offers live in `tact_host::thought`, so this
// adapter, the TUI picker, and the desktop chip cannot disagree about a model.

/// Every config option this adapter serves, in the order the client sees them.
#[derive(Debug)]
struct SessionState {
    model: SelectOption,
    permission: SelectOption,
    thought: SelectOption,
    thought_kind: ThoughtKind,
}

impl SessionState {
    fn from_settings(settings: &tact::config::ResolvedConfig) -> Self {
        let applied = if settings.agent.model.trim().is_empty() {
            settings.llm.model.clone()
        } else {
            settings.agent.model.clone()
        };
        let mut models = settings.llm.models.clone();
        if !models.iter().any(|candidate| candidate == &applied) {
            models.insert(0, applied.clone());
        }
        let (thought, thought_kind) = thought_option(settings, &applied);
        Self {
            model: SelectOption {
                id: MODEL_CONFIG_ID,
                name: "Model",
                description: None,
                category: Some(schema::SessionConfigOptionCategory::Model),
                applied,
                requested: None,
                sent: None,
                candidates: models,
            },
            permission: SelectOption {
                id: PERMISSION_CONFIG_ID,
                name: "Permission mode",
                description: Some("What Tact may do without asking"),
                // T3 treats a `mode`-category select as its plan-mode toggle,
                // and only a mode option makes that toggle settable on v2.
                category: Some(schema::SessionConfigOptionCategory::Mode),
                applied: settings.permission_mode.as_str().to_string(),
                requested: None,
                sent: None,
                candidates: PermissionMode::ALL
                    .iter()
                    .map(|mode| mode.as_str().to_string())
                    .collect(),
            },
            thought,
            thought_kind,
        }
    }

    fn config_options(&self) -> Vec<schema::SessionConfigOption> {
        vec![
            self.model.to_acp(),
            self.permission.to_acp(),
            self.thought.to_acp(),
        ]
    }

    fn option_mut(&mut self, config_id: &str) -> Option<&mut SelectOption> {
        match config_id {
            MODEL_CONFIG_ID => Some(&mut self.model),
            PERMISSION_CONFIG_ID => Some(&mut self.permission),
            THOUGHT_LEVEL_CONFIG_ID => Some(&mut self.thought),
            _ => None,
        }
    }

    /// Rebuild the thought-level option for the model that was just applied.
    ///
    /// A model switch can change the tier set (an effort model became a budget
    /// model, or the profile changed), so the option cannot be built once at
    /// setup. A pending request survives only if the new model still offers it.
    fn rebuild_thought(&mut self, model: &str) {
        let Some(settings) = tact::config::try_settings() else {
            return;
        };
        let (mut thought, kind) = thought_option(&settings, model);
        thought.applied = current_thought_value(&thought.candidates, kind, None);
        if let Some(requested) = self.thought.requested.clone()
            && thought.candidates.iter().any(|value| value == &requested)
        {
            thought.requested = Some(requested);
        }
        self.thought = thought;
        self.thought_kind = kind;
    }

    /// Settle the thought option from the runtime's report.
    ///
    /// `ModelInfo` carries both possible shapes; only the one this model uses
    /// is meaningful, and an absent value means the model runs with thinking
    /// off.
    fn commit_thought(&mut self, budget: Option<u32>, effort: Option<&str>) -> bool {
        let reported = match self.thought_kind {
            ThoughtKind::Effort => effort.unwrap_or("none").to_string(),
            ThoughtKind::Budget => budget.unwrap_or(0).to_string(),
        };
        self.thought.commit(reported)
    }
}

/// Build the thought-level option for `model`.
///
/// The tiers themselves are `tact_host::thought`'s, so this adapter, the TUI
/// picker, and the desktop chip cannot offer different values for one model.
/// What is local here is only the ACP mapping: a `select` option in the
/// `thought_level` category.
fn thought_option(
    settings: &tact::config::ResolvedConfig,
    model: &str,
) -> (SelectOption, ThoughtKind) {
    let tiers = tact_host::thought_tiers(settings, model);
    (
        SelectOption {
            id: THOUGHT_LEVEL_CONFIG_ID,
            name: tiers.name,
            description: Some(tiers.description),
            category: Some(schema::SessionConfigOptionCategory::ThoughtLevel),
            applied: tiers.applied,
            requested: None,
            sent: None,
            candidates: tiers.candidates,
        },
        tiers.kind,
    )
}

/// A current value that is guaranteed to be one of `candidates`.
fn current_thought_value(
    candidates: &[String],
    kind: ThoughtKind,
    reported: Option<&str>,
) -> String {
    let fallback = match kind {
        ThoughtKind::Effort => "none",
        ThoughtKind::Budget => "0",
    };
    let value = reported.unwrap_or(fallback);
    if candidates.iter().any(|candidate| candidate == value) {
        value.to_string()
    } else {
        candidates
            .first()
            .cloned()
            .unwrap_or_else(|| value.to_string())
    }
}

/// Who owns the running turn.
///
/// A host turn (a prompt or a Goal activation) closes on the host's own
/// completion. A command turn closes on the command's answer or its settle
/// timer. Keeping the owner in the phase means "running" can never be true
/// without knowing who will end it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnOwner {
    Host,
    Command,
}

/// The wire-facing foreground state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum TurnPhase {
    #[default]
    Idle,
    Running(TurnOwner),
}

impl TurnPhase {
    fn is_running(self) -> bool {
        matches!(self, TurnPhase::Running(_))
    }

    fn is_command(self) -> bool {
        matches!(self, TurnPhase::Running(TurnOwner::Command))
    }
}

/// How a command turn's last update settles it.
///
/// A command turn closes on the update that answers it, and the *reason*
/// differs by answer: a read-out is a clean `EndTurn`, while a failed
/// `/compact` has to reach the client as an error. Settling both as `EndTurn`
/// made a failed compaction look finished — the card was red, the turn was
/// green, and the following `Error` update's own `finish_turn` was gated out
/// because the turn was already idle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandAnswer {
    /// A read-out that succeeded.
    Settled,
    /// The answer reported a failure; close the turn with an error stop reason.
    Failed,
}

impl CommandAnswer {
    /// The answer implied by a compaction state, or `None` while one is still
    /// running.
    ///
    /// Terminality is part of this match rather than a check at the call site:
    /// a `Started` state has no answer yet, and folding that into a "settled"
    /// arm would let a caller end a `/compact` turn mid-compaction.
    ///
    /// `Cancelled` is a clean stop, not an error: the user or a hook stopped
    /// it, and reporting that as a failure made Esc look like a crash.
    fn for_compaction(state: &tact_agent_api::CompactionState) -> Option<Self> {
        match state {
            tact_agent_api::CompactionState::Started => None,
            tact_agent_api::CompactionState::Completed { .. }
            | tact_agent_api::CompactionState::Cancelled { .. } => Some(Self::Settled),
            tact_agent_api::CompactionState::Failed { .. } => Some(Self::Failed),
        }
    }

    fn stop_reason(self) -> schema::StopReason {
        match self {
            Self::Settled => schema::StopReason::EndTurn,
            Self::Failed => schema::StopReason::Error(schema::ErrorStopReason::new()),
        }
    }
}

/// Whether an ending turn must fault a compaction card it leaves open.
///
/// Only when the turn ends *abnormally*. Reaching `finish_turn` with a card
/// still open normally means the producer died mid-compaction (stdin EOF, a
/// disconnect, a panic), and the client is owed a terminal state or the card
/// spins forever.
///
/// A clean `EndTurn` is the exception, and it is load-bearing: that is the
/// state a card reaches when something settled the turn while the compaction
/// was still running — a bug that `command_answer` now prevents. Faulting the
/// card there repaints a compaction that is about to succeed as failed, which
/// is exactly how a hook's `systemMessage` used to turn one compaction into a
/// red card plus a second one.
fn closes_compaction_card(stop_reason: &schema::StopReason) -> bool {
    !matches!(stop_reason, schema::StopReason::EndTurn)
}

/// The ACP stop reason a failed turn reports.
///
/// Two failures have a protocol name of their own, and ACP asks an Agent to
/// use them: `max_tokens` when output was cut off, `refusal` when the
/// provider declined the content. Both used to arrive as `error`, which T3
/// renders as a bare failure — losing the one sentence that explains it
/// (`acpUnfinishedStopMessage` in T3 keys on exactly these two values).
fn error_stop_reason(kind: &AgentErrorKind) -> schema::StopReason {
    match kind {
        AgentErrorKind::Truncated(_) => schema::StopReason::MaxTokens,
        AgentErrorKind::Refused(_) => schema::StopReason::Refusal,
        AgentErrorKind::Other(_) => schema::StopReason::Error(schema::ErrorStopReason::new()),
    }
}

/// Whether one agent update answers a command turn, and how it closes it.
///
/// `None` means the update is not an answer: progress logging, session
/// bookkeeping, or anything between the prompt and its reply. A `/compact`
/// turn produces more than its own bracketed lines while it works, so
/// "any update" is not the test — `compaction_open` is.
///
/// `compaction_open` is the fact that makes this correct: while a compaction
/// is live the turn can only be answered by that compaction's terminal state.
/// A `PreCompact`/`PostCompact` hook's `systemMessage` reaches the host as a
/// plain `Info` and lands *inside* the compaction window, so treating it as
/// the answer settled the turn mid-compaction, closed the live card as
/// `Failed`, and let the real terminal open a second card.
fn command_answer(
    phase: TurnPhase,
    update: &AgentUpdate,
    compaction_open: bool,
) -> Option<CommandAnswer> {
    match update {
        // Bracketed lines are a command's progress, not its answer; neither is
        // any line that arrives while a compaction it started is still open.
        AgentUpdate::Info(text) => {
            let progress =
                phase.is_command() && (compaction_open || text.trim_start().starts_with('['));
            (!progress).then_some(CommandAnswer::Settled)
        }
        // Its terminal state settles the turn; the card and the idle are two
        // views of one fact, so the state also decides the stop reason. A
        // `Started` compaction answers nothing, so a `/compact` keeps running
        // until the summary is committed.
        AgentUpdate::Compaction(event) => CommandAnswer::for_compaction(&event.state),
        // `handle_update` already closes the turn on an error, so this only
        // matters when something kept the phase running; reporting success
        // there would be the lie the failed-compaction path used to tell.
        AgentUpdate::Error(_) => Some(CommandAnswer::Failed),
        AgentUpdate::MdInfo(_) | AgentUpdate::PopupMarkdown { .. } => Some(CommandAnswer::Settled),
        _ => None,
    }
}

/// Whether an `Info` line is compaction *progress* instead of a read-out.
///
/// The ACP adapter already publishes the compaction lifecycle as a typed card
/// (`SessionUpdate::CompactionUpdate`), so the runtime's diagnostic lines would
/// be a second, text-only rendering of the same event. One `/compact` emits a
/// start line per layer (`[compacting]` from the host, `[compact]` from the
/// kernel), a transcript path, and a `[compact summary n/m]` pair per
/// summarizer call — all of it useful in the TUI log, all of it noise in a
/// client that draws the card.
///
/// Terminal lines are deliberately *not* matched: `Compaction complete`,
/// `Nothing to compact`, `Compaction cancelled`, and the post-commit warning
/// are the only text a client gets when it ignores the card, and the failure
/// must stay visible even when the compaction itself committed.
fn is_compaction_progress(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with("[compact]")
        || text.starts_with("[compact summary ")
        || text.starts_with("[compact continue ")
        || text.starts_with("[compact fallback]")
        || text.starts_with("[compact retry ")
        || text.starts_with("[transcript saved: ")
        || text.starts_with("[compacting]")
        || text.starts_with("[auto compact]")
        || text.starts_with("[manual compact]")
        || text.starts_with("[micro compact]")
        || text.starts_with("[native compact]")
}

enum SessionCommand {
    /// A prompt or slash command from `session/prompt`. The actor decides
    /// whether it becomes a model turn or a session action, and answers with
    /// the message id to echo — or with the id a retried `idempotencyKey`
    /// already inserted, in which case nothing is submitted.
    Prompt {
        text: String,
        message_id: schema::MessageId,
        key: Option<String>,
        /// The client is steering the running turn with this prompt.
        steer: bool,
        reply: oneshot::Sender<Result<Option<schema::MessageId>, String>>,
    },
    /// Read-only lookup of a prompt key, so a retry can be answered before its
    /// images are written. `insert_prompt` re-checks under the actor.
    LookupPromptKey {
        key: String,
        reply: oneshot::Sender<Option<schema::MessageId>>,
    },
    /// Forward a host command (`SubmitTask`, `UiResponse`, `Cancel`, ...).
    User(UserCommand),
    /// Validate and queue a config change. The actor answers from its own
    /// state and never awaits the host on this path.
    SetConfig {
        config_id: String,
        value: String,
        reply: oneshot::Sender<Result<Vec<schema::SessionConfigOption>, SetConfigFailure>>,
    },
    /// Read the current option list. Pure state read, used by live resume.
    ConfigOptions {
        reply: oneshot::Sender<Vec<schema::SessionConfigOption>>,
    },
    /// Answer pending UI requests, withdraw the ACP dialogs, forward Cancel.
    Cancel,
    /// The spawned ACP request task finished, so its cancellation handle can
    /// be dropped.
    RequestSettled {
        request_id: u64,
    },
    /// A command turn's answer window closed; emit its idle if still owed.
    SettleCommand,
    /// A delayed continuation's pause elapsed.
    ContinuationDue {
        token: u64,
    },
    /// A permission or elicitation stayed pending long enough to surface the
    /// client's action-required state. Auto-approved requests never reach it.
    RequiresActionIfPending {
        request_id: u64,
    },
    Close(oneshot::Sender<Result<(), String>>),
}

/// Actor-side refusal, mapped to an ACP error at the handler boundary. Keeping
/// ACP error construction out of the actor keeps protocol policy in one place.
enum SetConfigFailure {
    UnknownValue { config_id: String, value: String },
}

fn set_config_error(error: SetConfigFailure) -> Error {
    match error {
        SetConfigFailure::UnknownValue { config_id, value } => invalid_params(format!(
            "`{value}` is not a value of config option `{config_id}`"
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_actor(
    host: HostSession,
    session_id: schema::SessionId,
    cwd: PathBuf,
    connection: ConnectionTo<Client>,
    commands: mpsc::UnboundedSender<SessionCommand>,
    mut command_rx: mpsc::UnboundedReceiver<SessionCommand>,
    next_message: Arc<AtomicU64>,
    state: SessionState,
    support: ClientSupport,
) {
    tokio::spawn(async move {
        let mut actor = SessionActor {
            host,
            session_id,
            cwd,
            connection,
            commands,
            next_message,
            state,
            turn: Turn::default(),
            support,
            open_requests: HashMap::new(),
            published_requests: HashSet::new(),
            subagent_sessions: HashMap::new(),
            title_sent: false,
            background: None,
            context_window: context_window(),
            last_plan: None,
            last_goals: Vec::new(),
            prompt_keys: HashMap::new(),
            prompt_key_order: VecDeque::new(),
        };
        actor.reconcile_pending_requests();
        loop {
            tokio::select! {
                event = actor.host.next_event() => {
                    match event {
                        Some(event) => {
                            // Asked before the event is applied, which is safe
                            // by construction: every arm of `command_answer`
                            // that can return `Some` is an arm whose effect on
                            // `turn` cannot change its own answer. `Compaction`
                            // reads the state, and `Info`'s guard is the card
                            // opened by an *earlier* `Started`. Asking after
                            // `handle_event` would need the update kept alive,
                            // because `handle_event` consumes it.
                            let answers_command = actor.command_answer(&event);
                            actor.handle_event(event);
                            actor.reconcile_pending_requests();
                            if let Some(answer) = answers_command {
                                actor.settle_command_turn(answer);
                            }
                        }
                        None => {
                            actor.finish_turn(
                                schema::StopReason::Error(schema::ErrorStopReason::new()),
                                None,
                            );
                            break;
                        }
                    }
                }
                command = command_rx.recv() => {
                    match command {
                        Some(SessionCommand::User(command)) => actor.forward_user(command),
                        Some(SessionCommand::LookupPromptKey { key, reply }) => {
                            let _ = reply.send(actor.prompt_keys.get(&key).cloned());
                        }
                        Some(SessionCommand::Prompt {
                            text,
                            message_id,
                            key,
                            steer,
                            reply,
                        }) => {
                            let result = actor.insert_prompt(text, message_id, key, steer);
                            let _ = reply.send(result);
                        }
                        Some(SessionCommand::SetConfig {
                            config_id,
                            value,
                            reply,
                        }) => actor.set_config(config_id, value, reply),
                        Some(SessionCommand::ConfigOptions { reply }) => {
                            let _ = reply.send(actor.state.config_options());
                        }
                        Some(SessionCommand::Cancel) => actor.cancel_session(),
                        Some(SessionCommand::RequestSettled { request_id }) => {
                            actor.request_settled(request_id);
                        }
                        Some(SessionCommand::RequiresActionIfPending { request_id }) => {
                            actor.requires_action_if_pending(request_id);
                        }
                        Some(SessionCommand::SettleCommand) => {
                            // The answer window closed with no answer-carrying
                            // update: nothing claimed a failure, so end cleanly.
                            actor.settle_command_turn(CommandAnswer::Settled)
                        }
                        Some(SessionCommand::ContinuationDue { token }) => {
                            actor.continuation_if_due(token)
                        }
                        Some(SessionCommand::Close(reply)) => {
                            // ACP requires the closed session's final updates
                            // and a cancelled idle *before* the close response
                            // (protocol/v2/session-setup § Closing active
                            // sessions). `finish_turn` is the single emitter of
                            // a turn boundary, so closing goes through it: a
                            // client that keeps a spinner would otherwise never
                            // learn its work ended.
                            actor.settle_for_close();
                            let result = actor
                                .host
                                .close()
                                .await
                                .map(|_| ())
                                .map_err(|error| error.to_string());
                            let _ = reply.send(result);
                            break;
                        }
                        None => {
                            let _ = actor.host.close().await;
                            break;
                        }
                    }
                }
            }
        }
    });
}

struct OpenMessage {
    id: schema::MessageId,
    text: String,
}

/// One tool call that has not reached its terminal update yet.
///
/// The card and its streamed output share a key and a lifetime, so they are
/// one entry. Two maps would need every insert and remove to stay paired.
struct OpenTool {
    update: schema::ToolCallUpdate,
    output: String,
}

/// State that belongs to one turn.
///
/// `SessionState` is the client's config surface and must not grow turn
/// fields. Everything here is created with the session and reset or drained
/// at a turn boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContinuationKind {
    /// A reply the provider cut off at its output/context limit.
    Truncated,
    /// A failure that produced no visible answer at all: transport error,
    /// empty turn, or only reasoning.
    EmptyReply,
}

#[derive(Clone, Copy, Debug)]
struct PendingContinuation {
    token: u64,
    kind: ContinuationKind,
}

impl ContinuationKind {
    fn max_attempts(self) -> u32 {
        match self {
            Self::Truncated => MAX_OUTPUT_CONTINUATIONS,
            Self::EmptyReply => MAX_EMPTY_REPLY_CONTINUATIONS,
        }
    }

    fn prompt(self, attempt: u32) -> &'static str {
        match self {
            Self::Truncated => tact::recovery::continuation_message(attempt),
            Self::EmptyReply => EMPTY_REPLY_CONTINUATION_MESSAGE,
        }
    }

    fn notice(self, delay: Duration, attempt: u32) -> (String, String) {
        let max = self.max_attempts();
        match self {
            Self::Truncated => (
                "Reply incomplete".to_string(),
                format!(
                    "The previous reply ended before it was complete. Continuing automatically in {}s ({attempt}/{max}).",
                    delay.as_secs()
                ),
            ),
            Self::EmptyReply => (
                "No reply produced".to_string(),
                format!(
                    "The previous attempt produced no answer. Continuing automatically in {}s ({attempt}/{max}).",
                    delay.as_secs()
                ),
            ),
        }
    }
}

#[derive(Default)]
struct Turn {
    phase: TurnPhase,
    saw_text: bool,
    saw_tool: bool,
    agent_message: Option<OpenMessage>,
    thought: Option<OpenMessage>,
    tools: HashMap<String, OpenTool>,
    compaction: CompactionCard,
    awaiting_goal_list: bool,
    /// Automatic continuations the adapter has dispatched in this turn after
    /// truncated replies.
    output_continuations: u32,
    /// Automatic continuations the adapter has dispatched in this turn after
    /// failures that produced no visible answer.
    empty_reply_continuations: u32,
    /// Delayed continuation waiting to fire. The timer sends its token back;
    /// a stale token (cancel, close, new prompt, new turn) is ignored instead
    /// of injecting a stray user turn.
    pending_continuation: Option<PendingContinuation>,
    /// Monotonic token source; never reset so a stale timer cannot match a
    /// later turn's continuation.
    next_continuation_token: u64,
}

impl Turn {
    /// Drop a pending automatic continuation and its budget. Called when a
    /// real user prompt takes over or the turn ends for any reason.
    fn reset_continuations(&mut self) {
        self.output_continuations = 0;
        self.empty_reply_continuations = 0;
        self.pending_continuation = None;
    }

    fn next_continuation_token(&mut self) -> u64 {
        let token = self.next_continuation_token;
        self.next_continuation_token = token.wrapping_add(1);
        token
    }

    /// No visible answer was produced in this turn: no assistant text and no
    /// tool call. Reasoning and bookkeeping notices do not count.
    fn has_no_visible_answer(&self) -> bool {
        !self.saw_text && !self.saw_tool
    }
}

/// The client's compaction card, as a state machine over one compaction.
///
/// ACP patches a compaction entity in place by id, and the first update fixes
/// its position in the timeline: one compaction is therefore **one** id for
/// its whole life. Minting an id per status would draw a second card for the
/// same compaction, and dropping the id on a terminal status would make a
/// later update open a third.
///
/// The adapter used to derive this from notice text, which cannot close the
/// card when a `/compact` fails (the failure arrives as a generic `Error`) and
/// misreads a compaction whose log lines are worded differently. `Started`
/// always comes from the kernel, so this consumes the typed lifecycle and
/// keeps only the one fact the protocol needs: whether a card is open.
///
/// Kept free of the connection and of `AgentUpdate`, so the transition table
/// is unit-testable without an ACP session.
#[derive(Default)]
struct CompactionCard {
    open: Option<schema::CompactionId>,
}

impl CompactionCard {
    /// Apply one lifecycle event, returning the updates to send.
    ///
    /// Usually one. A `Started` that arrives while a card is still open is a
    /// bug in the producer (the kernel runs compactions one at a time), and
    /// closing the orphan first keeps the client from showing a card that
    /// would otherwise spin forever.
    fn apply(
        &mut self,
        event: &tact_agent_api::CompactionEvent,
        mint: impl FnOnce() -> schema::CompactionId,
    ) -> Vec<schema::CompactionUpdate> {
        use tact_agent_api::{CompactionEvent, CompactionState};

        // `kind` names the trigger (auto / command / recovery…), which the ACP
        // entity has no field for; the card only tracks whether one is open.
        let CompactionEvent { state, .. } = event;
        let mut updates = Vec::new();
        match state {
            CompactionState::Started => {
                if let Some(orphan) = self.open.take() {
                    updates.push(
                        schema::CompactionUpdate::new(orphan)
                            .status(schema::CompactionStatus::Failed)
                            .error("another compaction started before this one finished"),
                    );
                }
                let id = mint();
                self.open = Some(id.clone());
                updates.push(
                    schema::CompactionUpdate::new(id).status(schema::CompactionStatus::InProgress),
                );
            }
            CompactionState::Completed { summary } => {
                // A completion with no card open is a real possibility: the
                // adapter can be attached to a session mid-compaction (resume
                // replays history without replaying events). Opening the card
                // now and closing it at once tells the client the compaction
                // happened instead of silently dropping the news.
                let id = self.open.take().unwrap_or_else(mint);
                let mut update =
                    schema::CompactionUpdate::new(id).status(schema::CompactionStatus::Completed);
                // A blank body is absent, not present: this mapping is the last
                // place that can tell, and `Some("")` would render an empty
                // card the user reads as "nothing happened". The product
                // compactor never sends one — it rejects an empty summary — but
                // `ContextPolicy` is a published trait and the summary has no
                // non-blank contract.
                if let Some(summary) = summary.as_deref().filter(|text| !text.trim().is_empty()) {
                    update = update.summary(vec![summary.to_string().into()]);
                }
                updates.push(update);
            }
            CompactionState::Failed { error } => {
                let id = self.open.take().unwrap_or_else(mint);
                updates.push(
                    schema::CompactionUpdate::new(id)
                        .status(schema::CompactionStatus::Failed)
                        .error(error.clone()),
                );
            }
            CompactionState::Cancelled { reason } => {
                let id = self.open.take().unwrap_or_else(mint);
                // ACP has no `reason` field, and `error` is the only free-text
                // slot on the entity; a cancelled compaction is not an error,
                // so it is set only when there is something to say.
                let update =
                    schema::CompactionUpdate::new(id).status(schema::CompactionStatus::Cancelled);
                updates.push(if reason.trim().is_empty() {
                    update
                } else {
                    update.error(reason.clone())
                });
            }
        }
        updates
    }

    /// Whether a compaction card is currently open.
    ///
    /// True from the `Started` that opened it until one terminal state closes
    /// it. While it is true, the compaction is running and no plain `Info` can
    /// be its answer.
    fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Close a still-open card because its turn was torn down.
    ///
    /// The typed lifecycle reports every terminal state on its own, so this is
    /// a safety net for a producer that died mid-compaction: stdin EOF, a
    /// disconnect, a panic above the kernel. It must never be the normal path,
    /// because a card that reaches it claims a failure that may not have
    /// happened.
    ///
    /// It is therefore reserved for the ways a turn can end *abnormally*. A
    /// clean `EndTurn` while a card is open is not a torn-down producer — it is
    /// a compaction that something settled the turn out from under — and
    /// closing the card `Failed` there is what once painted a red card over a
    /// compaction that went on to finish successfully. See
    /// [`CommandAnswer`]: no non-terminal update may settle the turn while
    /// [`CompactionCard::is_open`].
    fn close_orphan(&mut self, error: &str) -> Option<schema::CompactionUpdate> {
        let id = self.open.take()?;
        Some(
            schema::CompactionUpdate::new(id)
                .status(schema::CompactionStatus::Failed)
                .error(error.to_string()),
        )
    }
}

/// One Tact UI request, normalized across the `AgentUpdate` hint and the
/// `UiResponder` snapshot used for reconciliation.
struct UiRequest {
    request_id: u64,
    prompt: String,
    options: Vec<String>,
    purpose: UiRequestPurpose,
    kind: UiRequestKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UiRequestKind {
    Single,
    Multi,
}

impl UiRequest {
    fn from_pending(pending: tact::ui_responder::PendingUiRequest) -> Self {
        let kind = match pending.kind {
            PendingUiRequestKind::Select => UiRequestKind::Single,
            PendingUiRequestKind::MultiSelect => UiRequestKind::Multi,
        };
        Self {
            request_id: pending.request_id,
            prompt: pending.prompt,
            options: pending.options,
            purpose: pending.purpose,
            kind,
        }
    }
}

struct SessionActor {
    host: HostSession,
    session_id: schema::SessionId,
    cwd: PathBuf,
    connection: ConnectionTo<Client>,
    commands: mpsc::UnboundedSender<SessionCommand>,
    next_message: Arc<AtomicU64>,
    state: SessionState,
    turn: Turn,
    /// What this client can render, fixed at session start. Suppressing a
    /// surface is a client decision, not a protocol one, so it is read from
    /// the connection's `initialize` and never changes mid-session.
    support: ClientSupport,
    /// Cancellation handles for ACP requests the adapter published, keyed by
    /// Tact's request id. This is a withdrawal index, not a second pending
    /// request registry: `UiResponder` remains authoritative for answering.
    open_requests: HashMap<u64, agent_client_protocol::RequestCancellationHandle>,
    /// Request ids already published to the client, so a hint delivered after
    /// reconciliation does not open a second dialog.
    published_requests: HashSet<u64>,
    /// ACP v2 child sessions announced for `spawn_subagent` tools, keyed by
    /// the parent tool id. The tool card remains for clients that do not render
    /// child sessions yet; standards-aware clients get the same conversation
    /// through these child session updates. Detached children outlive their
    /// turn, so this is session state, not part of [`Turn`].
    subagent_sessions: HashMap<String, SubagentSession>,
    title_sent: bool,
    /// The last background snapshot, or `None` before the host sends one.
    /// Presence and contents are one value so they cannot disagree.
    background: Option<Vec<schema::BackgroundWork>>,
    /// The context window to report with usage. The window is configuration,
    /// not an event, so it is read once at session start.
    context_window: u64,
    /// The plan the client is currently showing, so an unchanged task list is
    /// not re-sent. `None` means no plan was ever published: an empty list then
    /// has nothing to remove, and a `plan_removed` for a plan the client never
    /// saw would be a no-op at best.
    last_plan: Option<Vec<(String, schema::PlanEntryStatus)>>,
    /// The last Goal snapshot announced, so a reconcile tick is not a notice.
    last_goals: Vec<GoalSnapshot>,
    /// Prompt keys already inserted, mapped to the message they inserted.
    ///
    /// `session/prompt` is ACP's one keyed method: a client that lost the
    /// response (or reconnected) retries with the same key, and a second
    /// insertion would duplicate the user's turn in the transcript. The map is
    /// per session because a key identifies one submission, not one client.
    /// ACP bounds the key at 255 characters, so a bounded map is enough.
    prompt_keys: HashMap<String, schema::MessageId>,
    /// Insertion order of `prompt_keys`, so the oldest key is the one evicted
    /// when the map is full.
    prompt_key_order: VecDeque<String>,
}

struct SubagentSession {
    id: schema::SessionId,
    assistant_message: schema::MessageId,
    thought_message: schema::MessageId,
    detached: bool,
}

impl SessionActor {
    fn handle_event(&mut self, event: HostEvent) {
        match event {
            HostEvent::Agent(update) => self.handle_update(*update),
            HostEvent::Disconnected => {
                warn!(%self.session_id, "host disconnected");
                self.finish_turn(
                    schema::StopReason::Error(schema::ErrorStopReason::new()),
                    None,
                );
            }
            HostEvent::StartupFailed(failure) => {
                warn!(%self.session_id, ?failure, "host startup failed");
                self.notice(
                    schema::NoticeSeverity::Error,
                    "Tact failed to start",
                    Some(format!("{failure:?}")),
                );
                self.finish_turn(
                    schema::StopReason::Error(schema::ErrorStopReason::new()),
                    None,
                );
            }
            HostEvent::Ready => debug!(%self.session_id, "host ready"),
            HostEvent::Account(_) => {}
        }
    }

    fn handle_update(&mut self, update: AgentUpdate) {
        if is_tool_activity(&update) {
            self.turn.saw_tool = true;
        }
        match update {
            AgentUpdate::StreamChunk(text) => {
                self.turn.saw_text = true;
                let id = self.ensure_agent_message();
                if let Some(message) = self.turn.agent_message.as_mut() {
                    message.text.push_str(&text);
                }
                self.send(schema::SessionUpdate::AgentMessageChunk(
                    schema::ContentChunk::new(text.into(), id),
                ));
            }
            AgentUpdate::MessageStarted { message_id } => {
                debug!(
                    session_id = %self.session_id,
                    provider_message_id = %message_id,
                    "model message started"
                );
                self.finalize_agent_message();
                self.turn.agent_message = Some(OpenMessage {
                    id: self.next_id("agent"),
                    text: String::new(),
                });
            }
            AgentUpdate::MessageFinished { .. } => self.finalize_agent_message(),
            AgentUpdate::ThinkingChunk(ThinkingChunk::Started) => {
                self.finalize_thought();
                self.turn.thought = Some(OpenMessage {
                    id: self.next_id("thought"),
                    text: String::new(),
                });
            }
            AgentUpdate::ThinkingChunk(ThinkingChunk::Delta(text)) => {
                let has_words = self
                    .turn
                    .thought
                    .as_ref()
                    .is_some_and(|thought| tact_llm::reasoning_has_words(&thought.text));
                // Blank reasoning chunks (providers stream a bare "\n" or a
                // quoted-space placeholder `" "` between segments) must not
                // reach the client: they open an ACP thought block with no
                // words in it, which clients like T3 Code draw as an empty
                // `""` thinking row. Once the thought has words, keep
                // forwarding so spacing and newlines survive.
                if should_forward_thought(has_words, &text) {
                    let id = self.ensure_thought();
                    if let Some(thought) = self.turn.thought.as_mut() {
                        thought.text.push_str(&text);
                    }
                    self.send(schema::SessionUpdate::AgentThoughtChunk(
                        schema::ContentChunk::new(text.into(), id),
                    ));
                }
            }
            AgentUpdate::ThinkingChunk(ThinkingChunk::Finished) => self.finalize_thought(),
            AgentUpdate::StepQueued {
                tool_id,
                tool_name,
                arg_summary,
                arg_full,
                presentation,
                ..
            } => {
                let child =
                    self.announce_subagent(&tool_id, &arg_summary, &arg_full, &presentation);
                let mut update = self.tool_call_update(
                    &tool_id,
                    &tool_name,
                    &arg_summary,
                    &arg_full,
                    &presentation,
                    schema::ToolCallStatus::Pending,
                    None,
                );
                if let Some(child) = child {
                    update = update.content(vec![schema::ToolCallContent::Session(
                        schema::SessionReference::new(child),
                    )]);
                }
                self.track_open_tool(&tool_id, update.clone());
                self.send(schema::SessionUpdate::ToolCallUpdate(update));
            }
            AgentUpdate::StepStarted {
                tool_id,
                tool_name,
                arg_summary,
                arg_full,
                presentation,
                ..
            } => {
                let child =
                    self.announce_subagent(&tool_id, &arg_summary, &arg_full, &presentation);
                let mut update = self.tool_call_update(
                    &tool_id,
                    &tool_name,
                    &arg_summary,
                    &arg_full,
                    &presentation,
                    schema::ToolCallStatus::InProgress,
                    None,
                );
                if let Some(child) = child {
                    update = update.content(vec![schema::ToolCallContent::Session(
                        schema::SessionReference::new(child),
                    )]);
                }
                self.track_open_tool(&tool_id, update.clone());
                self.send(schema::SessionUpdate::ToolCallUpdate(update));
            }
            AgentUpdate::StepFinished {
                tool_id, result, ..
            } => {
                self.send_finished_step(&tool_id, &result);
            }
            AgentUpdate::StepFailed { tool_id, error, .. } => {
                let (progress, update) = self.take_open_tool(&tool_id);
                if self.subagent_sessions.contains_key(&tool_id) {
                    self.finish_subagent(&tool_id, false, &error);
                }
                let text = combined_tool_text(&progress, &error);
                self.send(schema::SessionUpdate::ToolCallUpdate(finish_tool_update(
                    update,
                    schema::ToolCallStatus::Failed,
                    &text,
                )));
            }
            AgentUpdate::ToolProgress {
                tool_id, chunks, ..
            } => {
                let text: String = chunks
                    .iter()
                    .map(|chunk| chunk.text.as_str())
                    .collect::<Vec<_>>()
                    .join("");
                if !text.is_empty() {
                    if let Some(tool) = self.turn.tools.get_mut(&tool_id) {
                        push_tool_output(&mut tool.output, &text);
                    }
                    self.send(schema::SessionUpdate::ToolCallContentChunk(
                        schema::ToolCallContentChunk::new(tool_id, text_tool_content(text)),
                    ));
                }
            }
            AgentUpdate::ToolTranscript { tool_id, entry } => {
                self.forward_subagent_entry(&tool_id, entry);
            }
            AgentUpdate::ToolTranscriptStream { tool_id, text } => {
                self.forward_subagent_stream(&tool_id, &text);
            }
            AgentUpdate::BackgroundTaskFinished {
                tool_id,
                success,
                message,
                output,
                ..
            } => {
                let (progress, update) = self.take_open_tool(&tool_id);
                let text = if output.trim().is_empty() {
                    message
                } else {
                    output
                };
                let text = combined_tool_text(&progress, &text);
                self.send(schema::SessionUpdate::ToolCallUpdate(finish_tool_update(
                    update,
                    if success {
                        schema::ToolCallStatus::Completed
                    } else {
                        schema::ToolCallStatus::Failed
                    },
                    &text,
                )));
            }
            AgentUpdate::SubagentFinished {
                tool_id,
                success,
                summary,
                ..
            } => {
                self.finish_subagent(&tool_id, success, &summary);
                let (progress, update) = self.take_open_tool(&tool_id);
                let text = combined_tool_text(&progress, &summary);
                self.send(schema::SessionUpdate::ToolCallUpdate(finish_tool_update(
                    update,
                    if success {
                        schema::ToolCallStatus::Completed
                    } else {
                        schema::ToolCallStatus::Failed
                    },
                    &text,
                )));
            }
            AgentUpdate::BackgroundTasksChanged { tasks } => {
                self.publish_background_tasks(&tasks);
            }
            AgentUpdate::TaskComplete(summary) => {
                self.finish_turn(schema::StopReason::EndTurn, Some(summary));
            }
            AgentUpdate::TaskCancelled => {
                self.withdraw_prompt_suggestions();
                self.finish_turn(schema::StopReason::Cancelled, None);
            }
            AgentUpdate::TaskIdle => {
                self.withdraw_prompt_suggestions();
                self.finish_turn(schema::StopReason::EndTurn, None);
            }
            AgentUpdate::PromptSuggestions { suggestions } => {
                self.publish_prompt_suggestions(&suggestions);
            }
            AgentUpdate::Error(kind) => {
                self.withdraw_prompt_suggestions();
                let continuation = match &kind {
                    AgentErrorKind::Truncated(_) => Some(ContinuationKind::Truncated),
                    // `Other` also carries permanent failures (auth, bad
                    // config, contract errors). Retry only the shape that
                    // looks like a transient or empty attempt: nothing
                    // actionable was produced at all. Any visible text or a
                    // tool call takes the existing error path.
                    AgentErrorKind::Other(_) if self.turn.has_no_visible_answer() => {
                        Some(ContinuationKind::EmptyReply)
                    }
                    _ => None,
                };
                if let Some(kind) = continuation
                    && self.schedule_continuation(kind)
                {
                    return;
                }
                let text = kind.to_string();
                self.notice(
                    schema::NoticeSeverity::Error,
                    "Tact turn failed",
                    Some(text),
                );
                if self.state.model.sent.is_some() {
                    // The runtime rejected the model handed to it. Withdraw the
                    // optimistic value so the client sees what is active.
                    self.state.model.requested = None;
                    self.state.model.sent = None;
                    self.send_options();
                }
                self.finish_turn(error_stop_reason(&kind), None);
            }
            AgentUpdate::ModelInfo(params) => {
                let model_changed = self.state.model.commit(params.model.clone());
                if model_changed {
                    self.state.rebuild_thought(&params.model);
                }
                let effort = params
                    .reasoning_effort
                    .map(|effort| effort.as_str().to_string());
                let thought_changed = self
                    .state
                    .commit_thought(params.thinking_budget, effort.as_deref());
                if model_changed || thought_changed {
                    self.send_options();
                }
            }
            AgentUpdate::RunStarted { .. } => {
                self.withdraw_prompt_suggestions();
                if !self.turn.phase.is_running() {
                    self.turn.phase = TurnPhase::Running(TurnOwner::Host);
                    self.send(running());
                }
            }
            AgentUpdate::RunFailed { .. } => {
                self.withdraw_prompt_suggestions();
                self.notice(schema::NoticeSeverity::Error, "Tact run failed", None);
            }
            AgentUpdate::RequestSelect {
                request_id,
                prompt,
                options,
                purpose,
                ..
            } => self.handle_ui_request(UiRequest {
                request_id,
                prompt,
                options,
                purpose,
                kind: UiRequestKind::Single,
            }),
            AgentUpdate::RequestMultiSelect {
                request_id,
                prompt,
                options,
                purpose,
                ..
            } => self.handle_ui_request(UiRequest {
                request_id,
                prompt,
                options,
                purpose,
                kind: UiRequestKind::Multi,
            }),
            AgentUpdate::Compaction(event) => {
                self.handle_compaction(&event);
            }
            AgentUpdate::Info(text) | AgentUpdate::MdInfo(text) => {
                // A live compaction already has a typed card. Its progress
                // lines are diagnostics for the TUI's own log, not chat
                // entries: forwarding them here painted one `/compact` as a
                // burst of `Tact [...]` notices in T3. Terminal text still
                // goes through, because a client without the card has no
                // other way to see how the compaction ended.
                if !is_compaction_progress(&text) {
                    self.notice(schema::NoticeSeverity::Info, "Tact", Some(text));
                }
            }
            // Commands the host answers as a read-out rather than a turn:
            // `/stats`, `/background`, `/mcp list`, and a Goal's own report.
            // ACP has no modal, so the body becomes the notice description.
            AgentUpdate::PopupMarkdown { title, source } => {
                self.notice(schema::NoticeSeverity::Info, title, Some(source));
            }
            AgentUpdate::UiResponseRejected { request_id } => {
                debug!(%self.session_id, request_id, "UI response arrived after the request was answered");
            }
            AgentUpdate::TokenUsage(usage) => {
                // `total` is what Tact counts as context occupancy: every token
                // the model just saw plus what it wrote. That is the number the
                // TUI's own context meter shows.
                self.send(schema::SessionUpdate::UsageUpdate(
                    schema::UsageUpdate::new(usage.total as u64, self.context_window),
                ));
            }
            AgentUpdate::TasksChanged { tasks, .. } => self.publish_plan(&tasks),
            AgentUpdate::GoalsChanged { goals } => self.announce_goals(goals),
            AgentUpdate::TurnStats { .. }
            | AgentUpdate::RunFinished { .. }
            | AgentUpdate::StepAdded(_) => {}
            other => debug!(%self.session_id, ?other, "unmapped Tact update"),
        }
    }

    /// Publish the next-prompt suggestions for this session.
    ///
    /// ACP gives the list session scope: each update replaces the previous one,
    /// and an empty list withdraws it. Suggestions are not history — they are
    /// never replayed by `session/resume` — so this deliberately does not go
    /// through the transcript.
    fn publish_prompt_suggestions(&self, suggestions: &[String]) {
        if !self.support.prompt_suggestions || !prompt_suggestions_are_current_for(self.turn.phase)
        {
            return;
        }
        self.send(prompt_suggestions_update(suggestions));
    }

    /// Withdraw the previous suggestions before a new prompt starts.
    ///
    /// Withdrawal must go out in every phase: starting a turn is what makes
    /// the previous list stale in the first place.
    fn withdraw_prompt_suggestions(&self) {
        if !self.support.prompt_suggestions {
            return;
        }
        self.send(prompt_suggestions_update(&[]));
    }

    /// Publish Tact's persistent task list as an ACP plan.
    ///
    /// The task list is the only user-facing checklist Tact has, so it is what
    /// a client's todo panel should show. One stable plan id means each update
    /// replaces the previous list, which is the semantics ACP gives it — and a
    /// task list that has nothing open must be *removed*, not replaced by a
    /// list of completed entries, or the client's todo panel keeps showing the
    /// last checklist forever. The TUI hides its task panel under the same
    /// rule; `plan_entries_for_client` applies it to the ACP payload.
    fn publish_plan(&mut self, tasks: &[TaskSnapshot]) {
        let next = plan_entries_for_client(tasks);
        match plan_message(self.last_plan.as_deref(), &next) {
            PlanMessage::Unchanged => {}
            PlanMessage::Remove => {
                self.last_plan = None;
                self.send(schema::SessionUpdate::PlanRemoved(
                    schema::PlanRemoved::new(TACT_PLAN_ID),
                ));
            }
            PlanMessage::Replace => {
                let entries = next
                    .iter()
                    .map(|(content, status)| {
                        schema::PlanEntry::new(
                            content.clone(),
                            schema::PlanEntryPriority::Medium,
                            status.clone(),
                        )
                    })
                    .collect();
                self.last_plan = Some(next);
                self.send(schema::SessionUpdate::PlanUpdate(schema::PlanUpdate::new(
                    schema::PlanUpdateContent::items(TACT_PLAN_ID, entries),
                )));
            }
        }
    }

    /// Announce a Goal snapshot change.
    ///
    /// ACP has no Goal surface, so the snapshot becomes one notice. The host
    /// emits `GoalsChanged` on every reconcile tick; comparing against the last
    /// snapshot keeps that from turning into a stream of identical notices.
    /// An empty snapshot is silent: `/goal list` already answers "(no goals)".
    ///
    /// [`goal_notice`] builds the notice: the plain-text read-out every client
    /// renders, plus the same snapshot under [`GOALS_META_KEY`] for a client
    /// that draws a native panel from it.
    fn announce_goals(&mut self, goals: Vec<GoalSnapshot>) {
        // `/goal list` has no other answer when the workspace is non-empty, and
        // a periodic reconcile can deliver this snapshot before the command's
        // own read-out. Answering from the snapshot here keeps the notice ahead
        // of the idle instead of losing it to turn finalization.
        let answers_list = self.turn.awaiting_goal_list && self.turn.phase.is_command();
        if answers_list {
            self.turn.awaiting_goal_list = false;
        }
        if goals == self.last_goals && !answers_list {
            return;
        }
        self.last_goals = goals.clone();
        if goals.is_empty() {
            if answers_list {
                self.send(schema::SessionUpdate::Notice(goal_notice(&goals)));
                self.settle_command_turn(CommandAnswer::Settled);
            }
            return;
        }
        self.send(schema::SessionUpdate::Notice(goal_notice(&goals)));
        if answers_list {
            self.settle_command_turn(CommandAnswer::Settled);
        }
    }

    /// Reconcile against the authoritative pending-request snapshot. Covers a
    /// lost `AgentUpdate` hint without making the hint a second registry.
    fn reconcile_pending_requests(&mut self) {
        let pending = self.host.pending_requests();
        let live: HashSet<u64> = pending.iter().map(|request| request.request_id).collect();
        self.published_requests.retain(|id| live.contains(id));
        for request in pending {
            if self.published_requests.insert(request.request_id) {
                self.publish_ui_request(UiRequest::from_pending(request));
            }
        }
    }

    fn handle_ui_request(&mut self, request: UiRequest) {
        if !self.published_requests.insert(request.request_id) {
            return;
        }
        self.publish_ui_request(request);
    }

    /// One routing point for permission, question, and unsupported requests.
    fn publish_ui_request(&mut self, request: UiRequest) {
        let permission = matches!(
            request.purpose,
            UiRequestPurpose::Permission | UiRequestPurpose::PlanApproval
        );
        if permission && request.kind == UiRequestKind::Single {
            if request.options.is_empty() {
                self.respond_ui(declined(request.request_id, false));
                return;
            }
            self.schedule_requires_action(request.request_id);
            self.spawn_permission(request);
            return;
        }

        let question = matches!(
            request.purpose,
            UiRequestPurpose::Question | UiRequestPurpose::Other
        );
        if question && self.support.elicitation_form && !request.options.is_empty() {
            self.schedule_requires_action(request.request_id);
            self.spawn_elicitation(request);
            return;
        }

        let multi = request.kind == UiRequestKind::Multi;
        if question && !request.options.is_empty() {
            self.notice(
                schema::NoticeSeverity::Info,
                "Tact asked a question",
                Some(
                    "The client did not advertise form elicitation; the question was declined."
                        .into(),
                ),
            );
        } else if !question {
            self.notice(
                schema::NoticeSeverity::Info,
                "Tact asked for input",
                Some("This request cannot be forwarded to the ACP client; it was declined.".into()),
            );
        }
        self.respond_ui(declined(request.request_id, multi));
    }

    fn spawn_permission(&mut self, request: UiRequest) {
        let permission_options = request
            .options
            .iter()
            .enumerate()
            .map(|(index, label)| {
                schema::PermissionOption::new(
                    index.to_string(),
                    label.clone(),
                    permission_kind(label),
                )
            })
            .collect::<Vec<_>>();
        let title = first_line(&request.prompt, 120);
        let description = request.prompt;
        let session_id = self.session_id.clone();
        let connection = self.connection.clone();
        let commands = self.commands.clone();
        let request_id = request.request_id;
        let acp_request =
            schema::RequestPermissionRequest::new(session_id.clone(), title, permission_options)
                .description(Some(description));
        let sent = connection.send_request(acp_request);
        self.open_requests
            .insert(request_id, sent.cancellation_handle());
        if connection
            .spawn(async move {
                let choice = match sent.block_task().await {
                    Ok(response) => match response.outcome {
                        schema::RequestPermissionOutcome::Selected(selected) => {
                            selected.option_id.to_string().parse::<usize>().ok()
                        }
                        _ => None,
                    },
                    Err(error) => {
                        debug!(%session_id, %error, "permission request failed");
                        None
                    }
                };
                let _ = commands.send(SessionCommand::User(UserCommand::UiResponse(
                    UiResponse::Select { request_id, choice },
                )));
                let _ = commands.send(SessionCommand::RequestSettled { request_id });
                Ok(())
            })
            .is_err()
        {
            self.open_requests.remove(&request_id);
            debug!(%self.session_id, "failed to spawn permission request");
            self.respond_ui(UiResponse::Select {
                request_id,
                choice: None,
            });
        }
    }

    fn spawn_elicitation(&mut self, request: UiRequest) {
        let multi = request.kind == UiRequestKind::Multi;
        let option_count = request.options.len();
        let schema = elicitation_schema(&request.options, multi);
        let session_id = self.session_id.clone();
        let connection = self.connection.clone();
        let commands = self.commands.clone();
        let request_id = request.request_id;
        let acp_request = schema::CreateElicitationRequest::new(
            schema::ElicitationMode::Form(schema::ElicitationFormMode::new(
                schema::ElicitationSessionScope::new(session_id.clone()),
                schema,
            )),
            request.prompt,
        );
        let sent = connection.send_request(acp_request);
        self.open_requests
            .insert(request_id, sent.cancellation_handle());
        if connection
            .spawn(async move {
                let answer = match sent.block_task().await {
                    Ok(response) => match response.action {
                        schema::ElicitationAction::Accept(accept) => {
                            map_accept(accept.content, multi, option_count)
                        }
                        _ => None,
                    },
                    Err(error) => {
                        debug!(%session_id, %error, "elicitation request failed");
                        None
                    }
                };
                let response = match answer {
                    Some(indices) if multi => UiResponse::MultiSelect {
                        request_id,
                        choices: Some(indices),
                    },
                    Some(mut indices) => UiResponse::Select {
                        request_id,
                        choice: indices.pop(),
                    },
                    None => declined(request_id, multi),
                };
                let _ = commands.send(SessionCommand::User(UserCommand::UiResponse(response)));
                let _ = commands.send(SessionCommand::RequestSettled { request_id });
                Ok(())
            })
            .is_err()
        {
            self.open_requests.remove(&request_id);
            self.notice(
                schema::NoticeSeverity::Error,
                "Tact asked a question",
                Some("The ACP connection could not carry the elicitation; the question was declined.".into()),
            );
            self.respond_ui(declined(request_id, multi));
        }
    }

    fn request_settled(&mut self, request_id: u64) {
        self.open_requests.remove(&request_id);
        // The UI response and this command are ordered, but the host removes
        // the pending entry asynchronously. Keep the id published until the
        // snapshot agrees, or reconciliation would reopen the dialog.
        if !self
            .host
            .pending_requests()
            .iter()
            .any(|request| request.request_id == request_id)
        {
            self.published_requests.remove(&request_id);
        }
    }

    fn set_config(
        &mut self,
        config_id: String,
        value: String,
        reply: oneshot::Sender<Result<Vec<schema::SessionConfigOption>, SetConfigFailure>>,
    ) {
        let Some(option) = self.state.option_mut(&config_id) else {
            let _ = reply.send(Err(SetConfigFailure::UnknownValue { config_id, value }));
            return;
        };
        if !option.accepts(&value) {
            let _ = reply.send(Err(SetConfigFailure::UnknownValue { config_id, value }));
            return;
        }
        let changed = option.begin_request(value);
        if changed && !self.turn.phase.is_running() {
            self.apply_config_now();
        }
        let _ = reply.send(Ok(self.state.config_options()));
    }

    /// Flush queued config changes to the host at an idle turn edge.
    ///
    /// `tact_host`'s `CommandScheduler` already queues exclusive model/thought
    /// changes without starving `UiResponse` or `Cancel`; flushing here at the
    /// turn edge keeps the ACP client's reported `SessionConfigOption` list
    /// consistent with what actually applied to the completed vs upcoming turn.
    fn apply_config_now(&mut self) {
        // The model must be applied first: a permission change is
        // session-scoped and cheap, but the driver still processes commands in
        // order, so the model switch this turn was waiting on should not sit
        // behind it.
        if let Some(model) = self.state.model.requested.clone() {
            if model == self.state.model.applied {
                self.state.model.requested = None;
                self.state.model.sent = None;
            } else {
                self.state.model.sent = Some(model.clone());
                if let Err(error) = self.host.send(UserCommand::SetModel(model)) {
                    warn!(%self.session_id, %error, "failed to send model change");
                    self.state.model.requested = None;
                    self.state.model.sent = None;
                    self.send_options();
                }
            }
        }
        if let Some(mode) = self.state.permission.requested.clone() {
            if mode == self.state.permission.applied {
                self.state.permission.requested = None;
                self.state.permission.sent = None;
            } else {
                match mode.parse::<PermissionMode>() {
                    Ok(mode) => {
                        self.state.permission.sent = Some(mode.as_str().to_string());
                        if let Err(error) = self.host.send(UserCommand::SetPermissionMode(mode)) {
                            warn!(%self.session_id, %error, "failed to send permission mode");
                            self.state.permission.requested = None;
                            self.state.permission.sent = None;
                            self.send_options();
                        } else {
                            // The mode is accepted by the host immediately; no
                            // runtime report follows it, so settle here rather
                            // than leaving the overlay waiting forever.
                            self.state.permission.applied = mode.as_str().to_string();
                            self.state.permission.requested = None;
                            self.state.permission.sent = None;
                            self.send_options();
                        }
                    }
                    Err(error) => {
                        warn!(%self.session_id, %error, "invalid permission mode");
                        self.state.permission.requested = None;
                        self.state.permission.sent = None;
                        self.send_options();
                    }
                }
            }
        }
        if let Some(value) = self.state.thought.requested.clone() {
            if value == self.state.thought.applied {
                self.state.thought.requested = None;
                self.state.thought.sent = None;
            } else {
                self.state.thought.sent = Some(value.clone());
                // Both commands clear the other's stale state in the agent
                // (`SetThinkingBudget` clears effort, and vice versa), so the
                // reported `ModelInfo` will settle the overlay.
                let command = match self.state.thought_kind {
                    ThoughtKind::Effort => value
                        .parse::<tact_llm::OpenAiReasoningEffort>()
                        .ok()
                        .map(|effort| UserCommand::SetReasoningEffort(Some(effort.into()))),
                    ThoughtKind::Budget => value
                        .parse::<usize>()
                        .ok()
                        .map(UserCommand::SetThinkingBudget),
                };
                let sent = match command {
                    Some(command) => self.host.send(command).map_err(|error| error.to_string()),
                    None => Err(format!("`{value}` is not a valid thought level")),
                };
                if let Err(error) = sent {
                    warn!(%self.session_id, %error, "failed to send thought level");
                    self.state.thought.requested = None;
                    self.state.thought.sent = None;
                    self.send_options();
                }
            }
        }
    }

    fn cancel_session(&mut self) {
        // Answer the waiting Tact requests before sending Cancel. A turn
        // parked on a permission or question cannot reach its cancellation
        // checkpoint until those waiters are released, and the driver's
        // command queue may still be parked behind the turn.
        let responder = self.host.ui_responder();
        for pending in self.host.pending_requests() {
            let response = match pending.kind {
                PendingUiRequestKind::Select => UiResponse::Select {
                    request_id: pending.request_id,
                    choice: None,
                },
                PendingUiRequestKind::MultiSelect => UiResponse::MultiSelect {
                    request_id: pending.request_id,
                    choices: None,
                },
            };
            if !responder.respond(response) {
                debug!(%self.session_id, request_id = pending.request_id, "pending request was already answered");
            }
        }
        for (_, cancellation) in self.open_requests.drain() {
            let _ = cancellation.cancel();
        }
        self.published_requests.clear();
        let pending_continuation = self.turn.pending_continuation.take().is_some();
        let cancel_failed = self.host.send(UserCommand::Cancel).is_err();
        if cancel_failed {
            warn!(%self.session_id, "failed to send cancel");
        }
        // A waiting adapter continuation has no active host turn to answer
        // Cancel, so without this the client would keep a spinner forever.
        if (pending_continuation || cancel_failed) && self.turn.phase.is_running() {
            let stop = if pending_continuation {
                schema::StopReason::Cancelled
            } else {
                schema::StopReason::Error(schema::ErrorStopReason::new())
            };
            self.finish_turn(stop, None);
        }
    }

    /// Settle the session for `session/close`.
    ///
    /// Closing cancels foreground work exactly as `session/cancel` does, so the
    /// dialogs are withdrawn the same way and the turn ends with
    /// `stopReason: "cancelled"` — ACP names that reason for a close, not
    /// `error`. All of it goes out before the close response; nothing is sent
    /// for this session afterwards.
    fn settle_for_close(&mut self) {
        let responder = self.host.ui_responder();
        for pending in self.host.pending_requests() {
            let response = match pending.kind {
                PendingUiRequestKind::Select => UiResponse::Select {
                    request_id: pending.request_id,
                    choice: None,
                },
                PendingUiRequestKind::MultiSelect => UiResponse::MultiSelect {
                    request_id: pending.request_id,
                    choices: None,
                },
            };
            if !responder.respond(response) {
                debug!(%self.session_id, request_id = pending.request_id, "pending request was already answered");
            }
        }
        // Before the close response, per spec: every permission request and
        // elicitation scoped to a closed session is withdrawn with
        // `$/cancel_request`.
        for (_, cancellation) in self.open_requests.drain() {
            let _ = cancellation.cancel();
        }
        self.published_requests.clear();
        self.finish_turn(schema::StopReason::Cancelled, None);
    }

    /// Turn one `session/prompt` into either a model turn or a session action.
    /// Insert one prompt, honouring an `idempotencyKey`.
    ///
    /// Returns `Some(existing)` when the key was already recorded: ACP says a
    /// retry must answer with that message's id and insert nothing, so the
    /// prompt is dropped here rather than reaching Tact a second time. Returns
    /// `None` when the prompt was submitted under `message_id`, which is then
    /// recorded against the key.
    fn insert_prompt(
        &mut self,
        text: String,
        message_id: schema::MessageId,
        key: Option<String>,
        steer: bool,
    ) -> Result<Option<schema::MessageId>, String> {
        if let Some(key) = key.as_deref()
            && let Some(existing) = self.prompt_keys.get(key)
        {
            debug!(%self.session_id, %key, "duplicate idempotency key; nothing inserted");
            return Ok(Some(existing.clone()));
        }
        // The reader is writing the next prompt, so the previous turn's
        // suggestions are already stale. Withdrawing here also covers clients
        // that do not clear the list themselves on submit.
        self.withdraw_prompt_suggestions();
        self.handle_prompt(text, steer);
        if let Some(key) = key {
            // ACP bounds the key at 255 characters and clients use one per
            // submission, so an unbounded map would grow with the session. The
            // oldest key is the one whose submission is least likely to be
            // retried.
            const MAX_PROMPT_KEYS: usize = 256;
            if self.prompt_keys.insert(key.clone(), message_id).is_none() {
                self.prompt_key_order.push_back(key);
            }
            while self.prompt_key_order.len() > MAX_PROMPT_KEYS {
                if let Some(oldest) = self.prompt_key_order.pop_front() {
                    self.prompt_keys.remove(&oldest);
                }
            }
        }
        Ok(None)
    }

    fn handle_prompt(&mut self, text: String, steer: bool) {
        self.maybe_send_session_info(&text);
        let command = match t3_user_request(&text) {
            // T3 only skips its instruction wrapper for prompts starting with
            // `/`, so a `$skill` as a thread's first turn arrives wrapped. Only
            // a command the adapter answers itself is lifted out of the
            // wrapper; everything else reaches the model with the instructions
            // intact.
            Some(body) => match slash_command(body) {
                SlashCommand::Forward(_) => SlashCommand::Forward(text.clone()),
                command => command,
            },
            None => slash_command(&text),
        };
        if steer && self.turn.phase.is_running() && matches!(&command, SlashCommand::Forward(_)) {
            self.forward_user(UserCommand::SteerTask(text));
            return;
        }
        let forwarded = self.handle_prompt_command(command);
        if !forwarded {
            // Everything the adapter answers itself — an unknown skill, a
            // rejected `/model` value — still owes the client an idle: a prompt
            // response only means "inserted", so a command with no idle leaves
            // the client showing a turn that never ends.
            self.settle_local_prompt();
        }
    }

    /// Run one parsed prompt. Split from [`Self::handle_prompt`] so a
    /// command-plus-request prompt can run its command through the same arms.
    ///
    /// Returns whether the prompt was handed to the host. A host turn and a
    /// host command both settle themselves; only a local answer needs the
    /// caller to close the turn.
    fn handle_prompt_command(&mut self, command: SlashCommand) -> bool {
        match command {
            SlashCommand::Forward(text) => {
                self.forward_user(UserCommand::SubmitTask(text));
                true
            }
            SlashCommand::Model(value) => {
                self.apply_slash_config(MODEL_CONFIG_ID, value);
                false
            }
            SlashCommand::Permission(value) => {
                self.apply_slash_config(PERMISSION_CONFIG_ID, value);
                false
            }
            SlashCommand::Thought(value) => {
                self.apply_slash_config(THOUGHT_LEVEL_CONFIG_ID, value);
                false
            }
            SlashCommand::Skill { name, args } => self.invoke_skill(&name, &args),
            SlashCommand::Invalid(message) => {
                self.notice(
                    schema::NoticeSeverity::Warning,
                    "Command not run",
                    Some(message),
                );
                false
            }
            SlashCommand::Then(command, rest) => {
                // The command half may answer locally; the request half is a
                // real turn, so it owns the boundary even when the first half
                // sent a notice. A host command half would otherwise claim the
                // first answer-carrying update (`/stats`'s read-out) as its
                // own and settle the turn the request is still running.
                self.handle_prompt_command(*command);
                // The request half now owns the turn: the command half's
                // answer (or its timer) must not end it.
                if self.turn.phase.is_command() {
                    self.turn.phase = TurnPhase::Running(TurnOwner::Host);
                }
                self.forward_user(UserCommand::SubmitTask(rest));
                true
            }
            SlashCommand::Host(command) => {
                // Creating or resuming a Goal starts an out-of-band activation.
                // Its own `TaskIdle` owns the turn boundary; settling the prompt
                // on the creation notice would hide the work that follows.
                if matches!(
                    command,
                    UserCommand::CreateGoal { .. } | UserCommand::ResumeGoal { .. }
                ) {
                    self.forward_goal_start(command);
                } else if matches!(command, UserCommand::Compact) {
                    self.forward_long_command(command);
                } else {
                    if matches!(command, UserCommand::ListGoals { .. }) {
                        self.turn.awaiting_goal_list = true;
                    }
                    self.forward_slash_command(command);
                }
                true
            }
        }
    }

    /// Close a prompt the adapter answered itself.
    ///
    /// A live turn's own idle settles the prompt, so this only fires when no
    /// turn is running: sending an idle mid-turn would end the turn the model
    /// is still working on.
    fn settle_local_prompt(&mut self) {
        if self.turn.phase.is_running() {
            return;
        }
        self.send(idle(Some(schema::StopReason::EndTurn)));
    }

    /// Run a skill by wrapping its body the way the TUI does.
    ///
    /// The client inserted `$name`; a skill is a prompt template, so the turn
    /// the model sees must be the body, not the name. A name this session has
    /// no skill for is reported rather than silently submitted as text.
    ///
    /// Returns whether the skill was dispatched as a turn.
    fn invoke_skill(&mut self, name: &str, args: &str) -> bool {
        let registry = self.host.skill_registry();
        let registry = tact::skill::lock_skills(&registry);
        let Some(skill) = registry.skills().get(name) else {
            let available = registry.skills().keys().cloned().collect::<Vec<_>>();
            let mut available = available;
            available.sort();
            self.notice(
                schema::NoticeSeverity::Warning,
                format!("Unknown skill `{name}`"),
                Some(format!("Available: {}", available.join(", "))),
            );
            return false;
        };
        let task = tact::skill::format_skill_agent_task(skill, args);
        drop(registry);
        self.forward_user(UserCommand::SubmitTask(task));
        true
    }

    /// Apply a `/model`, `/permission`, or `/thought` argument against this
    /// session's own options, so the entity validating is the one that renders.
    fn apply_slash_config(&mut self, config_id: &'static str, value: String) {
        let running = self.turn.phase.is_running();
        let Some(option) = self.state.option_mut(config_id) else {
            return;
        };
        if !option.accepts(&value) {
            let accepted = option.candidates.join(", ");
            self.notice(
                schema::NoticeSeverity::Warning,
                format!("Unknown value for /{config_id}"),
                Some(format!("`{value}` is not one of: {accepted}")),
            );
            return;
        }
        let changed = option.begin_request(value);
        if changed && !running {
            self.apply_config_now();
        }
        self.send_options();
    }

    /// Forward a command the host answers as updates rather than a turn.
    ///
    /// The host never emits `TaskComplete` for these, but an ACP prompt still
    /// has to settle: a client waits for an idle after every prompt, so this
    /// owns the turn boundary itself. The answer arrives first as a notice,
    /// then the idle. A queued command errors immediately and still settles.
    fn forward_slash_command(&mut self, command: UserCommand) {
        self.forward_command(command, true);
    }

    /// Forward a command that owns its turn until it reports its own result.
    ///
    /// Compaction can take minutes; the short command timer would send idle
    /// while the summary is still being generated, and the completion notice
    /// would then arrive after the client closed the turn.
    fn forward_long_command(&mut self, command: UserCommand) {
        self.forward_command(command, false);
    }

    fn forward_command(&mut self, command: UserCommand, arm_settle_timer: bool) {
        // A command is a turn only when it is the prompt that started one. A
        // slash command sent while a model turn runs is a side read-out: it
        // must not claim that turn's boundary, or its answer (or the timer
        // below) would send an idle while the model is still working.
        let owns_turn = !self.turn.phase.is_running();
        if owns_turn {
            self.turn.phase = TurnPhase::Running(TurnOwner::Command);
            self.send(running());
        }
        if let Err(error) = self.host.send(command) {
            warn!(%self.session_id, %error, "failed to send slash command");
            self.notice(
                schema::NoticeSeverity::Error,
                "Command failed",
                Some(error.to_string()),
            );
            self.finish_turn(
                schema::StopReason::Error(schema::ErrorStopReason::new()),
                None,
            );
            return;
        }
        // The host answers through the same event channel this actor reads, so
        // the idle cannot follow here: the answer is still queued. The turn
        // settles when an answer-carrying update arrives, not merely when any
        // event does — session bookkeeping events (a background-task snapshot)
        // are delivered at arbitrary times and would otherwise close the turn
        // before the answer reached the client. A command that produces no
        // answer at all settles on the fallback below. A command issued while
        // another turn runs does not take ownership of it.
        if !arm_settle_timer || !owns_turn {
            return;
        }
        let commands = self.commands.clone();
        tokio::spawn(async move {
            tokio::time::sleep(COMMAND_SETTLE_TIMEOUT).await;
            let _ = commands.send(SessionCommand::SettleCommand);
        });
    }

    /// Start a Goal activation as the prompt's turn.
    ///
    /// Unlike a read-out command, the Goal runner keeps producing updates and
    /// closes the turn with `TaskIdle`, so no command-settle timer is armed.
    fn forward_goal_start(&mut self, command: UserCommand) {
        if !self.turn.phase.is_running() {
            self.turn.phase = TurnPhase::Running(TurnOwner::Host);
            self.send(running());
        }
        if let Err(error) = self.host.send(command) {
            warn!(%self.session_id, %error, "failed to start goal");
            self.notice(
                schema::NoticeSeverity::Error,
                "Goal failed to start",
                Some(error.to_string()),
            );
            self.finish_turn(
                schema::StopReason::Error(schema::ErrorStopReason::new()),
                None,
            );
        }
    }

    /// Whether one host event answers the running command turn, and how.
    ///
    /// `None` means the event is not an answer: progress logging, session
    /// bookkeeping, or anything that arrives between the prompt and the reply.
    /// A `/compact` turn logs several bracketed lines while it works, so
    /// treating "any update" as the answer would settle the turn before the
    /// compaction ever finished.
    fn command_answer(&self, event: &HostEvent) -> Option<CommandAnswer> {
        let HostEvent::Agent(update) = event else {
            return None;
        };
        command_answer(
            self.turn.phase,
            update.as_ref(),
            self.turn.compaction.is_open(),
        )
    }

    /// Close a command turn. Idempotent: `finish_turn` is gated on `Running`,
    /// so an event that already settled is not settled twice.
    fn settle_command_turn(&mut self, answer: CommandAnswer) {
        if self.turn.phase.is_command() {
            self.turn.awaiting_goal_list = false;
            self.finish_turn(answer.stop_reason(), None);
        }
    }

    fn forward_user(&mut self, command: UserCommand) {
        let user_prompt = matches!(
            &command,
            UserCommand::SubmitTask(_) | UserCommand::SteerTask(_)
        );
        let pending_continuation = self.turn.pending_continuation.is_some();
        if user_prompt {
            // A real prompt supersedes a waiting automatic continuation and
            // starts a fresh continuation budget for what the user is asking.
            self.turn.reset_continuations();
        }
        // A steer sent while the host is idle (because a continuation was
        // pending) would otherwise sit in the steer inbox until a later turn;
        // deliver it as the new turn it is.
        let command = if pending_continuation && matches!(&command, UserCommand::SteerTask(_)) {
            match command {
                UserCommand::SteerTask(text) => UserCommand::SubmitTask(text),
                other => other,
            }
        } else {
            command
        };
        let prompt = matches!(&command, UserCommand::SubmitTask(_));
        let ui_response = matches!(&command, UserCommand::UiResponse(_));
        if prompt && !self.turn.phase.is_running() {
            self.turn.phase = TurnPhase::Running(TurnOwner::Host);
            self.send(running());
        } else if ui_response && self.turn.phase.is_running() {
            // The actor sent requires_action before publishing; progress
            // resumed with this answer. Never emit running after idle.
            self.send(running());
        }
        if let Err(error) = self.host.send(command) {
            warn!(%self.session_id, %error, "failed to send command to host");
            // A refused prompt must still settle: the client waits for idle.
            if prompt {
                self.finish_turn(
                    schema::StopReason::Error(schema::ErrorStopReason::new()),
                    None,
                );
            }
        }
    }

    /// Keep a host turn open by scheduling a delayed continuation.
    ///
    /// Two bounded cases use this:
    /// - `Truncated`: after Tact's own in-kernel continuation budget is spent,
    ///   the ACP turn stays running and a normal prompt is submitted after a
    ///   growing delay, up to [`MAX_OUTPUT_CONTINUATIONS`] times.
    /// - `EmptyReply`: a failure produced no visible answer at all (transport
    ///   error, empty turn, or only reasoning), so the turn gets one more
    ///   chance after a pause, up to [`MAX_EMPTY_REPLY_CONTINUATIONS`] times.
    ///
    /// Returns whether the turn was kept open; `false` means the caller should
    /// settle it with the existing error path.
    fn schedule_continuation(&mut self, kind: ContinuationKind) -> bool {
        if !matches!(self.turn.phase, TurnPhase::Running(TurnOwner::Host)) {
            return false;
        }
        if self.turn.pending_continuation.is_some() {
            return false;
        }
        let used = match kind {
            ContinuationKind::Truncated => self.turn.output_continuations,
            ContinuationKind::EmptyReply => self.turn.empty_reply_continuations,
        };
        let max = kind.max_attempts();
        if used >= max {
            return false;
        }
        let attempt = used + 1;
        let delay = output_continuation_delay(attempt);
        let token = self.turn.next_continuation_token();
        self.turn.pending_continuation = Some(PendingContinuation { token, kind });
        // The partial answer is already on the wire; close its message and
        // thought so the client draws a clean segment boundary before the
        // notice. The next assistant message gets a fresh id.
        self.finalize_agent_message();
        self.finalize_thought();
        let (title, description) = kind.notice(delay, attempt);
        self.notice(schema::NoticeSeverity::Info, title, Some(description));
        let commands = self.commands.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = commands.send(SessionCommand::ContinuationDue { token });
        });
        true
    }

    /// Dispatch a scheduled continuation if its token is still current.
    fn continuation_if_due(&mut self, token: u64) {
        let Some(pending) = self.turn.pending_continuation else {
            return;
        };
        if pending.token != token {
            return;
        }
        self.turn.pending_continuation = None;
        if !matches!(self.turn.phase, TurnPhase::Running(TurnOwner::Host)) {
            return;
        }
        let attempt = match pending.kind {
            ContinuationKind::Truncated => {
                self.turn.output_continuations = self.turn.output_continuations.saturating_add(1);
                self.turn.output_continuations
            }
            ContinuationKind::EmptyReply => {
                self.turn.empty_reply_continuations =
                    self.turn.empty_reply_continuations.saturating_add(1);
                self.turn.empty_reply_continuations
            }
        };
        let prompt = pending.kind.prompt(attempt);
        if let Err(error) = self.host.send(UserCommand::SubmitTask(prompt.to_string())) {
            warn!(%self.session_id, %error, "failed to send continuation");
            self.notice(
                schema::NoticeSeverity::Error,
                "Continuation failed",
                Some(error.to_string()),
            );
            self.finish_turn(
                schema::StopReason::Error(schema::ErrorStopReason::new()),
                None,
            );
        }
    }

    fn respond_ui(&self, response: UiResponse) {
        let _ = self
            .commands
            .send(SessionCommand::User(UserCommand::UiResponse(response)));
    }

    /// Announce `requires_action` only if the request is still unanswered after
    /// a short grace period. Clients that auto-approve answer immediately, so
    /// their timeline gets no "Action required" card.
    fn schedule_requires_action(&self, request_id: u64) {
        let commands = self.commands.clone();
        tokio::spawn(async move {
            tokio::time::sleep(REQUIRES_ACTION_DELAY).await;
            let _ = commands.send(SessionCommand::RequiresActionIfPending { request_id });
        });
    }

    fn requires_action_if_pending(&mut self, request_id: u64) {
        if !self.turn.phase.is_running() {
            return;
        }
        if self
            .host
            .pending_requests()
            .iter()
            .any(|request| request.request_id == request_id)
        {
            self.send(requires_action());
        }
    }

    fn send_options(&self) {
        self.send(schema::SessionUpdate::ConfigOptionUpdate(
            schema::ConfigOptionUpdate::new(self.state.config_options()),
        ));
    }

    fn publish_background_tasks(&mut self, tasks: &[BackgroundTaskSnapshot]) {
        for task in tasks {
            let terminal_id = schema::TerminalId::new(format!("tact-bg-{}", task.id));
            let mut update = schema::TerminalUpdate::new(terminal_id.clone())
                .command(task.command.clone())
                .cwd(self.cwd.clone())
                .output(schema::TerminalOutput::new(
                    base64::engine::general_purpose::STANDARD.encode(task.output_tail.as_bytes()),
                ));
            match task.status {
                BackgroundTaskStatusSnapshot::Running => {}
                BackgroundTaskStatusSnapshot::Completed => {
                    update =
                        update.exit_status(schema::TerminalExitStatus::new().exit_code(Some(0)));
                }
                BackgroundTaskStatusSnapshot::Error => {
                    update =
                        update.exit_status(schema::TerminalExitStatus::new().exit_code(Some(1)));
                }
            }
            self.send(schema::SessionUpdate::TerminalUpdate(update));
        }
        let work = background_work_for(tasks);
        // `None` means no snapshot has arrived yet. Comparing against it would
        // make the startup snapshot look like a change and publish an idle
        // before any turn ran; only a later change (or a live turn) needs a
        // state update.
        let changed = self
            .background
            .as_ref()
            .is_some_and(|previous| previous != &work);
        self.background = Some(work);
        if changed || self.turn.phase.is_running() {
            self.publish_current_state();
        }
    }

    fn background_snapshot(&self) -> Vec<schema::BackgroundWork> {
        let mut work = self.background.clone().unwrap_or_default();
        for session in self
            .subagent_sessions
            .values()
            .filter(|session| session.detached)
        {
            work.push(schema::BackgroundWork::Subagent(
                schema::BackgroundSubagent::new(session.id.clone()),
            ));
        }
        work
    }

    fn publish_current_state(&self) {
        if self.background.is_none() {
            return;
        }
        if self.turn.phase.is_running() {
            self.send(running());
        } else {
            self.send(idle(None));
        }
    }

    /// Publish one compaction lifecycle event to the client's card.
    ///
    /// The lifecycle is typed all the way from the kernel; nothing here reads
    /// notice text, because a log line cannot tell a compaction from anything
    /// else that happens to contain the word.
    fn handle_compaction(&mut self, event: &tact_agent_api::CompactionEvent) {
        let next_id = self.next_message.fetch_add(1, Ordering::Relaxed);
        let updates = self.turn.compaction.apply(event, || {
            schema::CompactionId::new(format!("compaction-{next_id}"))
        });
        for update in updates {
            self.send(schema::SessionUpdate::CompactionUpdate(update));
        }
    }

    fn with_background(&self, update: schema::SessionUpdate) -> schema::SessionUpdate {
        if self.background.is_none() {
            return update;
        }
        let work = self.background_snapshot();
        match update {
            schema::SessionUpdate::StateUpdate(schema::StateUpdate::Running(state)) => {
                schema::SessionUpdate::StateUpdate(schema::StateUpdate::Running(
                    state.background(work),
                ))
            }
            schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(state)) => {
                schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(
                    state.background(work),
                ))
            }
            schema::SessionUpdate::StateUpdate(schema::StateUpdate::RequiresAction(state)) => {
                schema::SessionUpdate::StateUpdate(schema::StateUpdate::RequiresAction(
                    state.background(work),
                ))
            }
            schema::SessionUpdate::StateUpdate(schema::StateUpdate::Unknown(state)) => {
                schema::SessionUpdate::StateUpdate(schema::StateUpdate::Unknown(
                    state.background(work),
                ))
            }
            other => other,
        }
    }

    fn maybe_send_session_info(&mut self, text: &str) {
        if self.title_sent {
            return;
        }
        let body = t3_user_request(text).unwrap_or(text);
        let title = first_line(body, 80);
        if title.trim().is_empty() {
            return;
        }
        self.title_sent = true;
        self.send(schema::SessionUpdate::SessionInfoUpdate(
            schema::SessionInfoUpdate::new()
                .title(title)
                .updated_at(now_rfc3339()),
        ));
    }

    fn send_on(&self, session_id: &schema::SessionId, update: schema::SessionUpdate) {
        if let Err(error) = send_update(&self.connection, session_id, update) {
            debug!(%self.session_id, %session_id, %error, "failed to send child session update");
        }
    }

    /// Announce an ACP v2 child session for a `spawn_subagent` call. The parent
    /// tool call also gets a display-only session reference.
    ///
    /// A client that cannot render child sessions gets none of this: it sees
    /// the ordinary tool card, which is a complete record of the same call. See
    /// [`ClientSupport::child_sessions`].
    fn announce_subagent(
        &mut self,
        tool_id: &str,
        arg_summary: &str,
        arg_full: &str,
        presentation: &ToolPresentationInfo,
    ) -> Option<schema::SessionId> {
        if presentation.visual_kind != ToolVisualKind::Subagent || !self.support.child_sessions {
            return None;
        }
        if let Some(session) = self.subagent_sessions.get(tool_id) {
            return Some(session.id.clone());
        }
        let id = schema::SessionId::new(format!("{}:subagent:{tool_id}", self.session_id.0));
        let title = first_line(
            if arg_summary.trim().is_empty() {
                arg_full
            } else {
                arg_summary
            },
            120,
        );
        self.send(schema::SessionUpdate::SubagentUpdate(
            schema::SubagentUpdate::new(id.clone())
                .title(title)
                .description(arg_full.to_string())
                .state(schema::StateUpdate::Running(
                    schema::RunningStateUpdate::new(),
                )),
        ));
        let message_id = schema::MessageId::new(format!("{}:user", id.0));
        self.send_on(
            &id,
            schema::SessionUpdate::UserMessage(
                schema::UserMessage::new(message_id).content(vec![arg_full.to_string().into()]),
            ),
        );
        self.subagent_sessions.insert(
            tool_id.to_string(),
            SubagentSession {
                id: id.clone(),
                assistant_message: schema::MessageId::new(format!("{}:assistant", id.0)),
                thought_message: schema::MessageId::new(format!("{}:thought", id.0)),
                detached: false,
            },
        );
        Some(id)
    }

    fn forward_subagent_stream(&self, tool_id: &str, text: &str) {
        let Some(session) = self.subagent_sessions.get(tool_id) else {
            return;
        };
        self.send_on(
            &session.id,
            schema::SessionUpdate::AgentMessage(
                schema::AgentMessage::new(session.assistant_message.clone())
                    .content(vec![text.to_string().into()]),
            ),
        );
    }

    fn forward_subagent_entry(
        &mut self,
        tool_id: &str,
        entry: tact_protocol::SubagentTranscriptEntry,
    ) {
        let Some((child, assistant_message, thought_message)) =
            self.subagent_sessions.get(tool_id).map(|session| {
                (
                    session.id.clone(),
                    session.assistant_message.clone(),
                    session.thought_message.clone(),
                )
            })
        else {
            return;
        };
        match entry {
            tact_protocol::SubagentTranscriptEntry::Assistant(text) => {
                self.send_on(
                    &child,
                    schema::SessionUpdate::AgentMessage(
                        schema::AgentMessage::new(assistant_message).content(vec![text.into()]),
                    ),
                );
                // `agent_message` replaces content by id. A child that runs
                // more than one model turn (any tool use) would otherwise
                // overwrite its earlier answer, so the next turn gets a fresh
                // id while this one keeps the streamed snapshot's id.
                let next = self.next_id("child-assistant");
                if let Some(session) = self.subagent_sessions.get_mut(tool_id) {
                    session.assistant_message = next;
                }
            }
            tact_protocol::SubagentTranscriptEntry::Thinking { text, .. } => {
                // A blank thought would paint an empty thinking row in the
                // client; skip it and keep the message id for the next one.
                if tact_llm::reasoning_has_words(&text) {
                    self.send_on(
                        &child,
                        schema::SessionUpdate::AgentThought(
                            schema::AgentThought::new(thought_message).content(vec![text.into()]),
                        ),
                    );
                    let next = self.next_id("child-thought");
                    if let Some(session) = self.subagent_sessions.get_mut(tool_id) {
                        session.thought_message = next;
                    }
                }
            }
            tact_protocol::SubagentTranscriptEntry::Step(step) => {
                let status = match step.status {
                    tact_protocol::SubagentStepStatus::Running => {
                        schema::ToolCallStatus::InProgress
                    }
                    tact_protocol::SubagentStepStatus::Success => schema::ToolCallStatus::Completed,
                    tact_protocol::SubagentStepStatus::Failed => schema::ToolCallStatus::Failed,
                    tact_protocol::SubagentStepStatus::Cancelled => {
                        schema::ToolCallStatus::Cancelled
                    }
                };
                let is_running = matches!(status, schema::ToolCallStatus::InProgress);
                let mut update = self.tool_call_update(
                    &step.tool_id,
                    &step.tool_name,
                    &step.arg_summary,
                    &step.arg_full,
                    &step.presentation,
                    status.clone(),
                    None,
                );
                if is_running {
                    if !step.message.is_empty() {
                        update = update.content(vec![text_tool_content(step.message)]);
                    }
                } else {
                    let text = step.detail.as_deref().unwrap_or(&step.message);
                    update = finish_tool_update(update, status, text);
                }
                self.send_on(&child, schema::SessionUpdate::ToolCallUpdate(update));
            }
            tact_protocol::SubagentTranscriptEntry::Info(text) => self.send_on(
                &child,
                schema::SessionUpdate::AgentMessage(
                    schema::AgentMessage::new(self.next_id("child-info"))
                        .content(vec![text.into()]),
                ),
            ),
            tact_protocol::SubagentTranscriptEntry::Error(text) => self.send_on(
                &child,
                schema::SessionUpdate::Notice(
                    schema::Notice::new(schema::NoticeSeverity::Error, "Subagent error")
                        .description(Some(text)),
                ),
            ),
        }
    }

    fn finish_subagent(&mut self, tool_id: &str, success: bool, summary: &str) {
        let Some(session) = self.subagent_sessions.remove(tool_id) else {
            return;
        };
        let stop = if success {
            schema::StopReason::EndTurn
        } else {
            schema::StopReason::Error(schema::ErrorStopReason::new())
        };
        self.send(schema::SessionUpdate::SubagentUpdate(
            schema::SubagentUpdate::new(session.id.clone()).state(schema::StateUpdate::Idle(
                schema::IdleStateUpdate::new().stop_reason(Some(stop)),
            )),
        ));
        let message_id = schema::MessageId::new(format!("{}:summary", session.id.0));
        let message = schema::SessionMessage::new(message_id)
            .sender_session_id(session.id.clone())
            .recipient_session_id(self.session_id.clone())
            .content(vec![summary.to_string().into()]);
        self.send_on(&session.id, schema::SessionUpdate::SessionMessage(message));
    }

    fn track_open_tool(&mut self, tool_id: &str, update: schema::ToolCallUpdate) {
        self.turn.tools.insert(
            tool_id.to_string(),
            OpenTool {
                update,
                output: String::new(),
            },
        );
    }

    fn take_open_tool(&mut self, tool_id: &str) -> (String, schema::ToolCallUpdate) {
        self.turn
            .tools
            .remove(tool_id)
            .map(|tool| (tool.output, tool.update))
            .unwrap_or_else(|| {
                (
                    String::new(),
                    schema::ToolCallUpdate::new(tool_id.to_string()),
                )
            })
    }

    fn send_finished_step(&mut self, tool_id: &str, result: &StepResult) {
        let (progress, update) = self.take_open_tool(tool_id);
        let status = match result.status {
            StepStatus::Success => schema::ToolCallStatus::Completed,
            StepStatus::Failed => schema::ToolCallStatus::Failed,
            StepStatus::Cancelled => schema::ToolCallStatus::Cancelled,
        };
        let final_text = result
            .detail
            .as_deref()
            .filter(|detail| !detail.trim().is_empty())
            .unwrap_or(&result.message)
            .to_string();
        let detached = final_text.trim_start().starts_with("async_launched");
        if detached && let Some(session) = self.subagent_sessions.get_mut(tool_id) {
            session.detached = true;
        }
        if !detached && self.subagent_sessions.contains_key(tool_id) {
            self.finish_subagent(tool_id, result.status == StepStatus::Success, &final_text);
        }
        if detached {
            self.publish_current_state();
        }
        let text = combined_tool_text(&progress, &final_text);
        self.send(schema::SessionUpdate::ToolCallUpdate(finish_tool_update(
            update, status, &text,
        )));
    }

    #[allow(clippy::too_many_arguments)]
    fn tool_call_update(
        &self,
        tool_id: &str,
        tool_name: &str,
        arg_summary: &str,
        arg_full: &str,
        presentation: &ToolPresentationInfo,
        status: schema::ToolCallStatus,
        content: Option<String>,
    ) -> schema::ToolCallUpdate {
        let title = if !has_meaningful_args(arg_summary) {
            if presentation.display_name.trim().is_empty() {
                tool_name.to_string()
            } else {
                presentation.display_name.clone()
            }
        } else {
            arg_summary.to_string()
        };
        let kind = tool_kind(tool_name, presentation);
        // Only the pre-execution updates see the file as it was before the
        // tool ran. Recomputing a diff on a terminal update of a child step
        // would diff the already-edited file against the same arguments and
        // describe an edit that is not going to happen.
        let show_diff = matches!(
            &status,
            schema::ToolCallStatus::Pending | schema::ToolCallStatus::InProgress
        );
        let mut update = schema::ToolCallUpdate::new(tool_id.to_string())
            .name(tool_name.to_string())
            .title(title)
            .kind(kind.clone())
            .status(status);
        if let Some(raw) = parse_json(arg_full) {
            update = update.raw_input(raw);
        } else if matches!(kind, schema::ToolKind::Execute) && !arg_full.trim().is_empty() {
            // A command tool's full argument is the command line itself. Clients
            // read `rawInput.command` to show what actually ran; without it the
            // card can only repeat its own summary.
            update = update.raw_input(serde_json::json!({ "command": arg_full }));
        } else if matches!(presentation.visual_kind, ToolVisualKind::Subagent)
            && !arg_full.trim().is_empty()
        {
            // A subagent's full argument is its prompt. The card title is the
            // same text truncated, so clients that expand only when `rawInput`
            // is present had nothing to open.
            update = update.raw_input(serde_json::json!({ "prompt": arg_full }));
        }
        if let Some(path) = tool_path(tool_name, arg_full, presentation, &self.cwd) {
            update = update.locations(vec![schema::ToolCallLocation::new(path.clone())]);
            if show_diff && let Some(diff) = tool_diff(&path, tool_name, arg_full) {
                update = update.content(vec![schema::ToolCallContent::Diff(Box::new(diff))]);
            }
        }
        if let Some(content) = content {
            update = update.content(vec![text_tool_content(content)]);
        }
        update
    }

    fn ensure_agent_message(&mut self) -> schema::MessageId {
        if let Some(message) = &self.turn.agent_message {
            return message.id.clone();
        }
        let id = self.next_id("agent");
        self.turn.agent_message = Some(OpenMessage {
            id: id.clone(),
            text: String::new(),
        });
        id
    }

    fn ensure_thought(&mut self) -> schema::MessageId {
        if let Some(thought) = &self.turn.thought {
            return thought.id.clone();
        }
        let id = self.next_id("thought");
        self.turn.thought = Some(OpenMessage {
            id: id.clone(),
            text: String::new(),
        });
        id
    }

    fn finalize_agent_message(&mut self) {
        let Some(message) = self.turn.agent_message.take() else {
            return;
        };
        if message.text.trim().is_empty() {
            return;
        }
        self.send(schema::SessionUpdate::AgentMessage(
            schema::AgentMessage::new(message.id).content(vec![message.text.into()]),
        ));
    }

    fn finalize_thought(&mut self) {
        let Some(thought) = self.turn.thought.take() else {
            return;
        };
        if !tact_llm::reasoning_has_words(&thought.text) {
            return;
        }
        self.send(schema::SessionUpdate::AgentThought(
            schema::AgentThought::new(thought.id).content(vec![thought.text.into()]),
        ));
    }

    /// The only emitter of idle. Gated on `Running`, so a late completion or a
    /// cancel on an idle session cannot produce a second turn boundary.
    fn finish_turn(&mut self, stop_reason: schema::StopReason, fallback_text: Option<String>) {
        // A turn that ends while its summary is still open must not leave the
        // client's compaction card spinning forever. The kernel reports every
        // terminal state itself, so reaching this means the producer was torn
        // down mid-compaction.
        //
        // A clean `EndTurn` is excluded: see [`closes_compaction_card`].
        if closes_compaction_card(&stop_reason)
            && let Some(update) = self
                .turn
                .compaction
                .close_orphan("compaction did not finish before the turn ended")
        {
            self.send(schema::SessionUpdate::CompactionUpdate(update));
        }
        self.finalize_agent_message();
        self.finalize_thought();
        if !self.turn.saw_text
            && let Some(text) = fallback_text.filter(|text| !text.trim().is_empty())
        {
            let id = self.next_id("agent");
            self.send(schema::SessionUpdate::AgentMessage(
                schema::AgentMessage::new(id).content(vec![text.into()]),
            ));
        }
        let open: Vec<schema::ToolCallUpdate> = self
            .turn
            .tools
            .drain()
            .map(|(_, tool)| tool.update)
            .collect();
        for update in open {
            self.send(schema::SessionUpdate::ToolCallUpdate(
                update.status(schema::ToolCallStatus::Cancelled),
            ));
        }
        // A detached child outlives the turn that launched it (`async_launched`
        // is precisely "the parent may stop waiting now"). Cancelling it here
        // would report a still-running background subagent as cancelled and
        // drop every transcript update that follows; only synchronous children
        // are closed with their turn.
        let finished: Vec<String> = self
            .subagent_sessions
            .iter()
            .filter(|(_, session)| !session.detached)
            .map(|(tool_id, _)| tool_id.clone())
            .collect();
        for tool_id in finished {
            let Some(child) = self.subagent_sessions.remove(&tool_id) else {
                continue;
            };
            self.send(schema::SessionUpdate::SubagentUpdate(
                schema::SubagentUpdate::new(child.id).state(schema::StateUpdate::Idle(
                    schema::IdleStateUpdate::new().stop_reason(Some(schema::StopReason::Cancelled)),
                )),
            ));
        }
        self.turn.saw_text = false;
        self.turn.saw_tool = false;
        self.turn.reset_continuations();
        if self.title_sent {
            self.send(schema::SessionUpdate::SessionInfoUpdate(
                schema::SessionInfoUpdate::new().updated_at(now_rfc3339()),
            ));
        }
        if self.turn.phase.is_running() {
            self.send(idle(Some(stop_reason)));
            self.turn.phase = TurnPhase::Idle;
            self.apply_config_now();
        }
    }

    fn next_id(&self, kind: &str) -> schema::MessageId {
        let value = self.next_message.fetch_add(1, Ordering::Relaxed);
        schema::MessageId::new(format!("{kind}-{value}"))
    }

    fn send(&self, update: schema::SessionUpdate) {
        let update = self.with_background(update);
        if let Err(error) = send_update(&self.connection, &self.session_id, update) {
            debug!(%self.session_id, %error, "failed to send ACP update");
        }
    }

    fn notice(
        &self,
        severity: schema::NoticeSeverity,
        title: impl Into<String>,
        description: Option<String>,
    ) {
        let mut notice = schema::Notice::new(severity, title);
        if let Some(description) = description {
            notice = notice.description(Some(description));
        }
        self.send(schema::SessionUpdate::Notice(notice));
    }
}

/// The single mapper for "the user gave no usable answer". `multi` selects the
/// variant the waiting Tact request accepts.
fn declined(request_id: u64, multi: bool) -> UiResponse {
    if multi {
        UiResponse::MultiSelect {
            request_id,
            choices: None,
        }
    } else {
        UiResponse::Select {
            request_id,
            choice: None,
        }
    }
}

/// Build the form schema. Values are option indices so repeated labels stay
/// distinguishable and client text can never be mistaken for a position.
fn elicitation_schema(options: &[String], multi: bool) -> schema::ElicitationSchema {
    let items = options
        .iter()
        .enumerate()
        .map(|(index, label)| schema::EnumOption::new(index.to_string(), label.clone()))
        .collect::<Vec<_>>();
    let property = if multi {
        schema::ElicitationPropertySchema::from(schema::MultiSelectPropertySchema::titled(items))
    } else {
        schema::ElicitationPropertySchema::from(schema::StringPropertySchema::new().one_of(items))
    };
    schema::ElicitationSchema::new().property(ELICITATION_FIELD, property, true)
}

/// Map accepted content back to Tact indices. Anything malformed or out of
/// range is a declined answer rather than a bogus index.
fn map_accept(
    content: Option<IndexMap<String, schema::ElicitationContentValue>>,
    multi: bool,
    option_count: usize,
) -> Option<Vec<usize>> {
    let mut content = content?;
    let raw = match content.shift_remove(ELICITATION_FIELD)? {
        schema::ElicitationContentValue::String(id) => vec![id],
        schema::ElicitationContentValue::StringArray(ids) => ids,
        _ => return None,
    };
    let parsed = raw
        .iter()
        .map(|id| id.parse::<usize>().ok())
        .collect::<Option<Vec<_>>>()?;
    if parsed.iter().any(|index| *index >= option_count) {
        return None;
    }
    if !multi && parsed.len() != 1 {
        return None;
    }
    Some(parsed)
}

/// The transcript store for one workspace.
///
/// A session's history lives beside its workspace, in `.tact/tact.db`. This is
/// the one place that path decision and its error mapping are made.
async fn open_session_store(tact_path: &TactPath) -> Result<tact::store::DynSessionStore, Error> {
    open_sqlite_session_store(&tact_path.session_db_path())
        .await
        .map_err(|error| internal(format!("failed to open session store: {error:#}")))
}

fn send_update(
    connection: &ConnectionTo<Client>,
    session_id: &schema::SessionId,
    update: schema::SessionUpdate,
) -> AcpResult<()> {
    connection.send_notification(schema::UpdateSessionNotification::new(
        session_id.clone(),
        update,
    ))
}

fn running() -> schema::SessionUpdate {
    schema::SessionUpdate::StateUpdate(schema::StateUpdate::Running(
        schema::RunningStateUpdate::new(),
    ))
}

fn requires_action() -> schema::SessionUpdate {
    schema::SessionUpdate::StateUpdate(schema::StateUpdate::RequiresAction(
        schema::RequiresActionStateUpdate::new(),
    ))
}

fn idle(stop_reason: Option<schema::StopReason>) -> schema::SessionUpdate {
    schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(
        schema::IdleStateUpdate::new().stop_reason(stop_reason),
    ))
}

fn text_tool_content(text: impl Into<String>) -> schema::ToolCallContent {
    schema::ToolCallContent::Content(Box::new(schema::Content::new(text.into())))
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn background_work_for(tasks: &[BackgroundTaskSnapshot]) -> Vec<schema::BackgroundWork> {
    tasks
        .iter()
        .map(|task| {
            schema::BackgroundWork::Terminal(schema::BackgroundTerminal::new(
                schema::TerminalId::new(format!("tact-bg-{}", task.id)),
            ))
        })
        .collect()
}

/// Cap retained tool progress so a chatty subagent cannot grow one session's
/// adapter memory without bound. The client already saw the full live stream.
const TOOL_TEXT_CAP: usize = 64 * 1024;

fn push_tool_output(store: &mut String, text: &str) {
    let remaining = TOOL_TEXT_CAP.saturating_sub(store.len());
    if remaining == 0 {
        return;
    }
    let mut end = text.len().min(remaining);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    store.push_str(&text[..end]);
}

fn combined_tool_text(progress: &str, final_text: &str) -> String {
    let progress = progress.trim_end();
    let final_text = final_text.trim_end();
    if progress.is_empty() {
        final_text.to_string()
    } else if final_text.is_empty() || progress.contains(final_text) {
        progress.to_string()
    } else {
        format!("{progress}\n\n{final_text}")
    }
}

/// Apply a terminal status and text. Generic tools also carry the text as
/// `rawOutput` because T3 renders that field directly; without it the expanded
/// card shows the ACP content envelope as JSON instead of the result.
fn finish_tool_update(
    update: schema::ToolCallUpdate,
    status: schema::ToolCallStatus,
    text: &str,
) -> schema::ToolCallUpdate {
    let mut update = update.status(status);
    if text.trim().is_empty() {
        return update;
    }
    let mut content = update.content.value().cloned().unwrap_or_default();
    content.push(text_tool_content(text));
    update = update.content(content);
    if matches!(update.kind.value(), Some(schema::ToolKind::Other)) {
        update = update.raw_output(serde_json::Value::String(text.to_string()));
    }
    update
}

/// Flatten prompt content into one task text, writing images into the
/// workspace as files.
///
/// Tact takes a text task and de-inlines image references into paths the model
/// reads with `read_image`, so an ACP image block becomes a saved file plus a
/// markdown reference to it: no base64 crosses the protocol boundary twice,
/// and a prompt image behaves exactly like one the user attached in the TUI.
/// Whether one update reports tool/subagent/background activity, which makes
/// the turn's failure non-empty even without assistant text.
fn is_tool_activity(update: &AgentUpdate) -> bool {
    matches!(
        update,
        AgentUpdate::StepQueued { .. }
            | AgentUpdate::StepStarted { .. }
            | AgentUpdate::StepFinished { .. }
            | AgentUpdate::StepFailed { .. }
            | AgentUpdate::ToolProgress { .. }
            | AgentUpdate::ToolTranscript { .. }
            | AgentUpdate::ToolTranscriptStream { .. }
            | AgentUpdate::ToolMeta { .. }
            | AgentUpdate::BackgroundTaskFinished { .. }
            | AgentUpdate::SubagentFinished { .. }
    )
}

fn prompt_text(
    blocks: &[schema::ContentBlock],
    work_dir: &Path,
    image_stem: &str,
) -> Result<String, Error> {
    if blocks.is_empty() {
        return Err(invalid_params("prompt must not be empty"));
    }
    let mut parts = Vec::with_capacity(blocks.len());
    for (index, block) in blocks.iter().enumerate() {
        match block {
            schema::ContentBlock::Text(text) => parts.push(text.text.clone()),
            schema::ContentBlock::ResourceLink(link) => parts.push(format!(
                "[{}]({})",
                link.title.as_deref().unwrap_or(&link.name),
                link.uri
            )),
            schema::ContentBlock::Image(image) => {
                parts.push(write_prompt_image(image, index, work_dir, image_stem)?);
            }
            schema::ContentBlock::Resource(resource) => match &resource.resource {
                schema::EmbeddedResourceResource::TextResourceContents(text) => {
                    parts.push(text.text.clone());
                }
                schema::EmbeddedResourceResource::BlobResourceContents(_) => {
                    return Err(invalid_params(
                        "embedded binary resources are not supported; send text or an image",
                    ));
                }
                _ => {
                    return Err(invalid_params("unsupported embedded resource payload"));
                }
            },
            schema::ContentBlock::Audio(_) => {
                return Err(invalid_params(
                    "this agent does not accept audio prompt content",
                ));
            }
            _ => {
                return Err(invalid_params(
                    "this agent only supports text, resource_link, embedded text, and image prompt content",
                ));
            }
        }
    }
    Ok(parts.join("\n\n"))
}

/// Whether a host-published suggestion list still belongs to the turn the
/// client is showing.
///
/// The host computes suggestions after `TaskComplete`; a fast client can
/// submit the next prompt in that window. While a turn is running the list is
/// stale and must not overwrite the withdrawal sent when the turn started.
fn prompt_suggestions_are_current_for(phase: TurnPhase) -> bool {
    !phase.is_running()
}

/// Build the ACP update for a session's next-prompt list.
///
/// ACP carries prompts, not plain strings: each suggestion is a content-block
/// list that the client can send back through `session/prompt` unchanged. This
/// adapter only produces text blocks, and drops a blank suggestion rather than
/// sending an invalid prompt.
fn prompt_suggestions_update(suggestions: &[String]) -> schema::SessionUpdate {
    let suggestions = suggestions
        .iter()
        .filter(|text| !text.trim().is_empty())
        .map(|text| {
            schema::PromptSuggestion::new(vec![schema::ContentBlock::Text(
                schema::TextContent::new(text.clone()),
            )])
        })
        .collect::<Vec<_>>();
    schema::SessionUpdate::PromptSuggestionsUpdate(schema::PromptSuggestionsUpdate::new(
        suggestions,
    ))
}

/// Write one prompt image under the workspace and return its markdown
/// reference.
///
/// The file must live inside the workspace or `read_image` refuses it, so it
/// goes in a per-session `acp-images` directory and the reference is relative.
fn write_prompt_image(
    image: &schema::ImageContent,
    index: usize,
    work_dir: &Path,
    image_stem: &str,
) -> Result<String, Error> {
    let extension = match image.mime_type.0.as_ref() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        other => {
            return Err(invalid_params(format!(
                "unsupported image media type `{other}`"
            )));
        }
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(image.data.as_bytes())
        .map_err(|error| invalid_params(format!("image data is not valid base64: {error}")))?;
    let dir = work_dir.join(ACP_IMAGE_DIR);
    std::fs::create_dir_all(&dir)
        .map_err(|error| internal(format!("failed to create image directory: {error}")))?;
    // Per prompt, not per block index: the directory is shared by every turn
    // and every session in the workspace, so `prompt-0.png` would be
    // overwritten by the next image and a transcript reference would silently
    // change meaning.
    let stem = image_stem
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    let stem = if stem.is_empty() {
        "prompt".to_string()
    } else {
        stem
    };
    let name = format!("{stem}-{index}.{extension}");
    std::fs::write(dir.join(&name), bytes)
        .map_err(|error| internal(format!("failed to write prompt image: {error}")))?;
    Ok(format!("![prompt image]({ACP_IMAGE_DIR}/{name})"))
}

fn parse_json(value: &str) -> Option<serde_json::Value> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str(trimmed).ok()
}

fn tool_kind(tool_name: &str, presentation: &ToolPresentationInfo) -> schema::ToolKind {
    match presentation.visual_kind {
        ToolVisualKind::FileRead => schema::ToolKind::Read,
        ToolVisualKind::FileWrite | ToolVisualKind::FileEdit => schema::ToolKind::Edit,
        ToolVisualKind::Command => schema::ToolKind::Execute,
        ToolVisualKind::Task => schema::ToolKind::Think,
        ToolVisualKind::Subagent | ToolVisualKind::Sleep | ToolVisualKind::Generic => {
            match tool_name {
                "read_file" | "read_image" => schema::ToolKind::Read,
                "write_file" | "edit_file" | "apply_patch" => schema::ToolKind::Edit,
                "bash" | "run_command" | "background_run" => schema::ToolKind::Execute,
                "grep" | "glob" | "search" => schema::ToolKind::Search,
                "web_search" | "web_fetch" => schema::ToolKind::Fetch,
                _ => schema::ToolKind::Other,
            }
        }
    }
}

fn tool_path(
    tool_name: &str,
    arg_full: &str,
    presentation: &ToolPresentationInfo,
    cwd: &Path,
) -> Option<PathBuf> {
    let file_tool = matches!(
        presentation.visual_kind,
        ToolVisualKind::FileRead | ToolVisualKind::FileWrite | ToolVisualKind::FileEdit
    ) || matches!(
        tool_name,
        "read_file" | "read_image" | "write_file" | "edit_file" | "grep" | "glob"
    );
    if !file_tool {
        return None;
    }
    let raw = parse_json(arg_full)?;
    let path = raw
        .get("path")
        .or_else(|| raw.get("file_path"))
        .or_else(|| raw.get("file"))?
        .as_str()?;
    let path = Path::new(path);
    Some(if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    })
}

fn tool_diff(path: &Path, tool_name: &str, arg_full: &str) -> Option<schema::Diff> {
    let raw = parse_json(arg_full)?;
    let (old, new) = match tool_name {
        "edit_file" => {
            // The file is still pre-edit when this runs (queued/started), so
            // the real content is the old side. Building a patch from
            // `old_text` alone would claim the rest of the file was deleted.
            let original = std::fs::read_to_string(path).ok()?;
            let old_text = raw.get("old_text")?.as_str()?;
            let new_text = raw.get("new_text")?.as_str()?;
            if old_text.is_empty() || !original.contains(old_text) {
                return None;
            }
            let replace_all = raw
                .get("replace_all")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let updated = if replace_all {
                original.replace(old_text, new_text)
            } else {
                original.replacen(old_text, new_text, 1)
            };
            (original, updated)
        }
        "write_file" => {
            let new = raw.get("content")?.as_str()?.to_string();
            let old = match std::fs::read(path) {
                Ok(bytes) => String::from_utf8(bytes).ok()?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(_) => return None,
            };
            (old, new)
        }
        _ => return None,
    };
    if old == new {
        return None;
    }
    // A diff is a preview, not the edit. Spending megabytes of memory on a
    // pathological file to render it is worse than omitting the preview.
    const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;
    if old.len() > MAX_DIFF_BYTES || new.len() > MAX_DIFF_BYTES {
        return None;
    }
    let patch = unified_patch(path, &old, &new);
    let change = if old.is_empty() {
        schema::DiffChange::add(schema::AbsolutePath::new(path.to_path_buf()))
    } else {
        schema::DiffChange::modify(schema::AbsolutePath::new(path.to_path_buf()))
    };
    Some(schema::Diff::patch(patch, vec![change]))
}

/// A unified patch between two complete file contents.
///
/// The line matching comes from `similar`. The local work is the git-style
/// file header ACP's `git_patch` format expects and the `/dev/null` side of a
/// new file.
fn unified_patch(path: &Path, old: &str, new: &str) -> String {
    let display = path.to_string_lossy();
    let diff = similar::TextDiff::configure()
        .algorithm(similar::Algorithm::Patience)
        .diff_lines(old, new);
    let mut unified = diff.unified_diff();
    unified.context_radius(3);
    let old_label = if old.is_empty() {
        "/dev/null".to_string()
    } else {
        format!("a/{display}")
    };
    let new_label = format!("b/{display}");
    unified.header(&old_label, &new_label);
    format!("diff --git a/{display} b/{display}\n{unified}")
}

/// A no-argument tool serializes as `{}` (or another empty JSON container).
/// That is not a title; fall back to the tool's display name instead.
fn has_meaningful_args(summary: &str) -> bool {
    let summary = summary.trim();
    !summary.is_empty() && summary != "{}" && summary != "[]" && summary != "null"
}

fn permission_kind(label: &str) -> schema::PermissionOptionKind {
    let lower = label.to_ascii_lowercase();
    if lower.contains("always") && (lower.contains("allow") || !lower.contains("deny")) {
        schema::PermissionOptionKind::AllowAlways
    } else if lower.contains("always") && lower.contains("deny") {
        schema::PermissionOptionKind::RejectAlways
    } else if lower.contains("allow") || lower.contains("approve") || lower.contains("yes") {
        schema::PermissionOptionKind::AllowOnce
    } else if lower.contains("deny") || lower.contains("reject") || lower.contains("no") {
        schema::PermissionOptionKind::RejectOnce
    } else {
        schema::PermissionOptionKind::Other("_tact".to_string())
    }
}

/// Whether a reasoning delta is worth sending to an ACP client.
///
/// A chunk with no words of its own is dropped until the thought has
/// something to say; after that every non-empty chunk is kept so the
/// spacing between words is preserved. Quote-only placeholders (`" "`) count
/// as having no words, same as whitespace.
fn should_forward_thought(has_words: bool, delta: &str) -> bool {
    !delta.is_empty() && (has_words || tact_llm::reasoning_has_words(delta))
}

fn first_line(text: &str, max_chars: usize) -> String {
    let line = text.lines().next().unwrap_or(text).trim();
    let mut result: String = line.chars().take(max_chars).collect();
    if result.is_empty() {
        result = "Tact needs approval".to_string();
    }
    result
}

fn invalid_params(message: impl ToString) -> Error {
    Error::invalid_params().data(message.to_string())
}

fn internal(message: impl ToString) -> Error {
    Error::internal_error().data(message.to_string())
}

fn session_not_found(session_id: &schema::SessionId) -> Error {
    schema::Error::session_not_found(session_id.clone()).into()
}

/// The configured context window, or 0 when unknown.
///
/// Tact reports usage as "tokens in context" and leaves the window to config,
/// so a client's context meter needs both; an unknown window is reported as 0
/// rather than guessed, which makes the client show the used count alone.
fn context_window() -> u64 {
    tact::config::try_settings()
        .map(|settings| settings.agent.model_context_window as u64)
        .unwrap_or(0)
}

/// The commands this adapter advertises to an ACP client.
///
/// T3 sends a chosen command back as verbatim `/name args` prompt text, so this
/// list and [`slash_command`] must agree: a command named here with no handler
/// would reach the model as literal text.
fn available_commands(skills: &[(String, String)]) -> Vec<schema::AvailableCommand> {
    let commands = [
        (
            "compact-context",
            "Compact the conversation context (T3 reserves `/compact`)",
            "",
        ),
        (
            "try-again",
            "Resume an interrupted turn without repeating what already ran",
            "",
        ),
        ("stats", "Show session token and turn statistics", ""),
        ("mcp", "Inspect the connected MCP servers", "[list|prompts]"),
        (
            "background",
            "List background tasks, or show one by id",
            "[task-id]",
        ),
        (
            "goal",
            "Create a Goal or control one that is already running",
            "create <objective> [-- <criterion>; ...] | list [--all] | show <id> | steer <text> | pause <id> | resume <id> | cancel <id> | accept <id> <text> | archive <id> | unarchive <id>",
        ),
        // These two resolve to the same state the config options hold; the
        // slash forms exist because a client that hides config options (or a
        // keyboard user) still needs a way to switch them. T3 owns the bare
        // `/model` and `/permission` spellings, so advertise names its composer
        // will actually forward.
        (
            "model-select",
            "Switch the Tact model for the rest of the session",
            "<model>",
        ),
        (
            "permission-mode",
            "Set the Tact permission mode",
            "default|plan|auto",
        ),
        (
            "thought",
            "Set the reasoning effort or thinking budget",
            "<level>",
        ),
    ];
    let mut available = commands
        .into_iter()
        .map(|(name, description, hint)| {
            let mut command = schema::Command::new(name, description);
            if !hint.is_empty() {
                command = command.input(schema::AvailableCommandInput::Text(
                    schema::TextCommandInput::new(hint),
                ));
            }
            schema::AvailableCommand::Command(command)
        })
        .collect::<Vec<_>>();
    // A `$name` entry is how a client tells a skill apart from a command; the
    // client inserts it verbatim as `$name args`, which `slash_command` then
    // resolves back to the skill body. A skill whose name begins with `$`
    // would be ambiguous, so it is left out of the menu (it is still reachable
    // as `/skill <name>` text the model can act on).
    available.extend(
        skills
            .iter()
            .filter(|(name, _)| !name.starts_with('$'))
            .map(|(name, description)| {
                schema::AvailableCommand::Command(
                    schema::Command::new(format!("${name}"), description.clone()).input(
                        schema::AvailableCommandInput::Text(schema::TextCommandInput::new(
                            "[args]",
                        )),
                    ),
                )
            }),
    );
    available
}

/// The skills a `session/new` or `session/resume` should advertise.
///
/// Read once per session from the same registry the agent uses. A failure is
/// not fatal: a session with no menu entries is worse than one with a menu,
/// but far better than one that cannot start.
fn available_skills(cwd: &std::path::Path) -> Vec<(String, String)> {
    match tact::skill::get_skill_registry(cwd) {
        Ok(registry) => {
            let mut skills = registry
                .skills()
                .iter()
                .filter(|(name, _)| !registry.is_disabled(name))
                .map(|(name, doc)| (name.clone(), doc.manifest.description.clone()))
                .collect::<Vec<_>>();
            skills.sort_by(|a, b| a.0.cmp(&b.0));
            skills
        }
        Err(error) => {
            debug!(%error, "failed to read skills for advertisement");
            Vec::new()
        }
    }
}

/// A slash command the adapter handles itself.
enum SlashCommand {
    Model(String),
    Permission(String),
    Thought(String),
    /// A `/goal` spelling that names no valid verb or lacks its argument.
    Invalid(String),
    /// `$name args`: the client's spelling for an advertised skill.
    Skill {
        name: String,
        args: String,
    },
    /// A command followed by a request on later lines: run both.
    Then(Box<SlashCommand>, String),
    /// A command the host answers as an update (`/compact`, `/stats`, ...).
    Host(UserCommand),
    /// Text that names no known command: it goes to the model verbatim, which
    /// is how a client is expected to treat an unadvertised `/…`.
    Forward(String),
}

fn goal_usage() -> String {
    "Usage: `/goal create <objective> [-- <criterion>; ...]`, `/goal list [--all]`, \
     `/goal show|pause|resume|cancel|archive|unarchive <id>`, `/goal steer <text>`, \
     or `/goal accept <id> <text>`."
        .to_string()
}

/// Translate the `/goal` surface into one host command.
///
/// The TUI owns the richer id-completion grammar; ACP only has the text the
/// user typed, so an id-taking verb requires one token. A one-word prompt that
/// is not a verb is treated as an objective, which keeps the shorthand in the
/// usage text working.
fn goal_command(args: &str) -> Result<UserCommand, String> {
    let args = args.trim();
    if args.is_empty() {
        return Err(goal_usage());
    }
    let (verb, rest) = match args.split_once(char::is_whitespace) {
        Some((verb, rest)) => (verb.to_ascii_lowercase(), rest.trim()),
        None => (args.to_ascii_lowercase(), ""),
    };
    let command = match verb.as_str() {
        "create" => {
            if rest.is_empty() {
                return Err(goal_usage());
            }
            create_goal_command(rest)
        }
        "list" => match rest {
            "" => UserCommand::ListGoals {
                include_archived: false,
            },
            "--all" => UserCommand::ListGoals {
                include_archived: true,
            },
            _ => return Err("`/goal list` takes only `--all`.".to_string()),
        },
        "show" | "pause" | "resume" | "cancel" | "archive" | "unarchive" => {
            let id = match rest.split_whitespace().collect::<Vec<_>>().as_slice() {
                [id] => (*id).to_string(),
                [] => return Err(format!("`/goal {verb}` needs a Goal id.")),
                _ => return Err(format!("`/goal {verb}` takes one Goal id.")),
            };
            match verb.as_str() {
                "show" => UserCommand::ShowGoal { goal_id: id },
                "pause" => UserCommand::PauseGoal { goal_id: id },
                "resume" => UserCommand::ResumeGoal { goal_id: id },
                "cancel" => UserCommand::CancelGoal { goal_id: id },
                "archive" => UserCommand::SetGoalArchived {
                    goal_id: id,
                    archived: true,
                },
                _ => UserCommand::SetGoalArchived {
                    goal_id: id,
                    archived: false,
                },
            }
        }
        "steer" => {
            if rest.is_empty() {
                return Err("`/goal steer` needs text.".to_string());
            }
            UserCommand::SteerGoal {
                goal_id: None,
                text: rest.to_string(),
            }
        }
        "accept" => {
            let mut parts = rest.splitn(2, char::is_whitespace);
            let goal_id = parts.next().unwrap_or_default().trim();
            let text = parts.next().unwrap_or_default().trim();
            if goal_id.is_empty() || text.is_empty() {
                return Err("`/goal accept` needs a Goal id and acceptance text.".to_string());
            }
            UserCommand::AcceptGoal {
                goal_id: goal_id.to_string(),
                text: text.to_string(),
            }
        }
        // `/goal <objective>`: an unknown verb is the start of the objective,
        // not a typo the user can correct from a usage line alone.
        _ => create_goal_command(args),
    };
    Ok(command)
}

fn create_goal_command(args: &str) -> UserCommand {
    let (objective, criteria) = match args.split_once(" -- ") {
        Some((objective, criteria)) => (
            objective.trim(),
            criteria
                .split(';')
                .map(str::trim)
                .filter(|criterion| !criterion.is_empty())
                .map(str::to_string)
                .collect(),
        ),
        None => (args.trim(), Vec::new()),
    };
    UserCommand::CreateGoal {
        title: objective.chars().take(80).collect(),
        objective: objective.to_string(),
        criteria,
    }
}

/// Build the notice for a Goal snapshot.
///
/// One notice carries the snapshot twice. `description` is the plain-text
/// read-out every client renders — one line per Goal, empty list as
/// "(no goals)". [`GOALS_META_KEY`] holds the same `Vec<GoalSnapshot>` as JSON
/// for a client that draws a native panel; it carries `objective`, `criteria`,
/// `acceptance`, `run_budget`, `phase`, and `archived`, which no one-line entry
/// can.
///
/// A client that ignores `_meta` loses nothing it could have rendered before,
/// and ACP requires implementations to ignore keys they do not recognize, so
/// the key is safe to always send. It is set even for an empty list (`[]`), so
/// a panel built from an earlier snapshot can clear itself.
fn goal_notice(goals: &[GoalSnapshot]) -> schema::Notice {
    let description = if goals.is_empty() {
        "(no goals)".to_string()
    } else {
        goals
            .iter()
            .map(|goal| {
                let mut line = format!(
                    "{} {} — {} · tasks {}/{}",
                    goal.status.marker(),
                    goal.title,
                    goal_status_label(goal.status),
                    goal.task_completed,
                    goal.task_total,
                );
                if let Some(reason) = &goal.wait_reason {
                    line.push_str(&format!(" · waiting: {reason}"));
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut meta = schema::Meta::new();
    // A snapshot that cannot serialize is a bug, but it must not cost the user
    // the text notice or the turn's idle: the notice stands on its own.
    match serde_json::to_value(goals) {
        Ok(value) => {
            meta.insert(GOALS_META_KEY.to_string(), value);
        }
        Err(error) => debug!(%error, "failed to serialize Goals for notice metadata"),
    }
    schema::Notice::new(schema::NoticeSeverity::Info, "Goals")
        .description(Some(description))
        .meta(meta)
}

fn goal_status_label(status: GoalStatusSnapshot) -> &'static str {
    match status {
        GoalStatusSnapshot::Draft => "draft",
        GoalStatusSnapshot::Queued => "queued",
        GoalStatusSnapshot::Running => "running",
        GoalStatusSnapshot::WaitingUser => "waiting for user",
        GoalStatusSnapshot::WaitingPermission => "waiting for permission",
        GoalStatusSnapshot::Paused => "paused",
        GoalStatusSnapshot::Verifying => "verifying",
        GoalStatusSnapshot::Succeeded => "succeeded",
        GoalStatusSnapshot::Failed => "failed",
        GoalStatusSnapshot::Cancelled => "cancelled",
    }
}

/// Parse one `/name args` prompt. Case-insensitive, matching the client's own
/// menu behavior.
fn slash_command(text: &str) -> SlashCommand {
    let trimmed = text.trim();
    // A `$name` prompt is the client's way of invoking an advertised skill;
    // it is not a slash command, but it needs the same "action, not a turn"
    // routing, so one parser owns both spellings.
    if let Some(rest) = trimmed.strip_prefix('$') {
        let (name, args) = match rest.split_once(char::is_whitespace) {
            Some((name, args)) => (name, args.trim()),
            None => (rest, ""),
        };
        return SlashCommand::Skill {
            name: name.to_string(),
            args: args.to_string(),
        };
    }
    let Some(rest) = trimmed.strip_prefix('/') else {
        return SlashCommand::Forward(text.to_string());
    };
    // A command is one line. A prompt that continues past it is a command
    // followed by a request (`/permission auto` then a question), and
    // swallowing the rest as arguments would both lose the request and make
    // the value invalid. Only `$skill` takes free-form text.
    let (line, rest_of_prompt) = match rest.split_once('\n') {
        Some((line, remainder)) => (line.trim(), remainder.trim()),
        None => (rest.trim(), ""),
    };
    let (name, args) = match line.split_once(char::is_whitespace) {
        Some((name, args)) => (name, args.trim()),
        None => (line, ""),
    };
    let command = match name.to_ascii_lowercase().as_str() {
        "compact" | "compact-context" => SlashCommand::Host(UserCommand::Compact),
        "try-again" => SlashCommand::Host(UserCommand::SubmitTask(
            tact_protocol::TRY_AGAIN_PROMPT.to_string(),
        )),
        "stats" => SlashCommand::Host(UserCommand::QueryStats),
        "mcp" => match args.split_whitespace().next() {
            Some("prompts") => SlashCommand::Host(UserCommand::McpPrompts {
                server: args.split_whitespace().nth(1).map(str::to_string),
            }),
            _ => SlashCommand::Host(UserCommand::McpList),
        },
        "background" => SlashCommand::Host(UserCommand::QueryBackground(
            args.split_whitespace().next().map(str::to_string),
        )),
        "goal" => match goal_command(args) {
            Ok(command) => SlashCommand::Host(command),
            Err(message) => SlashCommand::Invalid(message),
        },
        "model" | "model-select" if !args.is_empty() => SlashCommand::Model(args.to_string()),
        "permission" | "permission-mode" if !args.is_empty() => {
            SlashCommand::Permission(args.to_string())
        }
        "thought" if !args.is_empty() => SlashCommand::Thought(args.to_string()),
        _ => SlashCommand::Forward(text.to_string()),
    };
    // A recognized command with a request after it runs the command and then
    // submits the request as an ordinary turn, so neither half is dropped.
    // Compaction is the exception: T3 can append its own context after the
    // command line, and that context is not a request the model should answer.
    if matches!(command, SlashCommand::Host(UserCommand::Compact)) {
        return command;
    }
    if rest_of_prompt.is_empty() || matches!(command, SlashCommand::Forward(_)) {
        command
    } else {
        SlashCommand::Then(Box::new(command), rest_of_prompt.to_string())
    }
}

/// Translate the client's MCP servers into Tact's own project-config shape.
///
/// Tact connects these for this session only; they are never written to a
/// config file. A transport this adapter cannot build is a `-32602` rather
/// than a silent drop, because the client asked for tools the turn would then
/// be missing.
fn session_mcp_servers(
    servers: &[schema::McpServer],
) -> Result<Vec<(String, tact::mcp::McpProjectConfig)>, Error> {
    use tact::mcp::McpProjectConfig;

    servers
        .iter()
        .map(|server| match server {
            schema::McpServer::Stdio(stdio) => Ok((
                stdio.name.clone(),
                McpProjectConfig {
                    command: Some(stdio.command.0.display().to_string()),
                    args: stdio.args.clone(),
                    env: stdio
                        .env
                        .iter()
                        .map(|variable| (variable.name.clone(), variable.value.clone()))
                        .collect(),
                    ..McpProjectConfig::default()
                },
            )),
            schema::McpServer::Http(http) => Ok((
                http.name.clone(),
                McpProjectConfig {
                    url: Some(http.url.clone()),
                    headers: http
                        .headers
                        .iter()
                        .map(|header| (header.name.clone(), header.value.clone()))
                        .collect(),
                    ..McpProjectConfig::default()
                },
            )),
            other => {
                debug!(?other, "unsupported client MCP transport");
                Err(invalid_params(
                    "this agent supports stdio and http MCP servers only",
                ))
            }
        })
        .collect()
}

async fn replay_history(
    connection: &ConnectionTo<Client>,
    session_id: &schema::SessionId,
    cwd: &Path,
) -> Result<(), Error> {
    let store = open_session_store(&TactPath::new(cwd.to_path_buf())).await?;
    let messages = store
        .load_agent_session(session_id.0.as_ref())
        .await
        .map_err(|error| internal(format!("failed to load replay history: {error:#}")))?;
    for (index, message) in messages.iter().enumerate() {
        // Only the two turns a person sees are replayed. Compaction summaries,
        // hook/goal context, continuations and subagent results are stored as
        // `User` rows so the model sees them in order, but they are not
        // user-typed turns; replaying them would put fake bubbles in the
        // client's transcript. Tool results still flow through the block loop
        // because they complete the tool calls replayed just before them.
        let replayable = match message.role {
            AgentRole::User => {
                message.origin.is_user_turn() || message.origin == MessageOrigin::ToolResult
            }
            AgentRole::Assistant => true,
        };
        if !replayable {
            continue;
        }
        // T3 wraps the first prompt in instruction/runtime blocks. Replay
        // shows what the user typed, not the envelope the model needed.
        let unwrapped = if message.origin.is_user_turn() {
            message
                .content
                .iter()
                .find_map(|block| match block {
                    AgentContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .and_then(t3_user_request)
                .map(str::to_string)
        } else {
            None
        };
        let mut used_unwrapped = false;
        let mut content = Vec::new();
        for (block_index, block) in message.content.iter().enumerate() {
            match block {
                AgentContentBlock::Text { text } => {
                    if let Some(body) = &unwrapped {
                        if !used_unwrapped {
                            content.push(body.clone().into());
                            used_unwrapped = true;
                        }
                    } else {
                        content.push(text.clone().into());
                    }
                }
                AgentContentBlock::Image { source } => content.push(schema::ContentBlock::Image(
                    schema::ImageContent::new(source.data.clone(), source.media_type.clone()),
                )),
                AgentContentBlock::Thinking { thinking, .. } => {
                    if tact_llm::reasoning_has_words(thinking) {
                        let id =
                            schema::MessageId::new(format!("replay-{index}-thought-{block_index}"));
                        send_update(
                            connection,
                            session_id,
                            schema::SessionUpdate::AgentThought(
                                schema::AgentThought::new(id)
                                    .content(vec![thinking.clone().into()]),
                            ),
                        )?;
                    }
                }
                AgentContentBlock::ToolUse { id, name, input } => {
                    let update = schema::ToolCallUpdate::new(id.clone())
                        .name(name.clone())
                        .title(first_line(&input.to_string(), 120))
                        .kind(schema::ToolKind::Other)
                        .status(schema::ToolCallStatus::Pending)
                        .raw_input(input.clone());
                    send_update(
                        connection,
                        session_id,
                        schema::SessionUpdate::ToolCallUpdate(update),
                    )?;
                }
                AgentContentBlock::ToolResult {
                    tool_use_id,
                    content: result,
                    status,
                } => {
                    let status = match status {
                        ToolResultStatus::Success => schema::ToolCallStatus::Completed,
                        ToolResultStatus::Failed => schema::ToolCallStatus::Failed,
                        ToolResultStatus::Cancelled => schema::ToolCallStatus::Cancelled,
                        ToolResultStatus::Unknown => schema::ToolCallStatus::Completed,
                    };
                    send_update(
                        connection,
                        session_id,
                        schema::SessionUpdate::ToolCallUpdate(finish_tool_update(
                            schema::ToolCallUpdate::new(tool_use_id.clone()),
                            status,
                            result,
                        )),
                    )?;
                }
                AgentContentBlock::RedactedThinking { .. } => {}
            }
        }
        if content.is_empty() {
            continue;
        }
        let id = schema::MessageId::new(format!("replay-{index}-message"));
        let update = match message.role {
            AgentRole::User => {
                schema::SessionUpdate::UserMessage(schema::UserMessage::new(id).content(content))
            }
            AgentRole::Assistant => {
                schema::SessionUpdate::AgentMessage(schema::AgentMessage::new(id).content(content))
            }
        };
        send_update(connection, session_id, update)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use agent_client_protocol::schema::MaybeUndefined;

    use super::*;
    use tact_protocol::GoalPhaseSnapshot;

    fn selection() -> SelectOption {
        SelectOption {
            id: MODEL_CONFIG_ID,
            name: "Model",
            description: None,
            category: Some(schema::SessionConfigOptionCategory::Model),
            applied: "fake-a".to_string(),
            requested: None,
            sent: None,
            candidates: vec!["fake-a".to_string(), "fake-b".to_string()],
        }
    }

    /// Providers stream reasoning as whitespace-only chunks between segments,
    /// and DeepSeek V4.1 Flash can answer a tool step with a quote-space
    /// placeholder streamed as `"` + ` "`. Forwarding any of those before
    /// words arrive opens an ACP thought block with nothing in it — T3 Code
    /// draws those as empty `""` thinking rows. Leading blanks/placeholders
    /// stay dropped; once the thought has words, spacing inside it is
    /// preserved.
    #[test]
    fn blank_reasoning_chunks_do_not_open_a_thought() {
        let chunks = ["\n", "  ", "\"", " \"", "hello", " ", "world", "", "\n"];
        let mut has_words = false;
        let mut forwarded = Vec::new();
        for chunk in chunks {
            if should_forward_thought(has_words, chunk) {
                forwarded.push(chunk);
                if tact_llm::reasoning_has_words(chunk) {
                    has_words = true;
                }
            }
        }
        assert_eq!(forwarded, vec!["hello", " ", "world", "\n"]);
        assert!(!should_forward_thought(false, "\n\n"));
        assert!(!should_forward_thought(false, ""));
        assert!(!should_forward_thought(false, "\" \""));
        assert!(!should_forward_thought(false, "\""));
        assert!(should_forward_thought(true, " "));
        assert!(should_forward_thought(true, "\""));
        assert!(!should_forward_thought(true, ""));
    }

    #[test]
    fn a_client_can_steer_by_capability_or_t3_name() {
        let desktop = schema::Implementation::new("tact-desktop", "1");
        assert!(!client_can_steer(
            &desktop,
            &schema::ClientCapabilities::new()
        ));

        let mut meta = schema::Meta::new();
        meta.insert("tact".into(), serde_json::json!({ "steering": true }));
        assert!(client_can_steer(
            &desktop,
            &schema::ClientCapabilities::new().meta(meta)
        ));

        assert!(client_can_steer(
            &schema::Implementation::new(T3_CLIENT_NAME, "1"),
            &schema::ClientCapabilities::new()
        ));
    }

    #[test]
    fn initialize_advertises_the_steering_capability() {
        assert_eq!(
            steering_capability_meta().get("tact"),
            Some(&serde_json::json!({ "steering": true }))
        );
    }

    fn current_value(option: &SelectOption) -> String {
        let acp = option.to_acp();
        let schema::SessionConfigKind::Select(select) = &acp.kind else {
            panic!("a select option must stay a select");
        };
        select.current_value.0.to_string()
    }

    #[test]
    fn model_option_shows_the_request_until_the_runtime_confirms_it() {
        let mut model = selection();
        assert!(model.begin_request("fake-b".to_string()));
        assert_eq!(current_value(&model), "fake-b");

        assert!(
            !model.commit("fake-a".to_string()),
            "an unrelated runtime report must not move the advertised value"
        );
        assert_eq!(current_value(&model), "fake-b");

        assert!(
            model.commit("fake-b".to_string()),
            "the confirmation is a visible change"
        );
        assert!(!model.commit("fake-b".to_string()));

        assert!(
            model.commit("fake-a".to_string()),
            "an external change is announced"
        );
        assert_eq!(current_value(&model), "fake-a");
    }

    #[test]
    fn model_option_advertises_a_current_value_outside_the_candidates() {
        let mut model = selection();
        // Writers can hand the option a value the list does not contain (the
        // thought-level option starts at "none" that way), but ACP requires
        // the current value to be one of the advertised choices.
        model.begin_request("fake-c".to_string());
        let options = [model.to_acp()];
        assert!(matches!(
            options[0].category,
            Some(schema::SessionConfigOptionCategory::Model)
        ));
        let schema::SessionConfigKind::Select(select) = &options[0].kind else {
            panic!("model option must be a select");
        };
        assert_eq!(select.current_value.0.as_ref(), "fake-c");
        let schema::SessionConfigSelectOptions::Ungrouped(values) = &select.options else {
            panic!("model options must be ungrouped");
        };
        assert!(
            values
                .iter()
                .any(|value| value.value.0.as_ref() == "fake-c")
        );
    }

    #[test]
    fn map_accept_reads_indices_and_rejects_bad_ones() {
        let mut content = IndexMap::new();
        content.insert(
            ELICITATION_FIELD.to_string(),
            schema::ElicitationContentValue::StringArray(vec!["0".into(), "2".into()]),
        );
        assert_eq!(map_accept(Some(content), true, 3), Some(vec![0, 2]));

        let mut content = IndexMap::new();
        content.insert(
            ELICITATION_FIELD.to_string(),
            schema::ElicitationContentValue::String("1".into()),
        );
        assert_eq!(map_accept(Some(content.clone()), false, 3), Some(vec![1]));
        assert_eq!(map_accept(Some(content), false, 1), None);

        let mut content = IndexMap::new();
        content.insert(
            ELICITATION_FIELD.to_string(),
            schema::ElicitationContentValue::String("7".into()),
        );
        assert_eq!(map_accept(Some(content), false, 3), None);

        let mut content = IndexMap::new();
        content.insert(
            ELICITATION_FIELD.to_string(),
            schema::ElicitationContentValue::Boolean(true),
        );
        assert_eq!(map_accept(Some(content), true, 3), None);
    }

    #[test]
    fn elicitation_schema_uses_index_values() {
        let schema = elicitation_schema(&["yes".into(), "yes".into()], false);
        let schema::ElicitationPropertySchema::String(property) =
            &schema.properties[ELICITATION_FIELD]
        else {
            panic!("single select must be a string property");
        };
        let values = property.one_of.as_ref().expect("oneOf populated");
        assert_eq!(values[0].value, "0");
        assert_eq!(values[1].value, "1");
        assert_eq!(values[0].title, "yes");
        assert_eq!(
            schema.required.as_deref(),
            Some(&[ELICITATION_FIELD.to_string()][..])
        );

        let schema = elicitation_schema(&["a".into(), "b".into()], true);
        assert!(matches!(
            schema.properties[ELICITATION_FIELD],
            schema::ElicitationPropertySchema::Array(_)
        ));
    }

    #[test]
    fn prompt_suggestions_are_not_published_while_a_turn_is_running() {
        assert!(prompt_suggestions_are_current_for(TurnPhase::Idle));
        assert!(!prompt_suggestions_are_current_for(TurnPhase::Running(
            TurnOwner::Host
        )));
        assert!(!prompt_suggestions_are_current_for(TurnPhase::Running(
            TurnOwner::Command
        )));
    }

    #[test]
    fn prompt_suggestions_are_text_blocks_and_blanks_are_dropped() {
        let schema::SessionUpdate::PromptSuggestionsUpdate(update) =
            prompt_suggestions_update(&["Review the diff".to_string(), "   ".to_string()])
        else {
            panic!("expected a prompt-suggestions update");
        };
        assert_eq!(update.suggestions.len(), 1);
        let schema::ContentBlock::Text(text) = &update.suggestions[0].prompt[0] else {
            panic!("expected a text block");
        };
        assert_eq!(text.text, "Review the diff");

        let schema::SessionUpdate::PromptSuggestionsUpdate(empty) = prompt_suggestions_update(&[])
        else {
            panic!("expected a prompt-suggestions update");
        };
        assert!(empty.suggestions.is_empty());
    }

    #[test]
    fn prompt_text_accepts_text_and_resource_links() {
        let dir = tempfile::tempdir().expect("temp dir");
        let blocks = vec![
            schema::ContentBlock::Text(schema::TextContent::new("hello")),
            schema::ContentBlock::ResourceLink(schema::ResourceLink::new("file", "file:///tmp/a")),
        ];
        assert_eq!(
            prompt_text(&blocks, dir.path(), "test").expect("baseline blocks should be accepted"),
            "hello\n\n[file](file:///tmp/a)"
        );
    }

    #[test]
    fn prompt_images_are_saved_inside_the_workspace() {
        let dir = tempfile::tempdir().expect("temp dir");
        let blocks = vec![schema::ContentBlock::Image(schema::ImageContent::new(
            "aGVsbG8=",
            "image/png",
        ))];
        let text =
            prompt_text(&blocks, dir.path(), "session-user-1").expect("image blocks are accepted");
        assert_eq!(
            text,
            "![prompt image](.tact-acp-images/session-user-1-0.png)"
        );
        let saved = std::fs::read(dir.path().join(ACP_IMAGE_DIR).join("session-user-1-0.png"))
            .expect("the image is written into the workspace");
        assert_eq!(saved, b"hello");
    }

    #[test]
    fn prompt_text_rejects_audio() {
        let dir = tempfile::tempdir().expect("temp dir");
        let blocks = vec![schema::ContentBlock::Audio(schema::AudioContent::new(
            "AAAA",
            "audio/wav",
        ))];
        let error = prompt_text(&blocks, dir.path(), "test").expect_err("audio is not advertised");
        assert_eq!(error.code, agent_client_protocol::ErrorCode::INVALID_PARAMS);
    }

    #[test]
    fn edit_diff_reads_the_file_instead_of_inventing_one() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "one\ntwo\nthree\nfour\nfive\n").expect("seed file");
        let args = serde_json::json!({
            "path": "notes.txt",
            "old_text": "two",
            "new_text": "TWO",
        })
        .to_string();

        let diff = tool_diff(&path, "edit_file", &args).expect("an existing edit has a diff");
        assert!(matches!(
            diff.changes[0].operation,
            schema::DiffChangeOperation::Modify(_)
        ));
        let patch = diff.patch.expect("patch text").text;
        assert!(patch.contains("@@ -1,5 +1,5 @@"), "{patch}");
        assert!(
            patch.contains(" one\n"),
            "the first line is context: {patch}"
        );
        assert!(patch.contains("-two\n"), "{patch}");
        assert!(patch.contains("+TWO\n"), "{patch}");
        assert!(
            patch.contains(" five\n"),
            "the last line is context: {patch}"
        );
    }

    #[test]
    fn write_diff_shows_the_replaced_file_content() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "old\n").expect("seed file");
        let args = serde_json::json!({
            "path": "notes.txt",
            "content": "new\n",
        })
        .to_string();

        let diff = tool_diff(&path, "write_file", &args).expect("an overwrite has a diff");
        assert!(matches!(
            diff.changes[0].operation,
            schema::DiffChangeOperation::Modify(_)
        ));
        let patch = diff.patch.expect("patch text").text;
        assert!(patch.contains("-old\n"), "{patch}");
        assert!(patch.contains("+new\n"), "{patch}");
        assert!(!patch.contains("/dev/null"), "{patch}");
    }

    #[test]
    fn write_diff_marks_a_new_file_as_added() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("new.txt");
        let args = serde_json::json!({
            "path": "new.txt",
            "content": "hello\n",
        })
        .to_string();

        let diff = tool_diff(&path, "write_file", &args).expect("a new file has a diff");
        assert!(matches!(
            diff.changes[0].operation,
            schema::DiffChangeOperation::Add(_)
        ));
        let patch = diff.patch.expect("patch text").text;
        assert!(patch.contains("--- /dev/null"), "{patch}");
        assert!(patch.contains("+hello\n"), "{patch}");
    }

    #[test]
    fn permission_kind_maps_tact_labels() {
        assert_eq!(
            permission_kind("Allow once"),
            schema::PermissionOptionKind::AllowOnce
        );
        assert_eq!(
            permission_kind("Always allow this tool"),
            schema::PermissionOptionKind::AllowAlways
        );
        assert_eq!(
            permission_kind("Always allow this pattern"),
            schema::PermissionOptionKind::AllowAlways
        );
        assert_eq!(
            permission_kind("Deny"),
            schema::PermissionOptionKind::RejectOnce
        );
    }

    #[test]
    fn tool_kind_prefers_presentation_over_tool_name() {
        let mut presentation = ToolPresentationInfo::generic("Write");
        presentation.visual_kind = ToolVisualKind::FileWrite;
        assert_eq!(tool_kind("bash", &presentation), schema::ToolKind::Edit);

        let presentation = ToolPresentationInfo::generic("Command");
        assert_eq!(tool_kind("bash", &presentation), schema::ToolKind::Execute);
    }

    #[test]
    fn first_line_truncates_and_falls_back() {
        assert_eq!(first_line("first\nsecond", 80), "first");
        assert_eq!(first_line("   ", 80), "Tact needs approval");
        assert_eq!(first_line("abcdef", 3), "abc");
    }

    #[test]
    fn t3_user_request_reads_only_complete_wrappers() {
        let wrapped = "<t3_code_instructions>\n## mode\n</t3_code_instructions>\n\n<user_request>\n$greet hi\n</user_request>";
        assert_eq!(t3_user_request(wrapped), Some("$greet hi"));
        assert_eq!(t3_user_request("plain prompt"), None);
        // A half wrapper must not eat the prompt: only a complete one counts.
        assert_eq!(
            t3_user_request("<t3_code_instructions>\n<user_request>x"),
            None
        );
        assert_eq!(
            t3_user_request("<t3_code_instructions>\nx</t3_code_instructions>"),
            None
        );
    }

    #[test]
    fn a_wrapped_skill_is_still_a_skill() {
        let wrapped = "<t3_code_instructions>\n## mode\n</t3_code_instructions>\n\n<user_request>\n$greet the reader\n</user_request>";
        let body = t3_user_request(wrapped).expect("wrapper body");
        match slash_command(body) {
            SlashCommand::Skill { name, args } => {
                assert_eq!(name, "greet");
                assert_eq!(args, "the reader");
            }
            SlashCommand::Forward(text) => panic!("expected a skill, got text {text:?}"),
            _ => panic!("expected a skill, got a different command"),
        }
        // Ordinary text stays text, and the caller then forwards the whole
        // wrapper so the model still sees the instructions.
        assert!(matches!(
            slash_command(wrapped),
            SlashCommand::Forward(text) if text == wrapped
        ));
    }

    #[test]
    fn goal_create_keeps_the_objective_and_criteria() {
        match slash_command("/goal create Ship desktop -- Windows; Linux and macOS") {
            SlashCommand::Host(UserCommand::CreateGoal {
                title,
                objective,
                criteria,
            }) => {
                assert_eq!(title, "Ship desktop");
                assert_eq!(objective, "Ship desktop");
                assert_eq!(criteria, vec!["Windows", "Linux and macOS"]);
            }
            _ => panic!("expected CreateGoal"),
        }
        assert!(matches!(
            slash_command("/goal refactor the parser"),
            SlashCommand::Host(UserCommand::CreateGoal { objective, .. })
                if objective == "refactor the parser"
        ));
    }

    #[test]
    fn goal_list_and_control_route_to_the_host() {
        assert!(matches!(
            slash_command("/goal list --all"),
            SlashCommand::Host(UserCommand::ListGoals {
                include_archived: true
            })
        ));
        assert!(matches!(
            slash_command("/goal pause goal-1"),
            SlashCommand::Host(UserCommand::PauseGoal { goal_id }) if goal_id == "goal-1"
        ));
        assert!(matches!(
            slash_command("/goal accept goal-1 looks right"),
            SlashCommand::Host(UserCommand::AcceptGoal { goal_id, text })
                if goal_id == "goal-1" && text == "looks right"
        ));
        assert!(matches!(
            slash_command("/goal pause"),
            SlashCommand::Invalid(message) if message.contains("needs a Goal id")
        ));
    }

    /// Every command this adapter advertises must have a handler, because T3
    /// sends a chosen command back as verbatim `/name` prompt text: one with no
    /// handler is forwarded to the model as literal text instead of running.
    ///
    /// `Forward` is that failure mode, so it is what this rejects. A command
    /// whose bare form reports a usage error (`/goal` with no verb) is fine —
    /// it still reached its own handler.
    #[test]
    fn every_advertised_command_is_handled() {
        for command in available_commands(&[]) {
            let schema::AvailableCommand::Command(command) = command else {
                continue;
            };
            // A `$skill` entry is resolved through the skill registry, not
            // `slash_command`, and there are no skills in this fixture.
            if command.name.starts_with('$') {
                continue;
            }
            // T3 inserts the command with its argument, so a name that only
            // matches when it carries one (`/model-select`, `/thought`) is
            // exercised the way the client actually sends it.
            let line = format!("/{} x", command.name);
            assert!(
                !matches!(slash_command(&line), SlashCommand::Forward(_)),
                "`{line}` is advertised but falls through to the model"
            );
        }
    }

    #[test]
    fn try_again_submits_the_protocol_prompt_verbatim() {
        assert!(matches!(
            slash_command("/try-again"),
            SlashCommand::Host(UserCommand::SubmitTask(text))
                if text == tact_protocol::TRY_AGAIN_PROMPT
        ));
    }

    #[test]
    fn compaction_ignores_the_context_t3_appends() {
        assert!(matches!(
            slash_command("/compact-context\nThe user's context says the previous turn failed."),
            SlashCommand::Host(UserCommand::Compact)
        ));
    }

    #[test]
    fn t3_safe_config_command_names_parse() {
        assert!(matches!(
            slash_command("/model-select fake-b"),
            SlashCommand::Model(value) if value == "fake-b"
        ));
        assert!(matches!(
            slash_command("/permission-mode plan"),
            SlashCommand::Permission(value) if value == "plan"
        ));
        // The bare names still work for clients that do not shadow them.
        assert!(matches!(
            slash_command("/model fake-a"),
            SlashCommand::Model(value) if value == "fake-a"
        ));
    }

    #[test]
    fn empty_json_arguments_are_not_a_tool_title() {
        assert!(!has_meaningful_args(""));
        assert!(!has_meaningful_args("  {} "));
        assert!(!has_meaningful_args("[]"));
        assert!(!has_meaningful_args("null"));
        assert!(has_meaningful_args("{\"command\":\"printf ok\"}"));
    }

    #[test]
    fn generic_tool_output_is_plain_text() {
        let update = schema::ToolCallUpdate::new("call").kind(schema::ToolKind::Other);
        let update = finish_tool_update(update, schema::ToolCallStatus::Completed, "No teammates.");
        assert_eq!(
            update.raw_output.value(),
            Some(&serde_json::Value::String("No teammates.".into()))
        );

        let execute = schema::ToolCallUpdate::new("call").kind(schema::ToolKind::Execute);
        let execute =
            finish_tool_update(execute, schema::ToolCallStatus::Completed, "tool-card-ok");
        assert!(execute.raw_output.is_undefined());
    }

    #[test]
    fn terminal_text_does_not_drop_streamed_progress() {
        assert_eq!(
            combined_tool_text("child line\n", "summary"),
            "child line\n\nsummary"
        );
        assert_eq!(
            combined_tool_text("child summary", "summary"),
            "child summary"
        );
        assert_eq!(combined_tool_text("", "summary"), "summary");
    }

    #[test]
    fn file_tools_resolve_workspace_paths() {
        let cwd = Path::new("/workspace");
        let args = r#"{"path":"src/lib.rs","old_text":"old","new_text":"new"}"#;
        let presentation = ToolPresentationInfo::generic("edit_file");
        assert_eq!(
            tool_path("edit_file", args, &presentation, cwd),
            Some(PathBuf::from("/workspace/src/lib.rs"))
        );
        assert_eq!(
            tool_path(
                "read_image",
                r#"{"path":"img/shot.png"}"#,
                &ToolPresentationInfo::generic("read_image"),
                cwd,
            ),
            Some(PathBuf::from("/workspace/img/shot.png"))
        );
        assert_eq!(
            tool_path(
                "bash",
                r#"{"command":"true"}"#,
                &ToolPresentationInfo::generic("bash"),
                cwd,
            ),
            None,
            "a command is not a file path"
        );
    }

    #[test]
    fn a_goal_notice_carries_the_snapshot_beside_the_text() {
        // The text notice is the fallback every client renders; `_meta` is the
        // same snapshot for a client that draws a native panel. Losing either
        // one must not silently drop the other.
        let goal = GoalSnapshot {
            id: "g1".into(),
            title: "Ship the adapter".into(),
            objective: "Land the ACP goal surface".into(),
            status: GoalStatusSnapshot::WaitingPermission,
            phase: GoalPhaseSnapshot::Execution,
            task_total: 3,
            task_completed: 1,
            wait_reason: Some("write_file needs approval".into()),
            archived: false,
            ..GoalSnapshot::default()
        };
        let notice = goal_notice(std::slice::from_ref(&goal));
        assert_eq!(notice.title, "Goals");
        let text = notice.description.expect("the notice must keep its text");
        assert!(
            text.contains("Ship the adapter")
                && text.contains("waiting for permission")
                && text.contains("tasks 1/3")
                && text.contains("write_file needs approval"),
            "the text read-out must survive without _meta: {text}"
        );

        let carried = notice
            .meta
            .as_ref()
            .and_then(|meta| meta.get(GOALS_META_KEY))
            .expect("the structured snapshot must be under the documented key");
        let round_trip: Vec<GoalSnapshot> =
            serde_json::from_value(carried.clone()).expect("the payload is the host's own type");
        assert_eq!(round_trip, vec![goal]);

        // Fields the one-line text cannot carry must survive the round trip,
        // or the structured copy would be no better than the notice body.
        let waiting = &round_trip[0];
        assert_eq!(waiting.objective, "Land the ACP goal surface");
        assert_eq!(waiting.status, GoalStatusSnapshot::WaitingPermission);
        assert_eq!(waiting.phase, GoalPhaseSnapshot::Execution);
    }

    #[test]
    fn an_empty_goal_list_still_names_the_key() {
        // `/goal list` on an empty workspace sends "(no goals)"; a client that
        // reads the key must see an empty list rather than a missing key, so it
        // can clear a panel it drew for an earlier snapshot.
        let notice = goal_notice(&[]);
        assert_eq!(notice.description.as_deref(), Some("(no goals)"));
        assert_eq!(
            notice
                .meta
                .as_ref()
                .and_then(|meta| meta.get(GOALS_META_KEY)),
            Some(&serde_json::json!([]))
        );
    }

    /// A plan the client already shows must not be re-sent, or every reconcile
    /// tick would repaint the todo panel.
    #[test]
    fn an_unchanged_plan_is_not_resent() {
        let current = [("ship it".to_string(), schema::PlanEntryStatus::InProgress)];
        assert!(matches!(
            plan_message(Some(&current), &current),
            PlanMessage::Unchanged
        ));
    }

    /// An emptied task list must *remove* the plan. ACP treats an update as a
    /// full replacement of the plan with that id; without the removal the
    /// client has no way to learn the checklist is over and would keep showing
    /// the last task forever.
    #[test]
    fn an_emptied_plan_is_removed_not_replaced() {
        let current = [("ship it".to_string(), schema::PlanEntryStatus::Completed)];
        assert!(matches!(
            plan_message(Some(&current), &[]),
            PlanMessage::Remove
        ));
    }

    /// A finished checklist is not a live plan: when every task is completed,
    /// the next snapshot is empty so `publish_plan` retires the client plan.
    #[test]
    fn an_all_completed_task_list_retires_the_plan() {
        let tasks = [
            TaskSnapshot {
                id: 1,
                subject: "done".to_string(),
                status: TaskStatusSnapshot::Completed,
                ..TaskSnapshot::default()
            },
            TaskSnapshot {
                id: 2,
                subject: "also done".to_string(),
                status: TaskStatusSnapshot::Completed,
                ..TaskSnapshot::default()
            },
        ];
        let next = plan_entries_for_client(&tasks);
        assert!(next.is_empty());

        let current = [("done".to_string(), schema::PlanEntryStatus::Completed)];
        assert!(matches!(
            plan_message(Some(&current), &next),
            PlanMessage::Remove
        ));
    }

    /// Completed steps stay visible while at least one task is still open; the
    /// plan is only retired once the work is actually finished.
    #[test]
    fn completed_steps_stay_in_an_active_plan() {
        let tasks = [
            TaskSnapshot {
                id: 1,
                subject: "done".to_string(),
                status: TaskStatusSnapshot::Completed,
                ..TaskSnapshot::default()
            },
            TaskSnapshot {
                id: 2,
                subject: "next".to_string(),
                status: TaskStatusSnapshot::Pending,
                ..TaskSnapshot::default()
            },
        ];
        assert_eq!(
            plan_entries_for_client(&tasks),
            vec![
                ("done".to_string(), schema::PlanEntryStatus::Completed),
                ("next".to_string(), schema::PlanEntryStatus::Pending),
            ]
        );
    }

    /// A client that never saw a plan has nothing to remove, so an empty list
    /// stays silent rather than sending a removal for an unknown plan id.
    #[test]
    fn an_empty_plan_with_nothing_published_stays_silent() {
        assert!(matches!(plan_message(None, &[]), PlanMessage::Unchanged));
    }

    #[test]
    fn a_new_plan_is_replaced_wholesale() {
        let next = [("ship it".to_string(), schema::PlanEntryStatus::Pending)];
        assert!(matches!(plan_message(None, &next), PlanMessage::Replace));

        let current = [("ship it".to_string(), schema::PlanEntryStatus::Pending)];
        let next = [("ship it".to_string(), schema::PlanEntryStatus::Completed)];
        assert!(matches!(
            plan_message(Some(&current), &next),
            PlanMessage::Replace
        ));
    }

    /// T3 renders an unrecognised `sessionUpdate` as an "unsupported update"
    /// tool card, so announcing a child session to it would put two junk cards
    /// in the transcript of every subagent. It keeps the plain tool card.
    #[test]
    fn t3_is_not_offered_child_sessions() {
        let t3 = schema::Implementation::new("t3-code", "0.0.0");
        assert!(!client_renders_child_sessions(&t3));
    }

    /// Every other ACP client keeps the full protocol behaviour: ACP requires
    /// clients to ignore updates they do not understand, so a client that does
    /// not know child sessions is not harmed by receiving them.
    #[test]
    fn other_clients_keep_child_sessions() {
        let other = schema::Implementation::new("some-other-client", "1.2.3");
        assert!(client_renders_child_sessions(&other));

        // T3's own probe and test harnesses use their own names; only the real
        // client identifies as `t3-code`, so a probe is not mistaken for it.
        let probe = schema::Implementation::new("t3-code-provider-test", "0.0.0");
        assert!(client_renders_child_sessions(&probe));
    }

    /// Every `CompactionState` the kernel can emit, with the ACP status it
    /// must produce. The table is the contract: a new state on either side
    /// fails to compile rather than silently leaving a card spinning.
    fn compaction_status(state: &tact_agent_api::CompactionState) -> schema::CompactionStatus {
        use tact_agent_api::{CompactionEvent, CompactionKind};
        let mut card = CompactionCard::default();
        let mut minted = 0u64;
        let updates = card.apply(
            &CompactionEvent {
                kind: CompactionKind::Command,
                state: state.clone(),
            },
            || {
                minted += 1;
                schema::CompactionId::new(format!("cmp-{minted}"))
            },
        );
        assert_eq!(updates.len(), 1, "one event, one update: {updates:?}");
        // This walks the states in isolation, so `Started` is the only one that
        // gets its id from the mint; the terminal states see no open card and
        // take the "attached mid-compaction" path. Reusing a `Started` id is
        // covered by `a_compaction_keeps_one_id_for_its_whole_lifecycle`.
        // `status` is a patch field: every state this walks sets it.
        match updates[0].status.clone() {
            MaybeUndefined::Value(status) => status,
            other => panic!("every compaction state sets a status, got {other:?}"),
        }
    }

    #[test]
    fn a_compaction_keeps_one_id_for_its_whole_lifecycle() {
        use tact_agent_api::{CompactionEvent, CompactionKind, CompactionState as S};

        let mut card = CompactionCard::default();
        let mut next = 0u64;
        let mut mint = || {
            next += 1;
            schema::CompactionId::new(format!("cmp-{next}"))
        };

        let started = card.apply(
            &CompactionEvent {
                kind: CompactionKind::Command,
                state: S::Started,
            },
            &mut mint,
        );
        assert_eq!(started.len(), 1);
        assert_eq!(
            started[0].status,
            MaybeUndefined::Value(schema::CompactionStatus::InProgress)
        );

        let completed = card.apply(
            &CompactionEvent {
                kind: CompactionKind::Command,
                state: S::Completed {
                    summary: Some("what changed".into()),
                },
            },
            &mut mint,
        );
        assert_eq!(completed.len(), 1);
        assert_eq!(
            completed[0].compaction_id, started[0].compaction_id,
            "the completion must patch the card the start opened"
        );
        assert_eq!(
            completed[0].status,
            MaybeUndefined::Value(schema::CompactionStatus::Completed)
        );
        // The summary is not a decoration: the client shows it in place of the
        // history it never saw.
        assert!(matches!(
            &completed[0].summary,
            MaybeUndefined::Value(blocks)
                if blocks.len() == 1
        ));
    }

    /// A hook's `systemMessage` must not settle a `/compact` turn.
    ///
    /// `finish_hook_output` turns a hook's `systemMessage` into a plain
    /// `AgentUpdate::Info`, and a `PreCompact`/`PostCompact` hook runs *inside*
    /// the compaction — strictly between `Started` and the terminal state. The
    /// `Info` arm treated every unbracketed line as the command's answer, so
    /// that line settled the turn, `finish_turn` closed the live card through
    /// `close_orphan` as `Failed`, and the kernel's real terminal then had no
    /// open card to patch and minted a second id. One compaction drew two
    /// cards, the first of them red while it was still running.
    #[test]
    fn a_hook_message_mid_compaction_does_not_answer_the_turn() {
        let phase = TurnPhase::Running(TurnOwner::Command);
        // The exact shape a PreCompact hook's `systemMessage` produces.
        let hook_line = AgentUpdate::Info("Checkpointing this session before compaction".into());

        // With a compaction open, the turn is still being answered elsewhere.
        let mut card = CompactionCard::default();
        card.apply(&started_compaction(), || schema::CompactionId::new("cmp-1"));
        assert_eq!(
            command_answer(phase, &hook_line, card.is_open()),
            None,
            "a hook's systemMessage is not `/compact`'s answer"
        );
        // Without one, a plain `Info` is an answer, as before.
        assert_eq!(
            command_answer(phase, &hook_line, false),
            Some(CommandAnswer::Settled)
        );
    }

    /// The terminal still patches the card the start opened, with the hook
    /// message in between.
    ///
    /// This is the end-to-end shape of the bug above: `Started` → hook
    /// `systemMessage` → `Completed` must be one card, not two.
    #[test]
    fn a_hook_message_between_start_and_terminal_keeps_one_card() {
        use tact_agent_api::{CompactionEvent, CompactionKind, CompactionState as S};

        let mut card = CompactionCard::default();
        let mut next = 0u64;
        let mut mint = || {
            next += 1;
            schema::CompactionId::new(format!("cmp-{next}"))
        };
        let started = card.apply(&started_compaction(), &mut mint);
        assert_eq!(
            started[0].status,
            MaybeUndefined::Value(schema::CompactionStatus::InProgress)
        );

        // The hook line arrives; it must not reach `close_orphan`.
        assert_eq!(
            command_answer(
                TurnPhase::Running(TurnOwner::Command),
                &AgentUpdate::Info("Checkpointing this session before compaction".into()),
                card.is_open(),
            ),
            None
        );

        let completed = card.apply(
            &CompactionEvent {
                kind: CompactionKind::Command,
                state: S::Completed {
                    summary: Some("what changed".into()),
                },
            },
            &mut mint,
        );
        assert_eq!(
            completed[0].compaction_id, started[0].compaction_id,
            "the terminal must patch the card the start opened"
        );
        assert_eq!(
            completed[0].status,
            MaybeUndefined::Value(schema::CompactionStatus::Completed)
        );
    }

    /// The production sequence end to end: one card, no early idle.
    ///
    /// This walks the exact updates a `/compact` with a `PreCompact` hook
    /// emits, through the same two calls the actor loop makes
    /// (`command_answer`, then `CompactionCard::apply`), and records what a
    /// client would see. Before the fix the hook line settled the turn, so the
    /// card closed `Failed` while the compaction was still running and the
    /// real terminal opened a second card.
    #[test]
    fn a_hook_message_mid_compaction_draws_one_card_and_settles_once() {
        use tact_agent_api::{CompactionEvent, CompactionKind, CompactionState as S};

        let phase = TurnPhase::Running(TurnOwner::Command);
        let mut card = CompactionCard::default();
        let mut next = 0u64;
        let mut mint = || {
            next += 1;
            schema::CompactionId::new(format!("compaction-{next}"))
        };
        let mut answers: Vec<Option<CommandAnswer>> = Vec::new();
        let mut updates = Vec::new();

        for update in [
            AgentUpdate::Info("[compact]".into()),
            AgentUpdate::Compaction(CompactionEvent {
                kind: CompactionKind::Command,
                state: S::Started,
            }),
            // The hook's `systemMessage`.
            AgentUpdate::Info("Checkpointing this session before compaction".into()),
            AgentUpdate::Info("[compact summary 1/6] request ...".into()),
            AgentUpdate::Compaction(CompactionEvent {
                kind: CompactionKind::Command,
                state: S::Completed {
                    summary: Some("what changed".into()),
                },
            }),
        ] {
            // The loop asks first, then applies — the same order as production.
            answers.push(command_answer(phase, &update, card.is_open()));
            if let AgentUpdate::Compaction(event) = &update {
                updates.extend(card.apply(event, &mut mint));
            }
        }

        // Only the terminal answers the turn.
        assert_eq!(
            answers,
            vec![None, None, None, None, Some(CommandAnswer::Settled)],
            "no non-terminal update may settle a /compact turn"
        );
        // One card, opened in progress and completed — never failed.
        assert_eq!(updates.len(), 2, "{updates:?}");
        assert_eq!(
            updates[0].status,
            MaybeUndefined::Value(schema::CompactionStatus::InProgress)
        );
        assert_eq!(
            updates[1].status,
            MaybeUndefined::Value(schema::CompactionStatus::Completed)
        );
        assert_eq!(
            updates[0].compaction_id, updates[1].compaction_id,
            "one compaction is one card"
        );
        assert!(!card.is_open(), "the terminal must have closed the card");
    }

    /// A torn-down producer still closes its card; a clean end does not.
    ///
    /// The safety net must survive the `EndTurn` exclusion, or a producer that
    /// died mid-compaction would leave the client's card spinning forever.
    /// A failed turn's class decides the stop reason the client sees.
    ///
    /// ACP names `max_tokens` and `refusal` separately and asks an Agent to
    /// use them. Reporting both as `error` is the bug this covers: T3 keys its
    /// explanatory sentence on exactly those two values, so a truncated or
    /// refused turn reached the reader as a bare failure.
    #[test]
    fn error_classes_map_to_their_acp_stop_reasons() {
        assert_eq!(
            error_stop_reason(&AgentErrorKind::Truncated("cut off".into())),
            schema::StopReason::MaxTokens
        );
        assert_eq!(
            error_stop_reason(&AgentErrorKind::Refused("declined".into())),
            schema::StopReason::Refusal
        );
        assert!(
            matches!(
                error_stop_reason(&AgentErrorKind::Other("boom".into())),
                schema::StopReason::Error(_)
            ),
            "an unclassified failure stays a generic error"
        );
    }

    #[test]
    fn only_an_abnormal_end_faults_an_open_card() {
        use tact_agent_api::{CompactionEvent, CompactionKind, CompactionState as S};

        // Abnormal ends: the client is owed a terminal state.
        for stop in [
            schema::StopReason::Cancelled,
            schema::StopReason::Error(schema::ErrorStopReason::new()),
        ] {
            assert!(closes_compaction_card(&stop), "{stop:?} ends abnormally");
            let mut card = CompactionCard::default();
            card.apply(
                &CompactionEvent {
                    kind: CompactionKind::Command,
                    state: S::Started,
                },
                || schema::CompactionId::new("cmp-1"),
            );
            let update = card
                .close_orphan("compaction did not finish before the turn ended")
                .expect("a torn-down producer must close its card");
            assert_eq!(
                update.status,
                MaybeUndefined::Value(schema::CompactionStatus::Failed)
            );
            assert!(!card.is_open());
        }

        // A clean end is not a teardown: faulting here is the bug that painted
        // a red card over a compaction that went on to succeed.
        assert!(!closes_compaction_card(&schema::StopReason::EndTurn));
    }

    fn started_compaction() -> tact_agent_api::CompactionEvent {
        tact_agent_api::CompactionEvent {
            kind: tact_agent_api::CompactionKind::Command,
            state: tact_agent_api::CompactionState::Started,
        }
    }

    #[test]
    fn a_failed_compaction_closes_its_card_with_the_error() {
        use tact_agent_api::{CompactionEvent, CompactionKind, CompactionState as S};

        let mut card = CompactionCard::default();
        let mut next = 0u64;
        let mut mint = || {
            next += 1;
            schema::CompactionId::new(format!("cmp-{next}"))
        };
        let started = card.apply(
            &CompactionEvent {
                kind: CompactionKind::Command,
                state: S::Started,
            },
            &mut mint,
        );
        let failed = card.apply(
            &CompactionEvent {
                kind: CompactionKind::Command,
                state: S::Failed {
                    error: "summarization failed".into(),
                },
            },
            &mut mint,
        );
        assert_eq!(failed[0].compaction_id, started[0].compaction_id);
        assert_eq!(
            failed[0].status,
            MaybeUndefined::Value(schema::CompactionStatus::Failed)
        );
        assert!(matches!(
            &failed[0].error,
            MaybeUndefined::Value(error)
                if error == "summarization failed"
        ));
        // Closed: no later terminal state may re-close it, and a new
        // compaction mints a new id.
        assert!(card.close_orphan("turn ended").is_none());
    }

    #[test]
    fn a_vetoed_compaction_is_reported_as_cancelled_not_failed() {
        use tact_agent_api::{CompactionEvent, CompactionKind, CompactionState as S};

        let mut card = CompactionCard::default();
        let mut next = 0u64;
        let mut mint = || {
            next += 1;
            schema::CompactionId::new(format!("cmp-{next}"))
        };
        card.apply(
            &CompactionEvent {
                kind: CompactionKind::Auto,
                state: S::Started,
            },
            &mut mint,
        );
        let cancelled = card.apply(
            &CompactionEvent {
                kind: CompactionKind::Auto,
                state: S::Cancelled {
                    reason: "PreCompact hook vetoed compaction".into(),
                },
            },
            &mut mint,
        );
        assert_eq!(
            cancelled[0].status,
            MaybeUndefined::Value(schema::CompactionStatus::Cancelled)
        );
        assert!(matches!(
            &cancelled[0].error,
            MaybeUndefined::Value(reason)
                if reason.contains("vetoed")
        ));
    }

    /// A failed `/compact` closes the turn as an error, not as a clean end.
    ///
    /// The card and the turn are two views of one fact, and they used to
    /// disagree: the failed `Compaction` update settled the command turn as
    /// `EndTurn`, which moved the phase to `Idle`, and the `Error` update that
    /// followed was then gated out by `finish_turn`'s `is_running` check. The
    /// client showed a red card beside a turn that had finished normally.
    #[test]
    fn a_failed_compaction_ends_the_turn_with_an_error_stop_reason() {
        use tact_agent_api::CompactionState as S;

        assert_eq!(
            CommandAnswer::for_compaction(&S::Failed {
                error: "summarizer exploded".into()
            })
            .expect("a failed compaction is terminal")
            .stop_reason(),
            schema::StopReason::Error(schema::ErrorStopReason::new()),
            "a real failure must reach the client as one"
        );
    }

    /// The turn-settling rule reads the compaction's own state, not the text.
    ///
    /// The card and the idle are two views of one fact. Deriving the idle from
    /// the `Compaction` update is what makes them agree: no notice text is
    /// consulted, so a producer that words its log line differently cannot
    /// change the outcome.
    #[test]
    fn a_failed_compaction_update_answers_the_turn_as_a_failure() {
        use tact_agent_api::{CompactionEvent, CompactionKind, CompactionState as S};

        let phase = TurnPhase::Running(TurnOwner::Command);
        let failed = AgentUpdate::Compaction(CompactionEvent {
            kind: CompactionKind::Command,
            state: S::Failed {
                error: "summarizer exploded".into(),
            },
        });
        assert_eq!(
            command_answer(phase, &failed, false),
            Some(CommandAnswer::Failed),
            "a failed /compact must close the turn as an error"
        );

        // A successful one is a clean end, and the `Info` line the adapter
        // sends beside it must not be mistaken for the answer first.
        let completed = AgentUpdate::Compaction(CompactionEvent {
            kind: CompactionKind::Command,
            state: S::Completed {
                summary: Some("what changed".into()),
            },
        });
        assert_eq!(
            command_answer(phase, &completed, false),
            Some(CommandAnswer::Settled)
        );
    }

    /// Progress logging is not an answer; the idle must wait for the terminal
    /// state, or a `/compact` turn would end before the compaction did.
    #[test]
    fn a_compaction_progress_line_does_not_answer_the_turn() {
        use tact_agent_api::{CompactionEvent, CompactionKind, CompactionState as S};

        let phase = TurnPhase::Running(TurnOwner::Command);
        let started = AgentUpdate::Compaction(CompactionEvent {
            kind: CompactionKind::Command,
            state: S::Started,
        });
        assert_eq!(
            CommandAnswer::for_compaction(&S::Started),
            None,
            "a running compaction has no answer yet"
        );
        assert_eq!(command_answer(phase, &started, false), None);
        assert_eq!(
            command_answer(phase, &AgentUpdate::Info("[compact] started".into()), false),
            None,
            "the bracketed progress line `/compact` logs is not its answer"
        );
        assert_eq!(
            command_answer(
                phase,
                &AgentUpdate::Info("Nothing to compact".into()),
                false
            ),
            Some(CommandAnswer::Settled),
            "a plain read-out is the answer"
        );
    }

    /// Compaction progress is a diagnostic, not a chat line.
    ///
    /// Every string below is copied from its producer: `[compacting]` from the
    /// host's `/compact` entry, `[compact]`/`[auto compact]`/... from the
    /// kernel's `CompactionStarted`, and the rest from the summarizer. They
    /// must not become `Tact [...]` notices beside the typed card.
    #[test]
    fn compaction_progress_lines_are_not_notices() {
        for line in [
            "[compacting]",
            "[compact]",
            "[compact] started",
            "[auto compact]",
            "[manual compact]",
            "[micro compact]",
            "[native compact]",
            "[transcript saved: /tmp/transcript_1.jsonl]",
            "[compact summary 1/6] request model=m max_tokens=10000",
            "[compact summary 1/6] response stop=end_turn, no usage reported",
            "[compact continue 1/5] summary truncated (continue), next attempt max_tokens=20000",
            "[compact fallback] summary still truncated at stage 1/2; using the best-effort partial summary",
            "[compact retry 1/3] retrying in 1.0s — overloaded",
            "  [compact]",
        ] {
            assert!(
                is_compaction_progress(line),
                "{line:?} is progress and must not become a Notice"
            );
        }
    }

    /// The lines that tell the user what happened still reach the client.
    ///
    /// A client that does not render `CompactionUpdate` has only this text, so
    /// filtering the whole family would trade one noise bug for a silent one.
    #[test]
    fn compaction_terminal_and_warning_lines_stay_notices() {
        for line in [
            "Compaction complete (Command).",
            "Compaction complete.",
            "Nothing to compact: transcript is empty",
            "Compaction cancelled.",
            "[compact post-commit step failed] PostCompact: no such hook",
            "[PreCompact hook vetoed compaction] keep my context",
            "[PostCompact hook blocked] stay out",
            "[max turns] stopped after 3 turn(s)",
            "Cancelled by user",
        ] {
            assert!(
                !is_compaction_progress(line),
                "{line:?} is a read-out or warning and must stay visible"
            );
        }
    }

    /// Micro compaction's `None` summary is a card with no body, not a failure.
    ///
    /// Stubbing old tool results in place is not a summarization, so there is
    /// no prose to invent. The card still opens and closes, because the client
    /// should learn that the context changed.
    #[test]
    fn a_micro_compaction_completes_without_a_body() {
        use tact_agent_api::{CompactionEvent, CompactionKind, CompactionState as S};

        let mut card = CompactionCard::default();
        let started = card.apply(
            &CompactionEvent {
                kind: CompactionKind::Micro,
                state: S::Started,
            },
            || schema::CompactionId::new("cmp-micro"),
        );
        let completed = card.apply(
            &CompactionEvent {
                kind: CompactionKind::Micro,
                state: S::Completed { summary: None },
            },
            || schema::CompactionId::new("unused"),
        );
        assert_eq!(completed[0].compaction_id, started[0].compaction_id);
        assert_eq!(
            completed[0].status,
            MaybeUndefined::Value(schema::CompactionStatus::Completed)
        );
        assert!(matches!(
            &completed[0].summary,
            agent_client_protocol::schema::MaybeUndefined::Undefined
                | agent_client_protocol::schema::MaybeUndefined::Null
        ));
    }

    /// A blank summary is absent, not a present empty body.
    ///
    /// `Some("")` would give the card an empty body the user reads as "nothing
    /// happened". The product compactor rejects an empty summary, so this is
    /// the third-party `ContextPolicy` case — which is exactly why the guard
    /// lives at the boundary rather than in the producer.
    #[test]
    fn a_blank_summary_does_not_put_an_empty_body_on_the_card() {
        use tact_agent_api::{CompactionEvent, CompactionKind};

        for blank in ["", "   ", "\n\t "] {
            let mut card = CompactionCard::default();
            let updates = card.apply(
                &CompactionEvent {
                    kind: CompactionKind::Command,
                    state: tact_agent_api::CompactionState::Completed {
                        summary: Some(blank.to_string()),
                    },
                },
                || schema::CompactionId::new("cmp-blank"),
            );
            assert_eq!(updates.len(), 1);
            assert_eq!(
                updates[0].status,
                MaybeUndefined::Value(schema::CompactionStatus::Completed)
            );
            assert!(
                matches!(
                    &updates[0].summary,
                    agent_client_protocol::schema::MaybeUndefined::Undefined
                        | agent_client_protocol::schema::MaybeUndefined::Null
                ),
                "a blank summary must not become a body: {blank:?}"
            );
        }

        // The counterpart: real prose still reaches the client.
        let mut card = CompactionCard::default();
        let updates = card.apply(
            &CompactionEvent {
                kind: CompactionKind::Command,
                state: tact_agent_api::CompactionState::Completed {
                    summary: Some("what changed".into()),
                },
            },
            || schema::CompactionId::new("cmp-real"),
        );
        assert!(matches!(
            &updates[0].summary,
            MaybeUndefined::Value(blocks) if blocks.len() == 1
        ));
    }

    /// The other three terminal states are clean stops.
    ///
    /// `Cancelled` matters most: the user pressed Esc or a hook vetoed the
    /// compaction, and painting that as an error would call their own action a
    /// crash.
    #[test]
    fn a_cancelled_or_completed_compaction_ends_the_turn_cleanly() {
        use tact_agent_api::CompactionState as S;

        for state in [
            S::Completed { summary: None },
            S::Completed {
                summary: Some("what changed".into()),
            },
            S::Cancelled {
                reason: "PreCompact hook vetoed compaction".into(),
            },
        ] {
            assert_eq!(
                CommandAnswer::for_compaction(&state)
                    .expect("a terminal state answers the turn")
                    .stop_reason(),
                schema::StopReason::EndTurn,
                "{state:?} must not be reported as a failure"
            );
        }
    }

    #[test]
    fn a_terminal_state_without_a_start_still_reaches_the_client() {
        use tact_agent_api::{CompactionEvent, CompactionKind, CompactionState as S};

        // A resumed session can be attached mid-compaction, after the
        // `Started` event was already consumed by another process. Dropping
        // the completion would hide the only evidence the compaction happened.
        let mut card = CompactionCard::default();
        let updates = card.apply(
            &CompactionEvent {
                kind: CompactionKind::Auto,
                state: S::Completed { summary: None },
            },
            || schema::CompactionId::new("cmp-late"),
        );
        assert_eq!(updates.len(), 1);
        assert_eq!(
            updates[0].status,
            MaybeUndefined::Value(schema::CompactionStatus::Completed)
        );
    }

    #[test]
    fn a_second_start_closes_the_orphaned_card() {
        use tact_agent_api::{CompactionEvent, CompactionKind, CompactionState as S};

        // The kernel compacts one at a time, so this cannot happen by design;
        // if it ever does, the client must not keep a card that no event will
        // ever close.
        let mut card = CompactionCard::default();
        let mut next = 0u64;
        let mut mint = || {
            next += 1;
            schema::CompactionId::new(format!("cmp-{next}"))
        };
        card.apply(
            &CompactionEvent {
                kind: CompactionKind::Auto,
                state: S::Started,
            },
            &mut mint,
        );
        let updates = card.apply(
            &CompactionEvent {
                kind: CompactionKind::Micro,
                state: S::Started,
            },
            &mut mint,
        );
        assert_eq!(updates.len(), 2, "orphan closed, new card opened");
        assert_eq!(
            updates[0].status,
            MaybeUndefined::Value(schema::CompactionStatus::Failed)
        );
        assert_eq!(
            updates[1].status,
            MaybeUndefined::Value(schema::CompactionStatus::InProgress)
        );
        assert_ne!(updates[0].compaction_id, updates[1].compaction_id);
    }

    #[test]
    fn every_compaction_state_maps_to_an_acp_status() {
        use tact_agent_api::CompactionState as S;

        assert_eq!(
            compaction_status(&S::Started),
            schema::CompactionStatus::InProgress
        );
        assert_eq!(
            compaction_status(&S::Completed { summary: None }),
            schema::CompactionStatus::Completed
        );
        assert_eq!(
            compaction_status(&S::Failed {
                error: "boom".into()
            }),
            schema::CompactionStatus::Failed
        );
        assert_eq!(
            compaction_status(&S::Cancelled {
                reason: "vetoed".into()
            }),
            schema::CompactionStatus::Cancelled
        );
    }

    #[test]
    fn background_tasks_become_acp_terminals() {
        let tasks = vec![BackgroundTaskSnapshot {
            id: "abc".into(),
            command: "sleep 1".into(),
            status: BackgroundTaskStatusSnapshot::Running,
            started_at: 0,
            finished_at: None,
            output_tail: "partial".into(),
            output_path: None,
        }];
        let work = background_work_for(&tasks);
        assert!(matches!(
            work.as_slice(),
            [schema::BackgroundWork::Terminal(terminal)]
                if terminal.terminal_id.0.as_ref() == "tact-bg-abc"
        ));
    }

    #[test]
    fn output_continuation_delay_grows_and_caps() {
        assert_eq!(output_continuation_delay(1), Duration::from_secs(2));
        assert_eq!(output_continuation_delay(2), Duration::from_secs(4));
        assert_eq!(output_continuation_delay(3), Duration::from_secs(8));
        assert_eq!(output_continuation_delay(99), Duration::from_secs(8));
    }

    #[test]
    fn continuation_kinds_keep_separate_budgets_and_notices() {
        assert_eq!(ContinuationKind::Truncated.max_attempts(), 3);
        assert_eq!(ContinuationKind::EmptyReply.max_attempts(), 2);
        let (title, description) = ContinuationKind::EmptyReply.notice(Duration::from_secs(2), 1);
        assert_eq!(title, "No reply produced");
        assert!(description.contains("produced no answer"));
        assert!(!description.contains("output"));
    }
}
