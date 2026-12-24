//! Unified ACP v2 client host module parameterized by transport.
//!
//! Owns the desktop's entire ACP v2 client protocol — handshake, `HostEvent::Ready`
//! emission, permission and elicitation registries with prompt cleanup, command
//! mapping (`HostSendError::Unsupported` for unmapped Tact console commands), and
//! the [`HostBackend`] adapter — across two concrete transport adapters:
//! - [`AcpTransport::Subprocess`]: spawns `tact-acp` (or any ACP v2 agent) over stdio
//! - [`AcpTransport::InProcess`]: runs `tact_acp::serve` over a loopback `Channel`

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use agent_client_protocol::{
    AcpAgent, AcpAgentConfig, Channel, Client, ConnectTo,
    schema::IndexMap,
    v2::{ConnectionTo, Responder, schema},
};
use async_trait::async_trait;
use tact::ui_responder::{PendingUiRequest, PendingUiRequestKind};
use tact_host::{
    HostCloseError, HostEvent, HostExit, HostExtensionService, HostSendError, HostStartError,
    SessionLockRegistry, TryHostEvent,
};
use tact_protocol::{
    AgentUpdate, PermissionMode, UiRequestOrigin, UiRequestPurpose, UiResponse, UserCommand,
};
use tokio::sync::{mpsc, oneshot};

use crate::{
    DesktopConfig, InitialSession, ProjectRecord,
    acp_bridge::{self, UpdateContext},
    runtime::HostBackend,
};

/// How many events the bridge may buffer before the desktop drains.
const EVENT_CAPACITY: usize = 256;

/// Concrete transport adapter for [`AcpClientHost`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpTransport {
    /// Out-of-process ACP v2 agent over stdio (`AcpAgent`).
    Subprocess,
    /// In-process `tact_acp::serve` over an `agent-client-protocol` loopback `Channel`.
    InProcess,
}

impl AcpTransport {
    const fn label(self) -> &'static str {
        match self {
            Self::Subprocess => "subprocess ACP",
            Self::InProcess => "in-process ACP",
        }
    }
}

struct OpenPermission {
    responder: Responder<schema::RequestPermissionResponse>,
    options: Vec<schema::PermissionOption>,
}

struct OpenElicitation {
    responder: Responder<schema::CreateElicitationResponse>,
    field: String,
    options: Vec<String>,
    multi: bool,
}

#[derive(Default)]
struct PendingGateRegistry {
    next_id: AtomicU64,
    permissions: Mutex<HashMap<u64, OpenPermission>>,
    elicitations: Mutex<HashMap<u64, OpenElicitation>>,
    prompts: Mutex<HashMap<u64, String>>,
}

impl PendingGateRegistry {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            next_id: AtomicU64::new(1),
            permissions: Mutex::new(HashMap::new()),
            elicitations: Mutex::new(HashMap::new()),
            prompts: Mutex::new(HashMap::new()),
        })
    }

    fn allocate_prompt(&self, prompt: String) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.prompts
            .lock()
            .expect("prompts lock")
            .insert(id, prompt);
        id
    }

    fn insert_permission(&self, prompt: String, entry: OpenPermission) -> u64 {
        let id = self.allocate_prompt(prompt);
        self.permissions
            .lock()
            .expect("permissions lock")
            .insert(id, entry);
        id
    }

    fn insert_elicitation(&self, prompt: String, entry: OpenElicitation) -> u64 {
        let id = self.allocate_prompt(prompt);
        self.elicitations
            .lock()
            .expect("elicitations lock")
            .insert(id, entry);
        id
    }

    fn take_elicitation(&self, request_id: u64) -> Option<OpenElicitation> {
        let removed = self
            .elicitations
            .lock()
            .expect("elicitations lock")
            .remove(&request_id);
        if removed.is_some() {
            self.prompts
                .lock()
                .expect("prompts lock")
                .remove(&request_id);
        }
        removed
    }

    fn take_permission(&self, request_id: u64) -> Option<OpenPermission> {
        let removed = self
            .permissions
            .lock()
            .expect("permissions lock")
            .remove(&request_id);
        if removed.is_some() {
            self.prompts
                .lock()
                .expect("prompts lock")
                .remove(&request_id);
        }
        removed
    }

    fn snapshot(&self) -> Vec<PendingUiRequest> {
        let permissions = self.permissions.lock().expect("permissions lock");
        let elicitations = self.elicitations.lock().expect("elicitations lock");
        let prompts = self.prompts.lock().expect("prompts lock");
        let mut pending: Vec<PendingUiRequest> = permissions
            .iter()
            .map(|(request_id, request)| PendingUiRequest {
                request_id: *request_id,
                prompt: prompts.get(request_id).cloned().unwrap_or_default(),
                options: request
                    .options
                    .iter()
                    .map(|option| option.name.clone())
                    .collect(),
                kind: PendingUiRequestKind::Select,
                log_confirm: false,
                from_subagent: false,
                purpose: UiRequestPurpose::Permission,
                origin: UiRequestOrigin::default(),
            })
            .chain(
                elicitations
                    .iter()
                    .map(|(request_id, request)| PendingUiRequest {
                        request_id: *request_id,
                        prompt: prompts.get(request_id).cloned().unwrap_or_default(),
                        options: request.options.clone(),
                        kind: if request.multi {
                            PendingUiRequestKind::MultiSelect
                        } else {
                            PendingUiRequestKind::Select
                        },
                        log_confirm: false,
                        from_subagent: false,
                        purpose: UiRequestPurpose::Other,
                        origin: UiRequestOrigin::default(),
                    }),
            )
            .collect();
        pending.sort_by_key(|request| request.request_id);
        pending
    }
}

/// Transport-parameterized ACP v2 [`HostBackend`].
pub(crate) struct AcpClientHost {
    session_id: String,
    connection: ConnectionTo<agent_client_protocol::Agent>,
    events: mpsc::Receiver<HostEvent>,
    gates: Arc<PendingGateRegistry>,
    extension_host: HostExtensionService,
    supports_steer: bool,
    closed: bool,
}

impl AcpClientHost {
    pub(crate) async fn start(
        transport: AcpTransport,
        config: &DesktopConfig,
        project: &ProjectRecord,
        initial: &InitialSession,
        _lock_registry: Arc<SessionLockRegistry>,
    ) -> Result<Self, HostStartError> {
        match transport {
            AcpTransport::Subprocess => {
                let launch = subprocess_launch_config(config);
                Self::start_with_transport(transport, AcpAgent::new(launch), project, initial).await
            }
            AcpTransport::InProcess => {
                let (client_side, agent_side) = Channel::duplex();
                tokio::spawn(async move {
                    if let Err(error) = tact_acp::serve(agent_side, None).await {
                        tracing::warn!(%error, "in-process ACP agent stopped");
                    }
                });
                Self::start_with_transport(transport, client_side, project, initial).await
            }
        }
    }

    async fn start_with_transport<T>(
        kind: AcpTransport,
        transport: T,
        project: &ProjectRecord,
        initial: &InitialSession,
    ) -> Result<Self, HostStartError>
    where
        T: ConnectTo<Client> + 'static,
    {
        let (event_tx, events) = mpsc::channel(EVENT_CAPACITY);
        let gates = PendingGateRegistry::new();
        let cwd = project.root.clone();
        let resume_id = match initial {
            InitialSession::Resume(id) => Some(id.clone()),
            _ => None,
        };
        let (ready_tx, ready_rx) = oneshot::channel::<
            Result<(ConnectionTo<agent_client_protocol::Agent>, String, bool), String>,
        >();

        let handler_gates = gates.clone();
        let handler_events = event_tx.clone();
        let ready_events = event_tx.clone();
        let label = kind.label();

        tokio::spawn(async move {
            let result = Client
                .v2()
                .name("tact-desktop")
                .on_receive_request(
                    {
                        let gates = handler_gates.clone();
                        let events = handler_events.clone();
                        async move |request: schema::RequestPermissionRequest,
                                    responder: Responder<schema::RequestPermissionResponse>,
                                    _connection: ConnectionTo<agent_client_protocol::Agent>| {
                            let labels: Vec<String> = request
                                .options
                                .iter()
                                .map(|option| option.name.clone())
                                .collect();
                            let request_id = gates.insert_permission(
                                request.title.clone(),
                                OpenPermission {
                                    responder,
                                    options: request.options.clone(),
                                },
                            );
                            let _ = events
                                .send(HostEvent::agent(AgentUpdate::RequestSelect {
                                    request_id,
                                    prompt: request.title,
                                    options: labels,
                                    log_confirm: false,
                                    from_subagent: false,
                                    purpose: UiRequestPurpose::Permission,
                                    origin: UiRequestOrigin::default(),
                                }))
                                .await;
                            Ok(())
                        }
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    {
                        let gates = handler_gates.clone();
                        let events = handler_events.clone();
                        async move |request: schema::CreateElicitationRequest,
                                    responder: Responder<schema::CreateElicitationResponse>,
                                    _connection: ConnectionTo<agent_client_protocol::Agent>| {
                            let Some((field, options, multi)) = elicitation_options(&request)
                            else {
                                let _ = responder.respond(declined_elicitation());
                                return Ok(());
                            };
                            let request_id = gates.insert_elicitation(
                                request.message.clone(),
                                OpenElicitation {
                                    responder,
                                    field,
                                    options: options.clone(),
                                    multi,
                                },
                            );
                            let update = if multi {
                                AgentUpdate::RequestMultiSelect {
                                    request_id,
                                    prompt: request.message,
                                    options,
                                    from_subagent: false,
                                    purpose: UiRequestPurpose::Other,
                                    origin: UiRequestOrigin::default(),
                                }
                            } else {
                                AgentUpdate::RequestSelect {
                                    request_id,
                                    prompt: request.message,
                                    options,
                                    log_confirm: false,
                                    from_subagent: false,
                                    purpose: UiRequestPurpose::Other,
                                    origin: UiRequestOrigin::default(),
                                }
                            };
                            let _ = events.send(HostEvent::agent(update)).await;
                            Ok(())
                        }
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_notification(
                    {
                        let events = handler_events.clone();
                        async move |notification: schema::UpdateSessionNotification,
                                    _connection: ConnectionTo<agent_client_protocol::Agent>| {
                            let context = UpdateContext {
                                session_id: notification.session_id.0.as_ref(),
                                is_child: false,
                                parent_tool_id: None,
                            };
                            for update in
                                acp_bridge::to_agent_updates(&notification.update, &context)
                            {
                                if events.send(HostEvent::agent(update)).await.is_err() {
                                    break;
                                }
                            }
                            Ok(())
                        }
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .connect_with(transport, async move |connection| {
                    let initialize = connection
                        .send_request(
                            schema::InitializeRequest::new(
                                agent_client_protocol::schema::ProtocolVersion::V2,
                                schema::Implementation::new(
                                    "tact-desktop",
                                    env!("CARGO_PKG_VERSION"),
                                ),
                            )
                            .capabilities({
                                let mut meta = schema::Meta::new();
                                meta.insert(
                                    "tact".to_string(),
                                    serde_json::json!({ "steering": true }),
                                );
                                schema::ClientCapabilities::new()
                                    .session(
                                        schema::ClientSessionCapabilities::new()
                                            .prompt_suggestions(
                                                schema::PromptSuggestionsCapabilities::new(),
                                            ),
                                    )
                                    .meta(meta)
                            }),
                        )
                        .block_task()
                        .await?;
                    if initialize.capabilities.session.is_none() {
                        let _ = ready_tx.send(Err(
                            "the ACP agent did not advertise the v2 session capability".to_string(),
                        ));
                        return Ok(());
                    }
                    let opened = match &resume_id {
                        Some(id) => connection
                            .send_request(schema::ResumeSessionRequest::new(
                                schema::SessionId::new(id.clone()),
                                cwd.clone(),
                            ))
                            .block_task()
                            .await
                            .map(|_| schema::SessionId::new(id.clone())),
                        None => connection
                            .send_request(schema::NewSessionRequest::new(cwd.clone()))
                            .block_task()
                            .await
                            .map(|response| response.session_id),
                    };
                    match opened {
                        Ok(session_id) => {
                            let supports_steer = agent_supports_steering(&initialize.capabilities);
                            let _ = ready_tx.send(Ok((
                                connection.clone(),
                                session_id.0.to_string(),
                                supports_steer,
                            )));
                        }
                        Err(error) => {
                            let _ = ready_tx.send(Err(format!("session setup failed: {error}")));
                            return Ok(());
                        }
                    }
                    std::future::pending::<()>().await;
                    Ok(())
                })
                .await;

            if let Err(error) = result {
                tracing::warn!(%error, transport = label, "ACP connection ended");
            }
            let _ = event_tx.send(HostEvent::Disconnected).await;
        });

        let (connection, session_id, supports_steer) = ready_rx
            .await
            .map_err(|_| HostStartError::Bootstrap(format!("{label} agent did not start")))?
            .map_err(HostStartError::Bootstrap)?;

        let extension_host = HostExtensionService::new(
            project.root.clone(),
            tact_host::shared_skill_registry(&project.root)
                .map_err(|error| HostStartError::Config(format!("skill registry: {error}")))?,
            tact_host::extensions::default_plugin_home(),
        );

        let _ = ready_events.send(HostEvent::Ready).await;

        Ok(Self {
            session_id,
            connection,
            events,
            gates,
            extension_host,
            supports_steer,
            closed: false,
        })
    }

    fn spawn_request<Req>(&self, request: Req)
    where
        Req: agent_client_protocol::JsonRpcRequest + Send + 'static,
        Req::Response: Send + 'static,
    {
        let connection = self.connection.clone();
        tokio::spawn(async move {
            if let Err(error) = connection.send_request(request).block_task().await {
                tracing::debug!(%error, "ACP request failed");
            }
        });
    }

    fn answer(&self, response: UiResponse) {
        let request_id = response.request_id();
        if let Some(request) = self.gates.take_elicitation(request_id) {
            let selected: Vec<String> = match &response {
                UiResponse::Select { choice, .. } => choice
                    .and_then(|index| request.options.get(index).cloned())
                    .into_iter()
                    .collect(),
                UiResponse::MultiSelect { choices, .. } => choices
                    .clone()
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|index| request.options.get(index).cloned())
                    .collect(),
            };
            let reply = if selected.is_empty() {
                declined_elicitation()
            } else {
                let value = if request.multi {
                    schema::ElicitationContentValue::StringArray(selected)
                } else {
                    schema::ElicitationContentValue::String(
                        selected.into_iter().next().unwrap_or_default(),
                    )
                };
                schema::CreateElicitationResponse::new(schema::ElicitationAction::Accept(
                    schema::ElicitationAcceptAction::new()
                        .content(IndexMap::from([(request.field, value)])),
                ))
            };
            let _ = request.responder.respond(reply);
            return;
        }
        let UiResponse::Select { choice, .. } = response else {
            return;
        };
        let Some(request) = self.gates.take_permission(request_id) else {
            return;
        };
        let outcome = match choice.and_then(|index| request.options.get(index)) {
            Some(option) => schema::RequestPermissionOutcome::Selected(
                schema::SelectedPermissionOutcome::new(option.option_id.clone()),
            ),
            None => schema::CancelledPermissionOutcome::new().into(),
        };
        let _ = request
            .responder
            .respond(schema::RequestPermissionResponse::new(outcome));
    }
}

fn subprocess_launch_config(config: &DesktopConfig) -> AcpAgentConfig {
    let mut launch = AcpAgentConfig::new(acp_agent_program());
    if let Some(path) = &config.host.config_path {
        launch = launch.arg("--config").arg(path.display().to_string());
    }
    if let Some(provider) = &config.host.provider {
        launch = launch.arg("--provider").arg(provider.clone());
    }
    if let Some(model) = &config.host.model {
        launch = launch.arg("--model").arg(model.clone());
    }
    if let Some(api_key) = &config.host.api_key {
        launch = launch.env("TACT_API_KEY", api_key.clone());
    }
    launch
}

fn acp_agent_program() -> PathBuf {
    if let Some(program) = std::env::var_os("TACT_ACP_BIN") {
        return PathBuf::from(program);
    }
    let name = if cfg!(windows) {
        "tact-acp.exe"
    } else {
        "tact-acp"
    };
    if let Ok(executable) = std::env::current_exe()
        && let Some(directory) = executable.parent()
    {
        let sibling = directory.join(name);
        if sibling.is_file() {
            return sibling;
        }
    }
    PathBuf::from(name)
}

fn elicitation_options(
    request: &schema::CreateElicitationRequest,
) -> Option<(String, Vec<String>, bool)> {
    let schema::ElicitationMode::Form(form) = &request.mode else {
        return None;
    };
    let (field, property) = form.requested_schema.properties.iter().next()?;
    let (values, multi) = match property {
        schema::ElicitationPropertySchema::String(string) => (
            string.enum_values.clone().unwrap_or_else(|| {
                string
                    .one_of
                    .clone()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|option| option.value)
                    .collect()
            }),
            false,
        ),
        schema::ElicitationPropertySchema::Array(array) => {
            let values = match &array.items {
                schema::MultiSelectItems::String(items) => items.values.clone(),
                schema::MultiSelectItems::Titled(items) => items
                    .options
                    .iter()
                    .map(|option| option.value.clone())
                    .collect(),
                _ => Vec::new(),
            };
            (values, true)
        }
        _ => return None,
    };
    (!values.is_empty()).then_some((field.clone(), values, multi))
}

fn declined_elicitation() -> schema::CreateElicitationResponse {
    schema::CreateElicitationResponse::new(schema::ElicitationAction::Decline)
}

fn permission_mode_value(mode: PermissionMode) -> String {
    mode.as_str().to_string()
}

fn agent_supports_steering(capabilities: &schema::AgentCapabilities) -> bool {
    capabilities
        .meta
        .as_ref()
        .and_then(|meta| meta.get("tact"))
        .and_then(|tact| tact.get("steering"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

#[async_trait]
impl HostBackend for AcpClientHost {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    async fn next_event(&mut self) -> Option<HostEvent> {
        self.events.recv().await
    }

    fn try_next_event(&mut self) -> TryHostEvent {
        match self.events.try_recv() {
            Ok(event) => TryHostEvent::Available(event),
            Err(mpsc::error::TryRecvError::Empty) => TryHostEvent::Empty,
            Err(mpsc::error::TryRecvError::Disconnected) => TryHostEvent::Disconnected,
        }
    }

    fn send(&self, command: UserCommand) -> Result<(), HostSendError> {
        if self.closed {
            return Err(HostSendError::Closed);
        }
        match command {
            UserCommand::SubmitTask(text) => {
                self.spawn_request(schema::PromptRequest::new(
                    schema::SessionId::new(self.session_id.clone()),
                    vec![schema::ContentBlock::Text(schema::TextContent::new(text))],
                ));
                Ok(())
            }
            UserCommand::SteerTask(text) => {
                if !self.supports_steer {
                    return Err(HostSendError::Unsupported("steer-task"));
                }
                let mut meta = schema::Meta::new();
                meta.insert("tact".to_string(), serde_json::json!({ "steer": true }));
                self.spawn_request(
                    schema::PromptRequest::new(
                        schema::SessionId::new(self.session_id.clone()),
                        vec![schema::ContentBlock::Text(schema::TextContent::new(text))],
                    )
                    .meta(meta),
                );
                Ok(())
            }
            UserCommand::Cancel => self
                .connection
                .send_notification(schema::CancelSessionNotification::new(
                    schema::SessionId::new(self.session_id.clone()),
                ))
                .map_err(|_| HostSendError::Disconnected),
            UserCommand::SetPermissionMode(mode) => {
                self.spawn_request(schema::SetSessionConfigOptionRequest::new(
                    schema::SessionId::new(self.session_id.clone()),
                    schema::SessionConfigId::new("permission_mode"),
                    schema::SessionConfigOptionValue::Id {
                        value: schema::SessionConfigValueId::new(permission_mode_value(mode)),
                    },
                ));
                Ok(())
            }
            UserCommand::SetModel(model) => {
                self.spawn_request(schema::SetSessionConfigOptionRequest::new(
                    schema::SessionId::new(self.session_id.clone()),
                    schema::SessionConfigId::new("model"),
                    schema::SessionConfigOptionValue::Id {
                        value: schema::SessionConfigValueId::new(model),
                    },
                ));
                Ok(())
            }
            UserCommand::UiResponse(response) => {
                self.answer(response);
                Ok(())
            }
            other => {
                tracing::debug!(
                    ?other,
                    command = other.name(),
                    "no ACP mapping for this command"
                );
                Err(HostSendError::Unsupported(other.name()))
            }
        }
    }

    fn pending_requests(&self) -> Vec<PendingUiRequest> {
        self.gates.snapshot()
    }

    fn supports_steer(&self) -> bool {
        self.supports_steer
    }

    fn extension_host(&self) -> HostExtensionService {
        self.extension_host.clone()
    }

    async fn close(&mut self) -> Result<HostExit, HostCloseError> {
        self.closed = true;
        let _ = self
            .connection
            .send_request(schema::CloseSessionRequest::new(schema::SessionId::new(
                self.session_id.clone(),
            )))
            .block_task()
            .await;
        Ok(HostExit {
            session_id: self.session_id.clone(),
            cancelled: false,
        })
    }
}

/// Start an ACP-backed host over `transport` and return its session id.
pub async fn session_id_for_test(
    transport: AcpTransport,
    config: &DesktopConfig,
    project_root: &std::path::Path,
) -> Result<String, String> {
    let mut registry = crate::project::ProjectRegistry::open(&config.app_data_dir)
        .map_err(|error| error.to_string())?;
    let record = registry
        .register(project_root)
        .map_err(|error| error.to_string())?;
    let host = AcpClientHost::start(
        transport,
        config,
        &record,
        &InitialSession::New,
        crate::session_lock::registry(),
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(host.session_id().to_string())
}

/// Whether a real ACP agent advertises active steering to the desktop host.
pub async fn supports_steer_for_test(
    transport: AcpTransport,
    config: &DesktopConfig,
    project_root: &std::path::Path,
) -> Result<bool, String> {
    let mut registry = crate::project::ProjectRegistry::open(&config.app_data_dir)
        .map_err(|error| error.to_string())?;
    let record = registry
        .register(project_root)
        .map_err(|error| error.to_string())?;
    let host = AcpClientHost::start(
        transport,
        config,
        &record,
        &InitialSession::New,
        crate::session_lock::registry(),
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(host.supports_steer())
}

/// Run one prompt through an ACP-backed host over `transport` and return the
/// reduced assistant transcript text.
pub async fn transcript_after_prompt(
    transport: AcpTransport,
    config: &DesktopConfig,
    project_root: &std::path::Path,
    prompt: &str,
) -> Result<String, String> {
    use crate::transcript::RowBody;

    let mut registry = crate::project::ProjectRegistry::open(&config.app_data_dir)
        .map_err(|error| error.to_string())?;
    let record = registry
        .register(project_root)
        .map_err(|error| error.to_string())?;
    let mut host = AcpClientHost::start(
        transport,
        config,
        &record,
        &InitialSession::New,
        crate::session_lock::registry(),
    )
    .await
    .map_err(|error| error.to_string())?;
    host.send(UserCommand::SubmitTask(prompt.to_string()))
        .map_err(|error| error.to_string())?;

    let mut reducer = crate::transcript::TranscriptReducer::new();
    let context = crate::transcript::ReduceContext {
        session_epoch: crate::transcript::SessionEpoch(0),
        show_hook_output: false,
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(45);
    let mut saw_idle = false;
    let mut saw_ready = false;
    while !saw_idle {
        let Some(remaining) = deadline.checked_duration_since(tokio::time::Instant::now()) else {
            return Err("the turn did not reach an idle boundary".to_string());
        };
        let Ok(Some(event)) = tokio::time::timeout(remaining, host.next_event()).await else {
            return Err("the turn did not reach an idle boundary".to_string());
        };
        let update = match event {
            HostEvent::Ready => {
                saw_ready = true;
                continue;
            }
            HostEvent::Agent(update) => update,
            _ => continue,
        };
        saw_idle = matches!(*update, AgentUpdate::RunFinished { .. });
        reducer.apply_batch([*update], &context);
    }
    if !saw_ready {
        return Err(format!(
            "the {} host never reported Ready",
            transport.label()
        ));
    }

    let view = reducer.view();
    let mut text = String::new();
    for row in view.iter() {
        if let RowBody::Assistant(assistant) = &row.body {
            text.push_str(&assistant.markdown);
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steering_capability_requires_the_tact_meta_flag() {
        assert!(!agent_supports_steering(&schema::AgentCapabilities::new()));

        let mut meta = schema::Meta::new();
        meta.insert("tact".into(), serde_json::json!({ "steering": true }));
        assert!(agent_supports_steering(
            &schema::AgentCapabilities::new().meta(meta)
        ));

        let mut disabled = schema::Meta::new();
        disabled.insert("tact".into(), serde_json::json!({ "steering": false }));
        assert!(!agent_supports_steering(
            &schema::AgentCapabilities::new().meta(disabled)
        ));
    }

    #[test]
    fn gate_registry_allocates_monotonic_ids_and_cleans_up_prompts_on_take() {
        let registry = PendingGateRegistry::new();
        let first = registry.allocate_prompt("first".into());
        let second = registry.allocate_prompt("second".into());
        assert_eq!((first, second), (1, 2));
        assert_eq!(registry.prompts.lock().unwrap().len(), 2);

        // Removing a non-existent entry leaves prompts untouched.
        assert!(registry.take_permission(first).is_none());
        assert_eq!(registry.prompts.lock().unwrap().len(), 2);
    }
}
