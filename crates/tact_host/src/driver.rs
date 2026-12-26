//! Non-blocking host command scheduler: routes `UserCommand`s to shared host
//! authorities or queues exclusive `&mut Agent` work behind the active turn.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, RwLock, atomic::AtomicBool},
};

use tact::{
    Agent, AgentMessage,
    background::SharedBackgroundManager,
    goal::SharedGoalManager,
    stats::SessionStats,
    subagent::SharedSubagentManager,
    task::{SharedTaskManager, emit_session_tasks_changed},
    ui_responder::UiResponder,
    utils::RwLockExt,
};
use tact_protocol::{
    AccountUpdate, AgentErrorKind, AgentUpdate, TasksChangeReason, UpdateSink, UserCommand,
};
use tokio::{
    sync::mpsc::{UnboundedReceiver, UnboundedSender},
    task::JoinHandle,
};

pub(crate) use crate::goal_coordinator::emit_goals_changed;
#[cfg(test)]
use crate::goal_coordinator::{
    answer_goal, goal_awaiting_answer, goal_event, goal_limits, goal_snapshots,
    implicit_steer_target, list_goals, reconcile_goal_runs, unique_goal_matching,
};
use crate::{
    account,
    goal_coordinator::{
        self, GOAL_RECONCILE_INTERVAL, GoalStopHost, GoalStopKind, accept_goal, create_goal,
        recover_interrupted_goals, request_goal_stop, resume_goal, set_goal_archived, show_goal,
        spawn_goal_reconcile, steer_goal,
    },
    goal_runner::GoalLimits,
    surface::query_surface,
    turn_runner::run_user_turn,
    user_message::build_user_message,
};

/// Shared, thread-safe authorities cloned out of `Agent` so immediate commands
/// (`UiResponse`, `Cancel`, `SetPermissionMode`, `QueryStats`, `/background`,
/// Goal inspection/steering/pause/cancel) never wait on an in-flight turn.
#[derive(Clone)]
struct SharedHostHandles {
    cancel_flag: Arc<tact::CancelController>,
    events: UpdateSink,
    stats: Arc<RwLock<SessionStats>>,
    steer_inputs: Arc<std::sync::Mutex<VecDeque<AgentMessage>>>,
    ui_responder: UiResponder,
    subagent_manager: SharedSubagentManager,
    background_manager: SharedBackgroundManager,
    background_session_id: Option<String>,
    goal_manager: SharedGoalManager,
    task_manager: SharedTaskManager,
    permissions: tact::permission::PermissionAuthority,
    limits: GoalLimits,
}

impl SharedHostHandles {
    fn from_agent(agent: &Agent) -> Self {
        Self {
            cancel_flag: agent.cancel_handle(),
            events: agent.events().clone(),
            stats: agent.stats(),
            steer_inputs: agent.pending_steer_inputs(),
            ui_responder: agent.tool_context.ui_responder.clone(),
            subagent_manager: agent.tool_context.subagent_manager.clone(),
            background_manager: agent.tool_context.background_manager.clone(),
            background_session_id: agent.session_id().map(str::to_string),
            goal_manager: agent.tool_context.goal_manager.clone(),
            task_manager: agent.tool_context.task_manager.clone(),
            permissions: agent.permission_handle(),
            limits: goal_coordinator::goal_limits(),
        }
    }

    /// Try to service `cmd` without touching `&mut Agent`.
    ///
    /// `local_active_goal` is `Some(active_goal_id.as_deref())` when this host
    /// currently has an active Goal activation in flight, or `None` otherwise.
    async fn try_handle_immediate(
        &self,
        cmd: UserCommand,
        local_active_goal: Option<Option<&str>>,
    ) -> Result<(), UserCommand> {
        match cmd {
            UserCommand::UiResponse(response) => {
                let request_id = response.request_id();
                if !self.ui_responder.respond(response) {
                    self.events
                        .send(AgentUpdate::UiResponseRejected { request_id });
                }
                Ok(())
            }
            UserCommand::Cancel => {
                self.cancel_flag.cancel();
                self.events.send(AgentUpdate::Info("Cancelling...".into()));
                Ok(())
            }
            UserCommand::SteerTask(text) => {
                const MAX_PENDING_STEERS: usize = 16;
                // Match a normal user turn: `@path` / image references become
                // the same blocks `run_user_turn` builds before the kernel
                // sees the prompt.
                let message = build_user_message(&text, Path::new("")).await;
                let message = tact_llm::neutral::agent_message(&message);
                let mut queue = self
                    .steer_inputs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if queue.len() >= MAX_PENDING_STEERS {
                    return Err(UserCommand::SteerTask(text));
                }
                queue.push_back(message);
                Ok(())
            }
            UserCommand::SetPermissionMode(mode) => {
                self.permissions.set_mode(mode);
                Ok(())
            }
            UserCommand::CancelSubagent { child_id } => {
                if self.subagent_manager.request_cancel(&child_id) {
                    let _ = self.subagent_manager.cancel(&child_id, None).await;
                    tact::subagent::emit_subagents_changed(&self.events, &self.subagent_manager)
                        .await;
                    self.events.send(AgentUpdate::Info(format!(
                        "Cancelling subagent {child_id}..."
                    )));
                } else {
                    self.events.send(AgentUpdate::Info(format!(
                        "No running subagent {child_id} to cancel"
                    )));
                }
                Ok(())
            }
            UserCommand::QueryStats => {
                let stats_text = self.stats.read_recover().summary();
                self.events.send(AgentUpdate::PopupMarkdown {
                    title: "Session Statistics".to_string(),
                    source: stats_text,
                });
                Ok(())
            }
            UserCommand::QueryBackground(task_id) => {
                query_background(
                    &self.background_manager,
                    self.background_session_id.as_deref(),
                    task_id,
                    &self.events,
                )
                .await;
                Ok(())
            }
            UserCommand::SyncBackgroundTasks => {
                if let Ok(tasks) = self
                    .background_manager
                    .snapshot(self.background_session_id.as_deref())
                    .await
                {
                    self.events
                        .send(AgentUpdate::BackgroundTasksChanged { tasks });
                }
                Ok(())
            }
            UserCommand::CancelBackgroundTask { task_id } => {
                if self.background_manager.cancel(&task_id) {
                    self.events.send(AgentUpdate::Info(format!(
                        "Cancelling background task {task_id}..."
                    )));
                } else {
                    self.events.send(AgentUpdate::Info(format!(
                        "No running background task {task_id}"
                    )));
                }
                Ok(())
            }
            UserCommand::ListGoals { include_archived } => {
                goal_coordinator::list_goals(
                    &self.goal_manager,
                    &self.task_manager,
                    self.limits,
                    &self.events,
                    include_archived,
                )
                .await;
                Ok(())
            }
            UserCommand::SetGoalArchived { goal_id, archived } => {
                set_goal_archived(
                    &self.goal_manager,
                    &self.task_manager,
                    self.limits,
                    &self.events,
                    &goal_id,
                    archived,
                )
                .await;
                Ok(())
            }
            UserCommand::ShowGoal { goal_id } => {
                show_goal(
                    &self.goal_manager,
                    &self.task_manager,
                    self.limits,
                    &goal_id,
                    &self.events,
                )
                .await;
                Ok(())
            }
            UserCommand::SteerGoal { goal_id, text } => {
                steer_goal(
                    &self.goal_manager,
                    &self.task_manager,
                    &self.events,
                    goal_id.as_deref(),
                    &text,
                )
                .await;
                Ok(())
            }
            UserCommand::PauseGoal { goal_id } => {
                let interrupt_local = local_active_goal.is_some_and(|active_id| {
                    active_id.is_none() || active_id == Some(goal_id.as_str())
                });
                request_goal_stop(
                    &GoalStopHost {
                        goal_manager: &self.goal_manager,
                        task_manager: &self.task_manager,
                        limits: self.limits,
                        events: &self.events,
                        cancel_flag: &self.cancel_flag,
                    },
                    &goal_id,
                    interrupt_local,
                    GoalStopKind::Pause,
                )
                .await;
                Ok(())
            }
            UserCommand::CancelGoal { goal_id } => {
                let interrupt_local = local_active_goal.is_some_and(|active_id| {
                    active_id.is_none() || active_id == Some(goal_id.as_str())
                });
                request_goal_stop(
                    &GoalStopHost {
                        goal_manager: &self.goal_manager,
                        task_manager: &self.task_manager,
                        limits: self.limits,
                        events: &self.events,
                        cancel_flag: &self.cancel_flag,
                    },
                    &goal_id,
                    interrupt_local,
                    GoalStopKind::Cancel,
                )
                .await;
                Ok(())
            }
            other => Err(other),
        }
    }
}

/// Non-blocking host command scheduler.
///
/// Serves immediate commands (`UiResponse`, `Cancel`, `SetPermissionMode`,
/// `QueryStats`, Goal stop/steer/read commands) concurrently with an active
/// turn, while queueing exclusive `&mut Agent` commands (`SetModel`,
/// `SetThinkingBudget`, `SetReasoningEffort`, `SubmitTask`, `Compact`, Goal
/// activations) FIFO until the in-flight task hands `Agent` back.
struct CommandScheduler {
    handles: SharedHostHandles,
    image_work_dir: PathBuf,
    account_tx: Option<UnboundedSender<AccountUpdate>>,
    agent: Option<Agent>,
    active: Option<JoinHandle<Agent>>,
    active_goal_run: bool,
    active_goal_id: Option<String>,
    pending_subagent_wakeup: bool,
    pending_exclusive: VecDeque<UserCommand>,
}

impl CommandScheduler {
    fn new(
        agent: Agent,
        image_work_dir: PathBuf,
        account_tx: Option<UnboundedSender<AccountUpdate>>,
    ) -> Self {
        let handles = SharedHostHandles::from_agent(&agent);
        Self {
            handles,
            image_work_dir,
            account_tx,
            agent: Some(agent),
            active: None,
            active_goal_run: false,
            active_goal_id: None,
            pending_subagent_wakeup: false,
            pending_exclusive: VecDeque::new(),
        }
    }

    fn local_active_goal(&self) -> Option<Option<&str>> {
        self.active_goal_run
            .then_some(self.active_goal_id.as_deref())
    }

    async fn accept(&mut self, cmd: UserCommand) {
        let cmd = match cmd {
            UserCommand::SteerTask(text) if self.active.is_none() => {
                self.pending_exclusive
                    .push_back(UserCommand::SubmitTask(text));
                self.drain_ready_exclusive().await;
                return;
            }
            other => other,
        };
        let cmd = match self
            .handles
            .try_handle_immediate(cmd, self.local_active_goal())
            .await
        {
            Ok(()) => return,
            Err(cmd) => cmd,
        };

        if matches!(cmd, UserCommand::SubagentFinishedNotification { .. }) {
            if self.active.is_none() && self.pending_exclusive.is_empty() {
                self.spawn_wakeup_if_needed();
            } else {
                self.pending_subagent_wakeup = true;
            }
            return;
        }

        self.pending_exclusive.push_back(cmd);
        self.drain_ready_exclusive().await;
    }

    async fn on_active_finished(&mut self, finished_agent: Agent) {
        let leftover_steers = {
            let queue = finished_agent.pending_steer_inputs();
            let mut queue = queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queue.drain(..).collect::<Vec<_>>()
        };
        self.agent = Some(finished_agent);
        self.active = None;
        self.active_goal_run = false;
        self.active_goal_id = None;

        if !leftover_steers.is_empty() {
            let text = leftover_steers
                .iter()
                .map(AgentMessage::text_content)
                .collect::<Vec<_>>()
                .join("\n\n");
            // Leftover steers were meant for the turn that just ended; run
            // them before any newer follow-ups already queued during it.
            self.pending_exclusive
                .push_front(UserCommand::SubmitTask(text));
        }

        self.drain_ready_exclusive().await;

        if self.active.is_none() && self.pending_subagent_wakeup {
            self.pending_subagent_wakeup = false;
            self.spawn_wakeup_if_needed();
        }
    }

    async fn drain_ready_exclusive(&mut self) {
        while self.active.is_none() {
            let Some(cmd) = self.pending_exclusive.pop_front() else {
                break;
            };
            self.dispatch_exclusive(cmd).await;
        }
    }

    async fn dispatch_exclusive(&mut self, cmd: UserCommand) {
        match cmd {
            UserCommand::SubmitTask(task) | UserCommand::SteerTask(task) => {
                let answer_for = if task.contains('@') || task.contains("![") {
                    None
                } else {
                    goal_coordinator::goal_awaiting_answer(&self.handles.goal_manager).await
                };
                self.pending_subagent_wakeup = false;
                let work_dir = self.image_work_dir.clone();
                let mut task_agent = self.agent.take().expect("agent available for submit");
                if let Some(goal_id) = answer_for {
                    self.active_goal_run = true;
                    self.active_goal_id = Some(goal_id.clone());
                    self.active = Some(tokio::spawn(async move {
                        goal_coordinator::answer_goal(&mut task_agent, &goal_id, &task).await;
                        task_agent.emit_update(AgentUpdate::TaskIdle);
                        task_agent
                    }));
                } else {
                    self.active_goal_run = false;
                    self.active_goal_id = None;
                    // Reset cancel flag before scheduling so an immediate Cancel
                    // after SubmitTask is never wiped by a late begin_user_turn.
                    task_agent.begin_user_turn();
                    self.active = Some(tokio::spawn(async move {
                        let _ = run_user_turn(&mut task_agent, &task, &work_dir, false).await;
                        task_agent
                    }));
                }
            }
            UserCommand::CreateGoal {
                title,
                objective,
                criteria,
            } => {
                let mut task_agent = self
                    .agent
                    .take()
                    .expect("agent available for goal creation");
                self.active_goal_run = true;
                self.active_goal_id = None;
                self.active = Some(tokio::spawn(async move {
                    if let Some(goal_id) =
                        create_goal(&mut task_agent, title, objective, criteria).await
                    {
                        resume_goal(&mut task_agent, &goal_id).await;
                    }
                    task_agent.emit_update(AgentUpdate::TaskIdle);
                    task_agent
                }));
            }
            UserCommand::ResumeGoal { goal_id } => {
                let mut task_agent = self.agent.take().expect("agent available for goal resume");
                self.active_goal_run = true;
                self.active_goal_id = Some(goal_id.clone());
                self.active = Some(tokio::spawn(async move {
                    resume_goal(&mut task_agent, &goal_id).await;
                    task_agent.emit_update(AgentUpdate::TaskIdle);
                    task_agent
                }));
            }
            UserCommand::AcceptGoal { goal_id, text } => {
                let mut task_agent = self
                    .agent
                    .take()
                    .expect("agent available for goal acceptance");
                self.active_goal_run = true;
                self.active_goal_id = Some(goal_id.clone());
                self.active = Some(tokio::spawn(async move {
                    accept_goal(&mut task_agent, &goal_id, &text).await;
                    task_agent.emit_update(AgentUpdate::TaskIdle);
                    task_agent
                }));
            }
            UserCommand::Compact => {
                let mut task_agent = self.agent.take().expect("agent available for compact");
                self.active_goal_run = false;
                self.active_goal_id = None;
                task_agent.begin_user_turn();
                self.active = Some(tokio::spawn(async move {
                    run_compact_command(&mut task_agent).await;
                    task_agent
                }));
            }
            UserCommand::McpAuth { server } => {
                let mut task_agent = self.agent.take().expect("agent available for mcp auth");
                self.active_goal_run = false;
                self.active_goal_id = None;
                self.active = Some(tokio::spawn(async move {
                    run_mcp_auth_command(&mut task_agent, &server).await;
                    task_agent
                }));
            }
            UserCommand::RunMcpPrompt {
                server,
                name,
                arguments,
            } => {
                let work_dir = self.image_work_dir.clone();
                let mut task_agent = self.agent.take().expect("agent available for mcp prompt");
                self.active_goal_run = false;
                self.active_goal_id = None;
                task_agent.begin_user_turn();
                self.active = Some(tokio::spawn(async move {
                    match render_mcp_prompt(&task_agent, &server, &name, arguments).await {
                        Ok(messages) => {
                            let _ =
                                run_user_turn(&mut task_agent, &messages, &work_dir, false).await;
                        }
                        Err(message) => {
                            task_agent
                                .emit_update(AgentUpdate::Error(AgentErrorKind::Other(message)));
                        }
                    }
                    task_agent
                }));
            }
            other => {
                self.active_goal_run = false;
                self.active_goal_id = None;
                if let Some(agent) = self.agent.as_mut() {
                    execute_sync_exclusive(
                        agent,
                        other,
                        &self.image_work_dir,
                        self.account_tx.as_ref(),
                    )
                    .await;
                }
            }
        }
    }

    fn spawn_wakeup_if_needed(&mut self) {
        if self.active.is_some() {
            return;
        }
        if !self
            .agent
            .as_ref()
            .is_some_and(Agent::has_pending_subagent_results)
        {
            return;
        }
        let Some(mut task_agent) = self.agent.take() else {
            return;
        };
        let work_dir = self.image_work_dir.clone();
        self.active_goal_run = false;
        self.active_goal_id = None;
        task_agent.begin_user_turn();
        self.active = Some(tokio::spawn(async move {
            let prompt = "A background subagent finished. Review its result below \
                          (or call check_subagent if none is shown).";
            let _ = run_user_turn(&mut task_agent, prompt, &work_dir, false).await;
            task_agent
        }));
    }

    async fn finish_and_teardown(mut self) -> Agent {
        self.handles.ui_responder.shutdown();

        while self.active.is_some() || !self.pending_exclusive.is_empty() {
            if let Some(handle) = self.active.take() {
                let finished = handle.await.expect("final task join panicked");
                self.on_active_finished(finished).await;
            } else {
                self.drain_ready_exclusive().await;
            }
        }

        if self.handles.subagent_manager.cancel_all_and_persist().await > 0 {
            self.handles.events.send(AgentUpdate::Info(
                "Cancelling background subagents (parent exiting)...".into(),
            ));
        }

        let mut agent = self
            .agent
            .expect("agent should be available after command loop");
        let _ = agent.dispatch_session_end_hooks().await;
        agent.shutdown_mcp().await;
        agent
    }
}

/// Process `UserCommand`s until the channel closes, then shut down MCP.
pub async fn run_command_loop(
    agent: Agent,
    user_cmd_rx: UnboundedReceiver<UserCommand>,
    image_work_dir: impl AsRef<Path>,
) -> Agent {
    run_command_loop_with_account(agent, user_cmd_rx, image_work_dir, None).await
}

/// Process `UserCommand`s with an optional account-update channel.
pub async fn run_command_loop_with_account(
    agent: Agent,
    mut user_cmd_rx: UnboundedReceiver<UserCommand>,
    image_work_dir: impl AsRef<Path>,
    account_tx: Option<UnboundedSender<AccountUpdate>>,
) -> Agent {
    let image_work_dir = image_work_dir.as_ref().to_path_buf();

    recover_interrupted_goals(&agent).await;

    let mut goal_reconcile = tokio::time::interval(GOAL_RECONCILE_INTERVAL);
    goal_reconcile.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    goal_reconcile.tick().await;

    let mut scheduler = CommandScheduler::new(agent, image_work_dir, account_tx);

    emit_goals_changed(
        &scheduler.handles.goal_manager,
        &scheduler.handles.task_manager,
        scheduler.handles.limits,
        &scheduler.handles.events,
    )
    .await;
    publish_session_tasks(
        &scheduler.handles.task_manager,
        scheduler.handles.background_session_id.as_deref(),
        &scheduler.handles.events,
    )
    .await;

    let reconcile_failure_reported = Arc::new(AtomicBool::new(false));

    loop {
        if scheduler.active.is_some() {
            tokio::select! {
                result = scheduler.active.as_mut().expect("active task") => {
                    let finished = result.expect("active task join panicked");
                    scheduler.on_active_finished(finished).await;
                }
                _ = goal_reconcile.tick() => {
                    spawn_goal_reconcile(
                        &scheduler.handles.goal_manager,
                        &scheduler.handles.task_manager,
                        scheduler.handles.limits,
                        &scheduler.handles.events,
                        scheduler.handles.background_session_id.clone(),
                        reconcile_failure_reported.clone(),
                    );
                }
                cmd = user_cmd_rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    scheduler.accept(cmd).await;
                }
            }
        } else {
            tokio::select! {
                _ = goal_reconcile.tick() => {
                    spawn_goal_reconcile(
                        &scheduler.handles.goal_manager,
                        &scheduler.handles.task_manager,
                        scheduler.handles.limits,
                        &scheduler.handles.events,
                        scheduler.handles.background_session_id.clone(),
                        reconcile_failure_reported.clone(),
                    );
                }
                cmd = user_cmd_rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    scheduler.accept(cmd).await;
                }
            }
        }
    }

    scheduler.finish_and_teardown().await
}

/// Handle a single user command directly against `&mut Agent`.
pub async fn handle_user_command(agent: &mut Agent, cmd: UserCommand, image_work_dir: &Path) {
    handle_user_command_with_account(agent, cmd, image_work_dir, None, true).await;
}

/// There is no active turn on this direct path, so a steer is just the next
/// user turn. Sending it through `try_handle_immediate` would leave it in the
/// agent's steer inbox and return `Ok(())`, stranding the message until some
/// later turn (or process exit).
fn steer_as_turn_command(cmd: UserCommand) -> UserCommand {
    match cmd {
        UserCommand::SteerTask(text) => UserCommand::SubmitTask(text),
        other => other,
    }
}

async fn handle_user_command_with_account(
    agent: &mut Agent,
    cmd: UserCommand,
    image_work_dir: &Path,
    account_tx: Option<&UnboundedSender<AccountUpdate>>,
    begin_turn: bool,
) {
    let cmd = steer_as_turn_command(cmd);
    let handles = SharedHostHandles::from_agent(agent);
    let cmd = match handles.try_handle_immediate(cmd, None).await {
        Ok(()) => return,
        Err(cmd) => cmd,
    };

    match cmd {
        UserCommand::CreateGoal {
            title,
            objective,
            criteria,
        } => {
            if let Some(goal_id) = create_goal(agent, title, objective, criteria).await {
                resume_goal(agent, &goal_id).await;
            }
        }
        UserCommand::ResumeGoal { goal_id } => resume_goal(agent, &goal_id).await,
        UserCommand::AcceptGoal { goal_id, text } => accept_goal(agent, &goal_id, &text).await,
        UserCommand::SubmitTask(task) | UserCommand::SteerTask(task) => {
            let _ = run_user_turn(agent, &task, image_work_dir, begin_turn).await;
        }
        UserCommand::Compact => run_compact_command(agent).await,
        UserCommand::McpAuth { server } => run_mcp_auth_command(agent, &server).await,
        UserCommand::RunMcpPrompt {
            server,
            name,
            arguments,
        } => match render_mcp_prompt(agent, &server, &name, arguments).await {
            Ok(messages) => {
                let _ = run_user_turn(agent, &messages, image_work_dir, begin_turn).await;
            }
            Err(message) => {
                agent.emit_update(AgentUpdate::Error(AgentErrorKind::Other(message)));
            }
        },
        other => execute_sync_exclusive(agent, other, image_work_dir, account_tx).await,
    }
}

async fn run_compact_command(agent: &mut Agent) {
    agent.emit_update(AgentUpdate::Info("[compacting]".into()));
    let result = agent
        .compact_history_with_trigger(tact::compact::CompactTrigger::Command, None)
        .await;
    agent.emit_update(compact_line(result, agent.is_cancelled()));
}

async fn run_mcp_auth_command(agent: &mut Agent, server: &str) {
    let (line_tx, line_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut notify = move |line: &str| {
        let _ = line_tx.send(line.to_owned());
    };
    let result = stream_auth_progress(
        tact::mcp::authorize_server(server, &mut notify),
        line_rx,
        |line| agent.emit_update(AgentUpdate::Info(line)),
    )
    .await;
    match result {
        Ok(()) => {
            agent.emit_update(AgentUpdate::Info(format!(
                "Authorized MCP server {server}; reloading MCP servers..."
            )));
            let report = agent.reload_mcp_router().await;
            for line in report.notice_lines() {
                agent.emit_update(AgentUpdate::Info(line));
            }
            agent.emit_update(AgentUpdate::Info(format!(
                "MCP reload complete ({} server(s) connected)",
                report.connected.len()
            )));
        }
        Err(error) => agent.emit_update(AgentUpdate::Error(AgentErrorKind::Other(format!(
            "MCP authorization failed for {server}: {error:#}"
        )))),
    }
}

async fn execute_sync_exclusive(
    agent: &mut Agent,
    cmd: UserCommand,
    image_work_dir: &Path,
    account_tx: Option<&UnboundedSender<AccountUpdate>>,
) {
    match cmd {
        UserCommand::QueryBalance => {
            let Some(account_tx) = account_tx else {
                return;
            };
            if !account::is_supported() {
                return;
            }
            match account::query_once().await {
                Ok(result) => {
                    let _ = account_tx.send(account::into_update(result));
                }
                Err(err) => {
                    let _ = account_tx.send(AccountUpdate::Error(err));
                }
            }
        }
        UserCommand::SetThinkingBudget(budget) => {
            agent.set_thinking_budget(budget);
            tact::config::update_llm_model_and_thinking_budget(agent.model().to_string(), budget);
        }
        UserCommand::SetReasoningEffort(effort) => {
            agent.set_reasoning_effort(effort);
            tact::config::update_llm_model_and_reasoning_effort(
                agent.model().to_string(),
                effort.map(Into::into),
            );
        }
        UserCommand::SetModel(model) => {
            let provider_info = tact::config::preview_llm_provider_info(&model);
            match agent.try_set_model_with_provider_info(model.clone(), provider_info) {
                Ok(()) => tact::config::update_llm_model(model),
                Err(error) => {
                    agent.emit_update(AgentUpdate::Error(AgentErrorKind::Other(format!(
                        "model switch failed: {error}"
                    ))));
                }
            }
        }
        UserCommand::McpList => {
            match tact::mcp::describe_servers(&agent.mcp_router.server_summaries()) {
                Ok(views) => agent.emit_update(AgentUpdate::MdInfo(
                    crate::rendering::render_live_mcp_listing(&views),
                )),
                Err(error) => {
                    agent.emit_update(AgentUpdate::Info(format!("MCP list failed: {error:#}")));
                }
            }
        }
        UserCommand::McpPrompts { server } => {
            match agent.mcp_router.list_prompts(server.as_deref()).await {
                Ok(listing) => agent.emit_update(AgentUpdate::MdInfo(listing)),
                Err(error) => {
                    agent.emit_update(AgentUpdate::Info(format!("MCP prompts failed: {error:#}")));
                }
            }
        }
        UserCommand::HooksList => match tact::plugin::survey_hooks(image_work_dir) {
            Ok(report) => agent.emit_update(AgentUpdate::MdInfo(
                crate::rendering::render_hooks_listing(&report),
            )),
            Err(error) => {
                agent.emit_update(AgentUpdate::Info(format!("Hooks list failed: {error:#}")));
            }
        },
        UserCommand::HooksTrust { all, source } => {
            match tact::plugin::trust_hooks(image_work_dir, all, source.as_deref()) {
                Ok(approved) if approved.is_empty() => agent.emit_update(AgentUpdate::Info(
                    "Nothing to approve: every configured hook has already been reviewed."
                        .to_string(),
                )),
                Ok(approved) => {
                    let mut lines = vec![format!("Approved {} hook(s):", approved.len())];
                    lines.extend(approved.iter().map(|hook| format!("  {}", hook.describe())));
                    lines.push(
                        "They run from the next session onward. Revoke with /hooks forget --all."
                            .to_string(),
                    );
                    agent.emit_update(AgentUpdate::Info(lines.join("\n")));
                }
                Err(error) => {
                    agent.emit_update(AgentUpdate::Info(format!("Hooks trust failed: {error:#}")));
                }
            }
        }
        UserCommand::HooksForget => match tact::plugin::forget_hook_trust() {
            Ok(()) => agent.emit_update(AgentUpdate::Info(
                "Forgot every hook approval. No hook runs until it is reviewed again with \
                 /hooks trust --all."
                    .to_string(),
            )),
            Err(error) => {
                agent.emit_update(AgentUpdate::Info(format!("Hooks forget failed: {error:#}")));
            }
        },
        UserCommand::QuerySurface { request_id, query } => {
            query_surface(agent, request_id, query).await;
        }
        _ => {}
    }
}

async fn publish_session_tasks(
    task_manager: &SharedTaskManager,
    session_id: Option<&str>,
    events: &UpdateSink,
) {
    let Ok(tasks) = task_manager.list().await else {
        return;
    };
    emit_session_tasks_changed(events, tasks, session_id, TasksChangeReason::Updated);
}

async fn query_background(
    manager: &SharedBackgroundManager,
    session_id: Option<&str>,
    task_id: Option<String>,
    events: &UpdateSink,
) {
    if events.is_empty() {
        return;
    }
    match manager.check(task_id.as_deref(), session_id).await {
        Ok(output) => {
            events.send(AgentUpdate::PopupMarkdown {
                title: "⚙️ Background Tasks".to_string(),
                source: format!("```text\n{output}\n```"),
            });
        }
        Err(err) => {
            events.send(AgentUpdate::Info(format!("Background check failed: {err}")));
        }
    }
}

async fn render_mcp_prompt(
    agent: &Agent,
    server: &str,
    name: &str,
    arguments: std::collections::BTreeMap<String, String>,
) -> Result<String, String> {
    if name.is_empty() {
        return Err(
            "/mcp prompt needs a prompt name: /mcp prompt <server> <name> [key=value ...]"
                .to_string(),
        );
    }
    agent
        .mcp_router
        .get_prompt(
            server,
            name,
            tact::mcp::prompt_arguments_from_pairs(arguments),
        )
        .await
        .map_err(|error| format!("MCP prompt {server}/{name} failed: {error:#}"))
}

fn compact_line(
    result: anyhow::Result<tact::compact::CompactionOutcome>,
    cancelled: bool,
) -> AgentUpdate {
    match result {
        Ok(tact::compact::CompactionOutcome::Replaced(_)) => {
            AgentUpdate::Info("Compaction complete.".into())
        }
        Ok(tact::compact::CompactionOutcome::Skipped { reason }) => {
            AgentUpdate::Info(format!("Nothing to compact: {reason}"))
        }
        Err(_) if cancelled => AgentUpdate::Info("Compaction cancelled.".into()),
        Err(error) => {
            AgentUpdate::Error(AgentErrorKind::Other(format!("Compaction failed: {error}")))
        }
    }
}

async fn stream_auth_progress<F>(
    auth: F,
    mut line_rx: UnboundedReceiver<String>,
    mut emit: impl FnMut(String),
) -> F::Output
where
    F: std::future::Future,
{
    tokio::pin!(auth);
    let output = loop {
        tokio::select! {
            output = &mut auth => break output,
            Some(line) = line_rx.recv() => emit(line),
        }
    };
    while let Ok(line) = line_rx.try_recv() {
        emit(line);
    }
    output
}

#[cfg(test)]
mod tests {
    #![allow(clippy::result_large_err)]

    use std::sync::atomic::{AtomicBool, Ordering};

    use tact::goal::GoalEventKind;
    use tact_llm::{ContentBlock, MockClient, StopReason};
    use tact_protocol::{
        AgentErrorKind, AgentUpdate, SurfaceQuery, SurfaceSnapshot, UpdateSink, UserCommand,
    };

    use super::{compact_line, handle_user_command};
    use crate::test_support::{build_test_agent, build_test_agent_with_mode, install_test_config};
    use std::time::Duration;
    use tact::permission::PermissionMode;

    fn text_block(content: &str) -> ContentBlock {
        ContentBlock::Text {
            text: content.to_string(),
        }
    }

    #[tokio::test]
    async fn typed_surface_query_preserves_request_id() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(tx));

        handle_user_command(
            &mut agent,
            UserCommand::QuerySurface {
                request_id: 42,
                query: SurfaceQuery::Stats,
            },
            &work_dir,
        )
        .await;

        let update = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .expect("surface response timed out")
            .expect("surface response");
        match update {
            AgentUpdate::SurfaceSnapshot {
                request_id,
                snapshot,
            } => {
                assert_eq!(request_id, 42);
                assert!(matches!(snapshot, SurfaceSnapshot::Stats(_)));
            }
            other => panic!("expected SurfaceSnapshot, got {other:?}"),
        }
    }

    /// One truncated turn per model call, forever: the continuation budget can
    /// never be satisfied, which is exactly the state that used to be reported
    /// as a finished task.
    fn always_truncated() -> MockClient {
        MockClient::with_responder(|_request, _idx| {
            Ok((
                vec![text_block("half an answer that stops mid-")],
                Some(StopReason::MaxTokens),
                None,
            ))
        })
    }

    /// A reply cut off by the output limit must not be reported as a completed
    /// task.
    ///
    /// `TaskComplete` is what tells both frontends the prompt was handled: the
    /// TUI freezes the turn and the desktop sets `RunPhase::Complete`. A
    /// truncated turn used to take that path too, so the UI showed "done" for
    /// an answer whose tail was never produced.
    #[tokio::test]
    async fn a_truncated_turn_reports_an_error_instead_of_a_completed_task() {
        install_test_config();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(always_truncated(), Some(tx));

        handle_user_command(
            &mut agent,
            UserCommand::SubmitTask("explain the whole design".into()),
            &work_dir,
        )
        .await;

        let mut updates = Vec::new();
        while let Ok(Some(update)) =
            tokio::time::timeout(std::time::Duration::from_millis(250), rx.recv()).await
        {
            updates.push(update);
        }

        assert!(
            !updates
                .iter()
                .any(|update| matches!(update, AgentUpdate::TaskComplete(_))),
            "a truncated turn must not claim the task completed: {updates:?}"
        );
        let error = updates
            .iter()
            .find_map(|update| match update {
                // The class is the point: a truncated turn must say it was
                // truncated, not merely that something failed, so an ACP client
                // can report `max_tokens` instead of a generic error.
                AgentUpdate::Error(AgentErrorKind::Truncated(message)) => Some(message.clone()),
                _ => None,
            })
            .expect("a truncated turn must surface a truncation");
        assert!(
            error.contains("truncated") && error.contains("output token limit"),
            "the error must name the cause, got {error:?}"
        );
    }

    /// A `/compact` the user cancelled must not be reported as a failure.
    ///
    /// The kernel closes the compaction card as `Cancelled`; the driver used to
    /// take the `Err` arm, stringify it, and print "Compaction failed: run
    /// cancelled" beside that card. The token is the fact, not the message
    /// text: a cancel carries `KernelError::Cancelled` today, but matching on
    /// the token means a future wording change cannot bring the lie back.
    #[test]
    fn a_cancelled_compact_reports_cancellation_not_failure() {
        let cancelled = Err(anyhow::anyhow!("run cancelled"));
        assert!(matches!(
            compact_line(cancelled, true),
            AgentUpdate::Info(text) if text == "Compaction cancelled."
        ));
    }

    /// The failure line still exists for a real failure: the check above must
    /// not have been implemented by swallowing every error.
    #[test]
    fn a_broken_compact_still_reports_failure() {
        let failed = Err(anyhow::anyhow!("summarizer exploded"));
        assert!(matches!(
            compact_line(failed, false),
            AgentUpdate::Error(AgentErrorKind::Other(message))
                if message.contains("Compaction failed") && message.contains("summarizer exploded")
        ));
    }

    /// A post-commit failure does not print "Compaction failed".
    ///
    /// `compact_line` only sees `Err` when nothing was replaced, because the
    /// kernel keeps those two apart. This pins the reason that split exists: the
    /// driver's error line is a claim about the transcript, and the transcript
    /// *was* compacted.
    #[test]
    fn a_committed_compaction_never_prints_a_failure_line() {
        use tact::compact::{CompactionOutcome, ContextReplacement};

        // The replacement is what the kernel hands back; the post-commit
        // failure travels on its own event.
        let committed = Ok(CompactionOutcome::Replaced(ContextReplacement {
            transcript: None,
            cursor: tact::compact::CursorUpdate::Unchanged,
            summary: Some("what changed".into()),
        }));
        assert!(matches!(
            compact_line(committed, false),
            AgentUpdate::Info(text) if text == "Compaction complete."
        ));
    }

    /// The three successful shapes keep their own lines.
    ///
    /// `Skipped` is the one that used to read "complete": a vetoed compaction
    /// prints a success line beside a card that says cancelled.
    #[test]
    fn a_settled_compaction_reports_what_actually_happened() {
        use tact::compact::{CompactionOutcome, ContextReplacement};

        let replaced = CompactionOutcome::Replaced(ContextReplacement {
            transcript: None,
            cursor: tact::compact::CursorUpdate::Unchanged,
            summary: None,
        });
        assert!(
            matches!(compact_line(Ok(replaced), false), AgentUpdate::Info(text) if text == "Compaction complete.")
        );

        let skipped = CompactionOutcome::Skipped {
            reason: "PreCompact hook vetoed compaction".into(),
        };
        assert!(matches!(
            compact_line(Ok(skipped), false),
            AgentUpdate::Info(text)
                if text == "Nothing to compact: PreCompact hook vetoed compaction"
        ));
    }

    /// The completing path still reports completion: the check above must not
    /// have been implemented by breaking ordinary turns.
    #[tokio::test]
    async fn a_completed_turn_still_reports_a_completed_task() {
        install_test_config();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(
            MockClient::new(vec![(
                vec![text_block("the whole answer")],
                Some(StopReason::EndTurn),
            )]),
            Some(tx),
        );

        handle_user_command(
            &mut agent,
            UserCommand::SubmitTask("say something".into()),
            &work_dir,
        )
        .await;

        let mut updates = Vec::new();
        while let Ok(Some(update)) =
            tokio::time::timeout(std::time::Duration::from_millis(250), rx.recv()).await
        {
            updates.push(update);
        }

        assert!(
            updates
                .iter()
                .any(|update| matches!(update, AgentUpdate::TaskComplete(_))),
            "a completed turn must still complete: {updates:?}"
        );
    }

    fn goal_in_status(id: &str, status: tact::goal::GoalStatus) -> tact::goal::Goal {
        let mut goal = tact::goal::Goal::new(tact::goal::GoalCreate {
            title: format!("goal {id}"),
            objective: format!("objective {id}"),
            criteria: vec![tact::goal::GoalCriterion::required("done")],
        })
        .unwrap();
        goal.id = id.to_string();
        goal.status = status;
        goal
    }

    /// The timer's reconciliation helper stays silent when nothing was
    /// reclaimed: no Info line, no redundant snapshot republish.
    #[tokio::test]
    async fn reconcile_goal_runs_is_silent_when_nothing_was_reclaimed() {
        install_test_config();
        let (events, mut ui_rx) = tokio::sync::mpsc::unbounded_channel();
        let mock = MockClient::new(vec![]);
        let (agent, _work_dir) = build_test_agent(mock, Some(events.clone()));
        let manager = agent.tool_context.goal_manager.clone();
        let task_manager = agent.tool_context.task_manager.clone();
        let goal = manager
            .create(tact::goal::GoalCreate {
                title: "idle goal".into(),
                objective: "stay quiet".into(),
                criteria: vec![tact::goal::GoalCriterion::required("done")],
            })
            .await
            .unwrap();
        manager
            .update(
                &goal.id,
                goal.version,
                tact::goal::GoalUpdate {
                    status: Some(tact::goal::GoalStatus::Queued),
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();

        let reported = AtomicBool::new(false);
        super::reconcile_goal_runs(
            &manager,
            &task_manager,
            super::goal_limits(),
            &UpdateSink::for_ui(events),
            Some("test-session"),
            &reported,
        )
        .await;

        assert!(!reported.load(Ordering::Relaxed));
        assert!(
            ui_rx.try_recv().is_err(),
            "an unchanged workspace must not produce an update"
        );
    }

    /// The timer path is the recovery the startup pass cannot cover: a lease
    /// that dies while this loop is up is reclaimed (and announced) without a
    /// restart.
    #[tokio::test]
    async fn reconcile_goal_runs_reports_a_reclaimed_run() {
        install_test_config();
        let (events, mut ui_rx) = tokio::sync::mpsc::unbounded_channel();
        let mock = MockClient::new(vec![]);
        let (agent, _work_dir) = build_test_agent(mock, Some(events.clone()));
        let manager = agent.tool_context.goal_manager.clone();
        let task_manager = agent.tool_context.task_manager.clone();
        let goal = manager
            .create(tact::goal::GoalCreate {
                title: "crashed goal".into(),
                objective: "be reclaimed".into(),
                criteria: vec![tact::goal::GoalCriterion::required("done")],
            })
            .await
            .unwrap();
        let goal = manager
            .update(
                &goal.id,
                goal.version,
                tact::goal::GoalUpdate {
                    status: Some(tact::goal::GoalStatus::Queued),
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();
        let goal = manager
            .update(
                &goal.id,
                goal.version,
                tact::goal::GoalUpdate {
                    status: Some(tact::goal::GoalStatus::Running),
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();

        // A holder that died without releasing: its lease lapses unreleased.
        let ttl = std::time::Duration::from_millis(20);
        let (_token, run) = manager
            .start_run(
                "crashed-runner",
                ttl,
                tact::goal::GoalRun::new(goal.id.clone()),
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;

        let reported = AtomicBool::new(false);
        super::reconcile_goal_runs(
            &manager,
            &task_manager,
            super::goal_limits(),
            &UpdateSink::for_ui(events),
            Some("test-session"),
            &reported,
        )
        .await;

        let mut infos = Vec::new();
        let mut republished = false;
        while let Ok(update) = ui_rx.try_recv() {
            match update {
                AgentUpdate::Info(message) => infos.push(message),
                AgentUpdate::GoalsChanged { .. } => republished = true,
                _ => {}
            }
        }
        // The timer is workspace-wide: the run it reclaimed may belong to
        // another session, and `events` only reaches this one. So the line
        // summarises the pass instead of naming a run this user may never see,
        // and the shared snapshot carries the per-Goal truth.
        assert!(
            infos
                .iter()
                .any(|message| message.contains("reclaimed 1 interrupted run")),
            "the reclaimed pass is announced: {infos:?}"
        );
        assert!(
            !infos.iter().any(|message| message.contains(&run.id)),
            "the timer does not name a run another session may own: {infos:?}"
        );
        assert!(republished, "the panel is republished after a reclaim");
        assert_eq!(
            manager.get(&goal.id).await.unwrap().status,
            tact::goal::GoalStatus::Paused
        );
    }

    /// `/goal steer` resolution is store-authoritative: exact/unique-prefix id
    /// first, then the single running Goal, then the single non-terminal Goal.
    /// Ambiguity must be an error, never a guess.
    #[test]
    fn steer_target_resolution_is_unambiguous() {
        use tact::goal::GoalStatus;

        let goals = vec![
            goal_in_status("aaaa1111", GoalStatus::Paused),
            goal_in_status("aaaa2222", GoalStatus::Draft),
            goal_in_status("bbbb3333", GoalStatus::Running),
        ];

        assert_eq!(
            super::unique_goal_matching(&goals, "bbbb")
                .unwrap()
                .map(|goal| goal.id.as_str()),
            Some("bbbb3333")
        );
        assert!(
            super::unique_goal_matching(&goals, "cccc")
                .unwrap()
                .is_none()
        );
        assert_eq!(super::unique_goal_matching(&goals, "aaaa"), Err(2));

        assert_eq!(
            super::implicit_steer_target(&goals)
                .unwrap()
                .map(|goal| goal.id.as_str()),
            Some("bbbb3333"),
            "the running Goal wins"
        );

        // No running Goal: one open Goal is still unambiguous, two are not.
        let open = vec![
            goal_in_status("aaaa1111", GoalStatus::Paused),
            goal_in_status("aaaa2222", GoalStatus::Draft),
        ];
        assert_eq!(super::implicit_steer_target(&open), Err(2));
        let single = vec![goal_in_status("aaaa1111", GoalStatus::Draft)];
        assert_eq!(
            super::implicit_steer_target(&single)
                .unwrap()
                .map(|goal| goal.id.as_str()),
            Some("aaaa1111")
        );
        let none: Vec<tact::goal::Goal> = Vec::new();
        assert!(super::implicit_steer_target(&none).unwrap().is_none());
    }

    #[tokio::test]
    async fn steer_refuses_a_terminal_goal() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let goal = manager
            .create(tact::goal::GoalCreate {
                title: "finished".into(),
                objective: "nothing left to steer".into(),
                criteria: vec![tact::goal::GoalCriterion::required("done")],
            })
            .await
            .unwrap();
        manager
            .update(
                &goal.id,
                goal.version,
                tact::goal::GoalUpdate {
                    status: Some(tact::goal::GoalStatus::Cancelled),
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();

        super::handle_user_command(
            &mut agent,
            UserCommand::SteerGoal {
                goal_id: Some(goal.id.clone()),
                text: "this must not land".into(),
            },
            &work_dir,
        )
        .await;

        assert!(
            !manager
                .list_events(&goal.id)
                .await
                .unwrap()
                .iter()
                .any(|event| event.kind == GoalEventKind::Steering),
            "a terminal Goal cannot be steered"
        );
        assert!(
            std::iter::from_fn(|| agent_rx.try_recv().ok())
                .any(|update| matches!(update, AgentUpdate::Error(_))),
            "the refusal is reported"
        );
    }

    #[tokio::test]
    async fn create_goal_persists_starts_and_emits_full_snapshot() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        // Creation runs the Goal's first activation, so the mock has to be able
        // to answer a turn.
        let mock = MockClient::new(vec![(
            vec![text_block("working")],
            Some(StopReason::EndTurn),
        )]);
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();

        super::handle_user_command(
            &mut agent,
            UserCommand::CreateGoal {
                title: "Ship Goal UI".into(),
                objective: "Expose supervised goal execution".into(),
                criteria: vec!["User accepts the result".into()],
            },
            &work_dir,
        )
        .await;

        let goals = manager.list().await.unwrap();
        assert_eq!(goals.len(), 1);
        assert_eq!(goals[0].title, "Ship Goal UI");
        assert_eq!(goals[0].criteria.len(), 1);
        assert!(matches!(
            goals[0].criteria[0].verification_kind,
            tact::goal::GoalVerificationKind::Human
        ));
        // Creating is also starting: a Goal left in `draft` is one nothing ever
        // activates, which is exactly the dead end this pins down.
        assert_eq!(goals[0].status, tact::goal::GoalStatus::Running);

        let update = tokio::time::timeout(std::time::Duration::from_secs(1), agent_rx.recv())
            .await
            .expect("goal create update timed out")
            .expect("goal create update channel closed");
        assert!(matches!(
            update,
            AgentUpdate::GoalsChanged { goals }
                if goals.len() == 1 && goals[0].title == "Ship Goal UI"
        ));

        // The announcement carries the id: the panel row does not show it, and
        // every later command is addressed by it.
        let goal_id = goals[0].id.clone();
        let mut announced = false;
        while let Ok(Some(update)) =
            tokio::time::timeout(std::time::Duration::from_secs(1), agent_rx.recv()).await
        {
            if let AgentUpdate::Info(message) = update {
                announced = message.contains(&goal_id);
                break;
            }
        }
        assert!(announced, "goal creation must announce the new goal id");
    }

    /// An empty workspace must answer *something*: the sticky panel hides itself
    /// when it has nothing to show, so `/goal list` used to leave the screen
    /// completely unchanged.
    #[tokio::test]
    async fn list_goals_announces_an_empty_workspace() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent, _work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let events = agent.events().clone();

        super::list_goals(
            &agent.tool_context.goal_manager,
            &agent.tool_context.task_manager,
            super::GoalLimits::default(),
            &events,
            false,
        )
        .await;

        let first = tokio::time::timeout(std::time::Duration::from_secs(1), agent_rx.recv())
            .await
            .expect("empty goal list timed out")
            .expect("goal update channel closed");
        let empty_notice = match &first {
            AgentUpdate::Info(message) => message.contains("no goals"),
            _ => false,
        };
        assert!(
            empty_notice,
            "an empty list must say so in the log, got {first:?}"
        );

        let second = tokio::time::timeout(std::time::Duration::from_secs(1), agent_rx.recv())
            .await
            .expect("empty goal snapshot timed out")
            .expect("goal update channel closed");
        assert!(matches!(second, AgentUpdate::GoalsChanged { goals } if goals.is_empty()));
    }

    #[tokio::test]
    async fn startup_task_inventory_is_scoped_to_the_session() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent, _work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let task_manager = agent.tool_context.task_manager.clone();
        task_manager
            .create("mine".into(), None, "session-a".into())
            .await
            .unwrap();
        task_manager
            .create("other".into(), None, "session-b".into())
            .await
            .unwrap();

        super::publish_session_tasks(&task_manager, Some("session-a"), agent.events()).await;

        let update = tokio::time::timeout(std::time::Duration::from_secs(1), agent_rx.recv())
            .await
            .expect("startup task snapshot timed out")
            .expect("task update channel closed");
        assert!(matches!(
            update,
            AgentUpdate::TasksChanged { tasks, .. }
                if tasks.len() == 1
                    && tasks[0].subject == "mine"
                    && tasks[0].session_id == "session-a"
        ));
    }

    /// Creation now runs the Goal's first activation, which must happen off the
    /// command loop: `/goal list` (and `Cancel`) have to stay answerable while a
    /// model call is in flight.
    #[tokio::test(flavor = "multi_thread")]
    async fn create_goal_starts_a_run_without_blocking_the_command_loop() {
        use std::time::Duration;

        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let release = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let release_rx = release.clone();
        let mock = MockClient::with_responder(move |_request, _| {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !release_rx.load(std::sync::atomic::Ordering::Relaxed)
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok((
                vec![text_block("progress")],
                Some(StopReason::EndTurn),
                None,
            ))
        });
        let (agent, work_dir) = build_test_agent(mock, Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let (user_cmd_tx, user_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let loop_handle = tokio::spawn(super::run_command_loop(agent, user_cmd_rx, work_dir));

        user_cmd_tx
            .send(UserCommand::CreateGoal {
                title: "Create starts".into(),
                objective: "Start the first activation at creation time".into(),
                criteria: Vec::new(),
            })
            .unwrap();

        // The announcement arrives before the activation blocks, so drain to it
        // and then ask for the list: that answer is what proves the loop is free.
        let mut announced = false;
        let drain_deadline = std::time::Instant::now() + Duration::from_millis(900);
        while std::time::Instant::now() < drain_deadline {
            match tokio::time::timeout(Duration::from_millis(200), agent_rx.recv()).await {
                Ok(Some(AgentUpdate::Info(message))) if message.contains("starting run") => {
                    announced = true;
                    break;
                }
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => break,
            }
        }
        assert!(announced, "creation must announce the started run");

        tokio::time::sleep(Duration::from_millis(100)).await;
        let start = std::time::Instant::now();
        user_cmd_tx
            .send(UserCommand::ListGoals {
                include_archived: false,
            })
            .unwrap();
        let mut answered = false;
        loop {
            match tokio::time::timeout(Duration::from_millis(300), agent_rx.recv()).await {
                Ok(Some(AgentUpdate::GoalsChanged { goals })) if goals.len() == 1 => {
                    answered = true;
                    break;
                }
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => break,
            }
        }
        assert!(answered, "expected a Goal snapshot during the activation");
        assert!(
            start.elapsed() < Duration::from_millis(450),
            "ListGoals must not await the creation activation"
        );

        // Persisted only after the activation claimed the lease, so this is
        // asserted once the run is provably in flight.
        let goals = manager.list().await.unwrap();
        assert_eq!(goals.len(), 1);
        assert_eq!(goals[0].status, tact::goal::GoalStatus::Running);
        assert_eq!(
            manager.list_running_runs().await.unwrap().len(),
            1,
            "the created Goal must have an active run"
        );

        release.store(true, std::sync::atomic::Ordering::Relaxed);

        // The activation now finishes. It does not go through `SubmitTask`, so
        // it must explicitly announce that it left the TUI's busy state —
        // otherwise a message typed during the run stays queued forever.
        let mut idle = false;
        let idle_deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < idle_deadline {
            match tokio::time::timeout(Duration::from_millis(200), agent_rx.recv()).await {
                Ok(Some(AgentUpdate::TaskIdle)) => {
                    idle = true;
                    break;
                }
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => break,
            }
        }
        assert!(idle, "a goal activation must emit TaskIdle when it ends");

        drop(user_cmd_tx);
        tokio::time::timeout(Duration::from_secs(5), loop_handle)
            .await
            .expect("command loop must finish")
            .expect("command loop join failed");
    }

    #[tokio::test]
    async fn steer_pause_and_cancel_goal_are_durable_before_snapshot() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let created = manager
            .create(tact::goal::GoalCreate {
                title: "Durable lifecycle".into(),
                objective: "Persist control commands".into(),
                criteria: vec![tact::goal::GoalCriterion::required("done")],
            })
            .await
            .unwrap();
        manager
            .update(
                &created.id,
                created.version,
                tact::goal::GoalUpdate {
                    status: Some(tact::goal::GoalStatus::Queued),
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();

        super::handle_user_command(
            &mut agent,
            UserCommand::SteerGoal {
                goal_id: Some(created.id.clone()),
                text: "Prefer a focused diff".into(),
            },
            &work_dir,
        )
        .await;
        assert!(
            manager
                .list_events(&created.id)
                .await
                .unwrap()
                .iter()
                .any(|event| event.kind == GoalEventKind::Steering
                    && event.payload.as_deref() == Some("Prefer a focused diff"))
        );

        // No id: the store resolves the single open Goal (the panel snapshot
        // may not have caught up).
        super::handle_user_command(
            &mut agent,
            UserCommand::SteerGoal {
                goal_id: None,
                text: "Keep the diff focused".into(),
            },
            &work_dir,
        )
        .await;
        assert!(
            manager
                .list_events(&created.id)
                .await
                .unwrap()
                .iter()
                .any(|event| event.kind == GoalEventKind::Steering
                    && event.payload.as_deref() == Some("Keep the diff focused")),
            "an id-less steer must land on the only open Goal"
        );

        // An id the TUI could not resolve (empty/stale snapshot) is still
        // honored when it leads the raw text.
        let text = format!("{} Prefer fewer files", created.id);
        super::handle_user_command(
            &mut agent,
            UserCommand::SteerGoal {
                goal_id: None,
                text,
            },
            &work_dir,
        )
        .await;
        assert!(
            manager
                .list_events(&created.id)
                .await
                .unwrap()
                .iter()
                .any(|event| event.kind == GoalEventKind::Steering
                    && event.payload.as_deref() == Some("Prefer fewer files")),
            "a leading id in the raw text must be resolved by the store"
        );

        // An id with no instruction must not be replayed as the instruction.
        let steered_before = manager
            .list_events(&created.id)
            .await
            .unwrap()
            .iter()
            .filter(|event| event.kind == GoalEventKind::Steering)
            .count();
        super::handle_user_command(
            &mut agent,
            UserCommand::SteerGoal {
                goal_id: None,
                text: created.id.clone(),
            },
            &work_dir,
        )
        .await;
        let steered_after = manager
            .list_events(&created.id)
            .await
            .unwrap()
            .iter()
            .filter(|event| event.kind == GoalEventKind::Steering)
            .count();
        assert_eq!(
            steered_after, steered_before,
            "an id without an instruction must not append a steering event"
        );
        assert!(
            std::iter::from_fn(|| agent_rx.try_recv().ok())
                .any(|update| matches!(update, AgentUpdate::Error(_))),
            "the refused steer must be reported"
        );

        super::handle_user_command(
            &mut agent,
            UserCommand::PauseGoal {
                goal_id: created.id.clone(),
            },
            &work_dir,
        )
        .await;
        assert_eq!(
            manager.get(&created.id).await.unwrap().status,
            tact::goal::GoalStatus::Paused
        );

        super::handle_user_command(
            &mut agent,
            UserCommand::CancelGoal {
                goal_id: created.id.clone(),
            },
            &work_dir,
        )
        .await;
        assert_eq!(
            manager.get(&created.id).await.unwrap().status,
            tact::goal::GoalStatus::Cancelled
        );
        let mut saw_cancelled = false;
        while let Ok(update) = agent_rx.try_recv() {
            if matches!(
                update,
                AgentUpdate::GoalsChanged { goals }
                    if goals.iter().any(|goal| goal.id == created.id
                        && goal.status == tact_protocol::GoalStatusSnapshot::Cancelled)
            ) {
                saw_cancelled = true;
            }
        }
        assert!(saw_cancelled);
    }

    /// The panel is the reason archiving exists: a finished Goal that has been
    /// filed away must stop taking rows there, while `/goal list --all` still
    /// finds it and `/goal show` still reports how it finished.
    #[tokio::test]
    async fn archiving_hides_a_finished_goal_until_list_all_asks_for_it() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let created = manager
            .create(tact::goal::GoalCreate {
                title: "Filed away".into(),
                objective: "Stop taking panel space".into(),
                criteria: vec![tact::goal::GoalCriterion::required("done")],
            })
            .await
            .unwrap();
        manager
            .update(
                &created.id,
                created.version,
                tact::goal::GoalUpdate {
                    status: Some(tact::goal::GoalStatus::Cancelled),
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();

        let cancelled = manager.get(&created.id).await.unwrap();
        assert_eq!(cancelled.status, tact::goal::GoalStatus::Cancelled);

        super::handle_user_command(
            &mut agent,
            UserCommand::SetGoalArchived {
                goal_id: created.id.clone(),
                archived: true,
            },
            &work_dir,
        )
        .await;

        let stored = manager.get(&created.id).await.unwrap();
        assert!(stored.is_archived(), "the archive is persisted");
        assert_eq!(
            stored.status,
            tact::goal::GoalStatus::Cancelled,
            "archiving does not rewrite the outcome"
        );
        assert!(
            manager
                .list_events(&created.id)
                .await
                .unwrap()
                .iter()
                .any(|event| event.kind == GoalEventKind::Archived),
            "the user action is in the Goal's history"
        );

        let mut saw_empty = false;
        let mut announced = false;
        while let Ok(update) = agent_rx.try_recv() {
            match update {
                AgentUpdate::GoalsChanged { goals } if goals.is_empty() => saw_empty = true,
                AgentUpdate::Info(message) if message.contains("archived") => announced = true,
                _ => {}
            }
        }
        assert!(saw_empty, "the panel snapshot drops the archived Goal");
        assert!(announced, "the archive is announced in the log");

        // `--all` is how it stays reachable: the goal is back in the snapshot
        // and marked as archived.
        super::handle_user_command(
            &mut agent,
            UserCommand::ListGoals {
                include_archived: true,
            },
            &work_dir,
        )
        .await;
        let mut listed = None;
        while let Ok(update) = agent_rx.try_recv() {
            if let AgentUpdate::GoalsChanged { goals } = update {
                listed = Some(goals);
            }
        }
        let listed = listed.expect("a snapshot for --all");
        assert_eq!(listed.len(), 1);
        assert!(listed[0].archived);
        assert_eq!(listed[0].id, created.id);

        // ... and `show` says so, instead of pretending the Goal is live.
        super::handle_user_command(
            &mut agent,
            UserCommand::ShowGoal {
                goal_id: created.id.clone(),
            },
            &work_dir,
        )
        .await;
        let mut shown = None;
        while let Ok(update) = agent_rx.try_recv() {
            if let AgentUpdate::PopupMarkdown { source, .. } = update {
                shown = Some(source);
            }
        }
        assert!(
            shown
                .as_deref()
                .is_some_and(|source| source.contains("**Archived:** yes")),
            "show must say the Goal is archived: {shown:?}"
        );
    }

    /// Archiving running work would take it off the panel while it kept going.
    #[tokio::test]
    async fn archiving_an_unfinished_goal_is_refused_with_a_reason() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let created = manager
            .create(tact::goal::GoalCreate {
                title: "Still running".into(),
                objective: "Stay on the panel".into(),
                criteria: vec![tact::goal::GoalCriterion::required("done")],
            })
            .await
            .unwrap();

        super::handle_user_command(
            &mut agent,
            UserCommand::SetGoalArchived {
                goal_id: created.id.clone(),
                archived: true,
            },
            &work_dir,
        )
        .await;

        assert!(!manager.get(&created.id).await.unwrap().is_archived());
        let mut error = None;
        while let Ok(update) = agent_rx.try_recv() {
            if let AgentUpdate::Error(tact_protocol::AgentErrorKind::Other(message)) = update {
                error = Some(message);
            }
        }
        assert!(
            error
                .as_deref()
                .is_some_and(|message| message.contains("only a finished Goal can be archived")),
            "the refusal has to name the rule: {error:?}"
        );
    }

    #[tokio::test]
    async fn accept_goal_records_human_evidence_and_succeeds_only_after_verification() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let mut goal = manager
            .create(tact::goal::GoalCreate {
                title: "Human acceptance".into(),
                objective: "Require explicit review".into(),
                criteria: vec![tact::goal::GoalCriterion::new(
                    "User accepts the result",
                    true,
                    tact::goal::GoalVerificationKind::Human,
                )],
            })
            .await
            .unwrap();
        for status in [
            tact::goal::GoalStatus::Queued,
            tact::goal::GoalStatus::Running,
            tact::goal::GoalStatus::WaitingUser,
        ] {
            goal = manager
                .update(
                    &goal.id,
                    goal.version,
                    tact::goal::GoalUpdate {
                        status: Some(status),
                        ..Default::default()
                    },
                    None,
                    None,
                )
                .await
                .unwrap();
        }

        super::handle_user_command(
            &mut agent,
            UserCommand::AcceptGoal {
                goal_id: goal.id.clone(),
                text: "Accepted after manual review".into(),
            },
            &work_dir,
        )
        .await;

        let accepted = manager.get(&goal.id).await.unwrap();
        assert_eq!(accepted.status, tact::goal::GoalStatus::Succeeded);
        assert!(accepted.criteria[0].has_valid_evidence(accepted.criteria_version));
        assert!(
            manager
                .list_events(&goal.id)
                .await
                .unwrap()
                .iter()
                .any(|event| event.kind == GoalEventKind::UserAccepted)
        );
        assert!(
            std::iter::from_fn(|| agent_rx.try_recv().ok()).any(|update| matches!(
                update,
                AgentUpdate::Info(message) if message.contains("accepted — succeeded")
            )),
            "a successful acceptance must be announced in the log"
        );
    }

    /// A Goal that asked a question is answered by the very next chat message:
    /// the text becomes the answer and the Goal resumes without `/goal resume`.
    #[tokio::test]
    async fn a_reply_answers_a_waiting_goal_and_resumes_it() {
        install_test_config();
        let mock = MockClient::new(vec![(
            vec![text_block("noted; continuing")],
            Some(StopReason::EndTurn),
        )]);
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, _work_dir) = build_test_agent(mock, Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let mut goal = manager
            .create(tact::goal::GoalCreate {
                title: "asker".into(),
                objective: "ask, then continue".into(),
                criteria: Vec::new(),
            })
            .await
            .unwrap();
        for status in [
            tact::goal::GoalStatus::Queued,
            tact::goal::GoalStatus::Running,
            tact::goal::GoalStatus::WaitingUser,
        ] {
            goal = manager
                .update(
                    &goal.id,
                    goal.version,
                    tact::goal::GoalUpdate {
                        status: Some(status),
                        ..Default::default()
                    },
                    None,
                    None,
                )
                .await
                .unwrap();
        }
        manager
            .append_event(super::goal_event(
                &goal,
                GoalEventKind::NeedsUser,
                None,
                "which database should I target?".into(),
                tact::goal::GoalEventSource::Model,
            ))
            .await
            .unwrap();

        let answer_for = super::goal_awaiting_answer(&manager)
            .await
            .expect("the goal asked a question, so the reply answers it");
        assert_eq!(answer_for, goal.id);
        super::answer_goal(&mut agent, &answer_for, "use postgres").await;

        let events = manager.list_events(&goal.id).await.unwrap();
        assert!(
            events
                .iter()
                .any(|event| event.kind == GoalEventKind::UserAnswer
                    && event.payload.as_deref() == Some("use postgres")),
            "the reply is recorded as the goal's answer: {events:?}"
        );
        assert_ne!(
            manager.get(&goal.id).await.unwrap().status,
            tact::goal::GoalStatus::WaitingUser,
            "the reply resumed the Goal instead of leaving it stranded"
        );
        assert!(
            std::iter::from_fn(|| agent_rx.try_recv().ok()).any(|update| matches!(
                update,
                AgentUpdate::Info(message) if message.contains("was waiting for input")
            )),
            "the log explains why the message went to the Goal"
        );
    }

    /// A Goal waiting on human acceptance is not waiting for a chat reply:
    /// Two Goals waiting on questions are ambiguous, so the driver must not
    /// guess which one a message answers.
    #[tokio::test]
    async fn two_waiting_goals_make_a_reply_ambiguous() {
        install_test_config();
        let (agent_tx, _agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent, _work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();

        for title in ["first", "second"] {
            let mut goal = manager
                .create(tact::goal::GoalCreate {
                    title: title.into(),
                    objective: format!("{title} asks"),
                    criteria: Vec::new(),
                })
                .await
                .unwrap();
            for status in [
                tact::goal::GoalStatus::Queued,
                tact::goal::GoalStatus::Running,
                tact::goal::GoalStatus::WaitingUser,
            ] {
                goal = manager
                    .update(
                        &goal.id,
                        goal.version,
                        tact::goal::GoalUpdate {
                            status: Some(status),
                            ..Default::default()
                        },
                        None,
                        None,
                    )
                    .await
                    .unwrap();
            }
            manager
                .append_event(super::goal_event(
                    &goal,
                    GoalEventKind::NeedsUser,
                    None,
                    "which one?".into(),
                    tact::goal::GoalEventSource::Model,
                ))
                .await
                .unwrap();
        }

        assert!(
            super::goal_awaiting_answer(&manager).await.is_none(),
            "the driver must not guess which Goal a message answers"
        );
    }

    /// A Goal waiting on human acceptance is not waiting for a chat reply:
    /// only `/goal accept` writes that evidence, so a message must not be
    /// swallowed as an "answer".
    #[tokio::test]
    async fn a_reply_is_not_swallowed_by_a_goal_waiting_for_acceptance() {
        install_test_config();
        let mock = MockClient::new(vec![(vec![text_block("sure")], Some(StopReason::EndTurn))]);
        let (agent_tx, _agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let mut goal = manager
            .create(tact::goal::GoalCreate {
                title: "gated".into(),
                objective: "wait for acceptance".into(),
                criteria: vec![tact::goal::GoalCriterion::new(
                    "User accepts the result",
                    true,
                    tact::goal::GoalVerificationKind::Human,
                )],
            })
            .await
            .unwrap();
        for status in [
            tact::goal::GoalStatus::Queued,
            tact::goal::GoalStatus::Running,
            tact::goal::GoalStatus::WaitingUser,
        ] {
            goal = manager
                .update(
                    &goal.id,
                    goal.version,
                    tact::goal::GoalUpdate {
                        status: Some(status),
                        ..Default::default()
                    },
                    None,
                    None,
                )
                .await
                .unwrap();
        }

        assert!(
            super::goal_awaiting_answer(&manager).await.is_none(),
            "an acceptance wait is not a question"
        );
        // What the command loop does for a non-answer message: a normal turn.
        super::handle_user_command(
            &mut agent,
            UserCommand::SubmitTask("hello".into()),
            &work_dir,
        )
        .await;

        let events = manager.list_events(&goal.id).await.unwrap();
        assert!(
            !events
                .iter()
                .any(|event| event.kind == GoalEventKind::UserAnswer),
            "an acceptance wait is not a question: {events:?}"
        );
        assert_eq!(
            manager.get(&goal.id).await.unwrap().status,
            tact::goal::GoalStatus::WaitingUser,
            "the Goal keeps waiting for /goal accept"
        );
    }

    /// A message sent while the Goal was `waiting_user` can wake the runner
    /// and strand the Goal in `running` with no active run. Acceptance is a
    /// human decision, so the explicit command must still work there.
    #[tokio::test]
    async fn accept_goal_accepts_a_stranded_running_goal_with_no_active_run() {
        install_test_config();
        let (agent_tx, _agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let mut goal = manager
            .create(tact::goal::GoalCreate {
                title: "Stranded acceptance".into(),
                objective: "Accept after a no-op wake".into(),
                criteria: vec![tact::goal::GoalCriterion::new(
                    "User accepts the result",
                    true,
                    tact::goal::GoalVerificationKind::Human,
                )],
            })
            .await
            .unwrap();
        for status in [
            tact::goal::GoalStatus::Queued,
            tact::goal::GoalStatus::Running,
        ] {
            goal = manager
                .update(
                    &goal.id,
                    goal.version,
                    tact::goal::GoalUpdate {
                        status: Some(status),
                        ..Default::default()
                    },
                    None,
                    None,
                )
                .await
                .unwrap();
        }

        super::handle_user_command(
            &mut agent,
            UserCommand::AcceptGoal {
                goal_id: goal.id.clone(),
                text: "Accepted after the commit".into(),
            },
            &work_dir,
        )
        .await;

        let accepted = manager.get(&goal.id).await.unwrap();
        assert_eq!(accepted.status, tact::goal::GoalStatus::Succeeded);
        assert!(accepted.criteria[0].has_valid_evidence(accepted.criteria_version));
    }

    /// Crash recovery parks a Goal in `paused`; accepting it is still a human
    /// decision, and the evidence path re-enters `running` before verifying.
    #[tokio::test]
    async fn accept_goal_accepts_a_recovered_paused_goal() {
        install_test_config();
        let (agent_tx, _agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let mut goal = manager
            .create(tact::goal::GoalCreate {
                title: "Recovered pause".into(),
                objective: "Accept after recovery".into(),
                criteria: vec![tact::goal::GoalCriterion::new(
                    "User accepts the result",
                    true,
                    tact::goal::GoalVerificationKind::Human,
                )],
            })
            .await
            .unwrap();
        for status in [
            tact::goal::GoalStatus::Queued,
            tact::goal::GoalStatus::Running,
            tact::goal::GoalStatus::Paused,
        ] {
            goal = manager
                .update(
                    &goal.id,
                    goal.version,
                    tact::goal::GoalUpdate {
                        status: Some(status),
                        ..Default::default()
                    },
                    None,
                    None,
                )
                .await
                .unwrap();
        }

        super::handle_user_command(
            &mut agent,
            UserCommand::AcceptGoal {
                goal_id: goal.id.clone(),
                text: "Accepted after recovery".into(),
            },
            &work_dir,
        )
        .await;

        let accepted = manager.get(&goal.id).await.unwrap();
        assert_eq!(accepted.status, tact::goal::GoalStatus::Succeeded);
        assert!(accepted.criteria[0].has_valid_evidence(accepted.criteria_version));
    }

    /// An activation in flight owns the Goal's status; acceptance must wait.
    #[tokio::test]
    async fn accept_goal_refuses_while_an_activation_is_in_flight() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let mut goal = manager
            .create(tact::goal::GoalCreate {
                title: "Busy acceptance".into(),
                objective: "Do not race the runner".into(),
                criteria: vec![tact::goal::GoalCriterion::new(
                    "User accepts the result",
                    true,
                    tact::goal::GoalVerificationKind::Human,
                )],
            })
            .await
            .unwrap();
        for status in [
            tact::goal::GoalStatus::Queued,
            tact::goal::GoalStatus::Running,
        ] {
            goal = manager
                .update(
                    &goal.id,
                    goal.version,
                    tact::goal::GoalUpdate {
                        status: Some(status),
                        ..Default::default()
                    },
                    None,
                    None,
                )
                .await
                .unwrap();
        }
        manager
            .start_run(
                "test-runner",
                std::time::Duration::from_secs(60),
                tact::goal::GoalRun::new(goal.id.clone()),
            )
            .await
            .unwrap();

        super::handle_user_command(
            &mut agent,
            UserCommand::AcceptGoal {
                goal_id: goal.id.clone(),
                text: "Too early".into(),
            },
            &work_dir,
        )
        .await;

        let stored = manager.get(&goal.id).await.unwrap();
        assert_eq!(stored.status, tact::goal::GoalStatus::Running);
        assert!(!stored.criteria[0].has_valid_evidence(stored.criteria_version));
        assert!(
            std::iter::from_fn(|| agent_rx.try_recv().ok())
                .any(|update| matches!(update, AgentUpdate::Error(_))),
            "the refusal must be reported"
        );
    }

    #[tokio::test]
    async fn wait_reason_prefers_the_goal_question() {
        install_test_config();
        let (agent_tx, _agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent, _work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let task_manager = agent.tool_context.task_manager.clone();
        let mut goal = manager
            .create(tact::goal::GoalCreate {
                title: "ask a question".into(),
                objective: "surface the question in the panel".into(),
                criteria: vec![tact::goal::GoalCriterion::required("done")],
            })
            .await
            .unwrap();
        for status in [
            tact::goal::GoalStatus::Queued,
            tact::goal::GoalStatus::Running,
        ] {
            goal = manager
                .update(
                    &goal.id,
                    goal.version,
                    tact::goal::GoalUpdate {
                        status: Some(status),
                        ..Default::default()
                    },
                    None,
                    None,
                )
                .await
                .unwrap();
        }
        manager
            .append_event(super::goal_event(
                &goal,
                GoalEventKind::NeedsUser,
                None,
                "Which path should I take?".into(),
                tact::goal::GoalEventSource::Model,
            ))
            .await
            .unwrap();
        manager
            .update(
                &goal.id,
                goal.version,
                tact::goal::GoalUpdate {
                    status: Some(tact::goal::GoalStatus::WaitingUser),
                    ..Default::default()
                },
                Some(super::goal_event(
                    &goal,
                    GoalEventKind::StatusChanged,
                    Some(tact::goal::GoalStatus::WaitingUser),
                    "run ended as NeedsUser".into(),
                    tact::goal::GoalEventSource::Runner,
                )),
                None,
            )
            .await
            .unwrap();

        let goals = super::goal_snapshots(&manager, &task_manager, super::goal_limits())
            .await
            .unwrap();
        let snapshot = goals
            .iter()
            .find(|snapshot| snapshot.id == goal.id)
            .unwrap();
        assert_eq!(
            snapshot.wait_reason.as_deref(),
            Some("Which path should I take?"),
            "the panel must show the question, not the generic NeedsUser line"
        );
    }

    #[tokio::test]
    async fn unknown_goal_command_emits_an_error() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));

        super::handle_user_command(
            &mut agent,
            UserCommand::PauseGoal {
                goal_id: "missing-goal".into(),
            },
            &work_dir,
        )
        .await;

        let update = tokio::time::timeout(std::time::Duration::from_secs(1), agent_rx.recv())
            .await
            .expect("goal error timed out")
            .expect("goal error channel closed");
        assert!(matches!(
            update,
            AgentUpdate::Error(error) if error.to_string().contains("missing-goal")
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn goal_list_and_pause_respond_while_resume_runs() {
        use std::time::Duration;

        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let release = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let release_rx = release.clone();
        let mock = MockClient::with_responder(move |_request, _| {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !release_rx.load(std::sync::atomic::Ordering::Relaxed)
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok((
                vec![text_block("progress")],
                Some(StopReason::EndTurn),
                None,
            ))
        });
        let (agent, work_dir) = build_test_agent(mock, Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let mut goal = manager
            .create(tact::goal::GoalCreate {
                title: "Concurrent control".into(),
                objective: "Keep reads responsive".into(),
                criteria: vec![tact::goal::GoalCriterion::required("done")],
            })
            .await
            .unwrap();
        for status in [
            tact::goal::GoalStatus::Queued,
            tact::goal::GoalStatus::Paused,
        ] {
            goal = manager
                .update(
                    &goal.id,
                    goal.version,
                    tact::goal::GoalUpdate {
                        status: Some(status),
                        ..Default::default()
                    },
                    None,
                    None,
                )
                .await
                .unwrap();
        }
        let goal_id = goal.id.clone();
        let (user_cmd_tx, user_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let loop_handle = tokio::spawn(super::run_command_loop(agent, user_cmd_rx, work_dir));

        user_cmd_tx
            .send(UserCommand::ResumeGoal {
                goal_id: goal_id.clone(),
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let start = std::time::Instant::now();
        user_cmd_tx
            .send(UserCommand::ListGoals {
                include_archived: false,
            })
            .unwrap();

        let mut saw_running_snapshot = false;
        loop {
            match tokio::time::timeout(Duration::from_millis(300), agent_rx.recv()).await {
                Ok(Some(AgentUpdate::GoalsChanged { goals }))
                    if goals.iter().any(|goal| goal.id == goal_id) =>
                {
                    saw_running_snapshot = true;
                    break;
                }
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => break,
            }
        }
        assert!(
            saw_running_snapshot,
            "expected Goal snapshot during active run"
        );
        assert!(
            start.elapsed() < Duration::from_millis(450),
            "ListGoals must not await the in-flight Goal run"
        );

        user_cmd_tx
            .send(UserCommand::PauseGoal {
                goal_id: goal_id.clone(),
            })
            .unwrap();
        // The pause request must be processed *while* the run is active. The
        // mock is still blocked here, so observing the durable request proves
        // the command loop did not await the run handle.
        let pause_deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            if manager
                .list_events(&goal_id)
                .await
                .unwrap()
                .iter()
                .any(|event| event.kind == GoalEventKind::PauseRequested)
            {
                break;
            }
            assert!(
                std::time::Instant::now() < pause_deadline,
                "pause request was not processed during the active run"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        release.store(true, std::sync::atomic::Ordering::Relaxed);
        drop(user_cmd_tx);
        tokio::time::timeout(Duration::from_secs(5), loop_handle)
            .await
            .expect("command loop must finish")
            .expect("command loop join failed");
        assert_eq!(
            manager.get(&goal_id).await.unwrap().status,
            tact::goal::GoalStatus::Paused
        );
    }

    #[tokio::test]
    async fn cancel_sets_flag_and_emits_info() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent, _) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));

        agent.cancel();
        agent.emit_update(AgentUpdate::Info("Cancelling...".into()));

        assert!(agent.is_cancelled());
        let update = agent_rx.try_recv().expect("expected Cancelling info");
        assert!(matches!(update, AgentUpdate::Info(msg) if msg.contains("Cancelling")));
    }

    #[tokio::test]
    async fn steer_task_enters_the_active_turn_queue() {
        install_test_config();
        let (agent_tx, _agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent, _) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let handles = super::SharedHostHandles::from_agent(&agent);

        handles
            .try_handle_immediate(UserCommand::SteerTask("change direction".to_string()), None)
            .await
            .expect("a steer is an immediate command");

        let queue = agent.pending_steer_inputs();
        let queue = queue.lock().unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].text_content(), "change direction");
    }

    #[tokio::test]
    async fn steer_task_runs_a_turn_on_the_direct_command_path() {
        install_test_config();
        let mock = MockClient::new(vec![(
            vec![text_block("steered")],
            Some(StopReason::EndTurn),
        )]);
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));

        handle_user_command(
            &mut agent,
            UserCommand::SteerTask("change direction".to_string()),
            &work_dir,
        )
        .await;

        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        assert!(
            updates
                .iter()
                .any(|update| matches!(update, AgentUpdate::TaskComplete(_))),
            "the direct path must run the steer instead of stranding it: {updates:?}"
        );
        assert!(agent.pending_steer_inputs().lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn submit_clears_cancel_flag_on_new_task() {
        install_test_config();
        let mock = MockClient::new(vec![(vec![text_block("done")], Some(StopReason::EndTurn))]);
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));

        agent.cancel();
        super::handle_user_command(&mut agent, UserCommand::SubmitTask("go".into()), &work_dir)
            .await;

        assert!(!agent.is_cancelled());
        let mut saw_complete = false;
        while let Ok(update) = agent_rx.try_recv() {
            if matches!(update, AgentUpdate::TaskComplete(_)) {
                saw_complete = true;
            }
        }
        assert!(saw_complete, "SubmitTask should clear cancel and complete");
    }

    async fn paused_goal_with_one_required_criterion(agent: &mut tact::Agent) -> String {
        let manager = agent.tool_context.goal_manager.clone();
        let created = manager
            .create(tact::goal::GoalCreate {
                title: "Resume after a stale cancel".into(),
                objective: "A pressed Esc must not kill the goal".into(),
                criteria: vec![tact::goal::GoalCriterion::required("done")],
            })
            .await
            .unwrap();
        manager
            .update(
                &created.id,
                created.version,
                tact::goal::GoalUpdate {
                    status: Some(tact::goal::GoalStatus::Queued),
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();
        let queued = manager.get(&created.id).await.unwrap();
        manager
            .update(
                &created.id,
                queued.version,
                tact::goal::GoalUpdate {
                    status: Some(tact::goal::GoalStatus::Paused),
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();
        created.id
    }

    #[tokio::test]
    async fn resume_goal_clears_a_stale_cancel_flag_before_activating() {
        install_test_config();
        let (agent_tx, _agent_rx) = tokio::sync::mpsc::unbounded_channel();
        // Resume always activates, so the mock needs a scripted turn: an empty
        // script panics on the first model call (`idx % 0`).
        let mock = MockClient::new(vec![(vec![text_block("done")], Some(StopReason::EndTurn))]);
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let goal_id = paused_goal_with_one_required_criterion(&mut agent).await;

        agent.cancel();
        super::handle_user_command(
            &mut agent,
            UserCommand::ResumeGoal {
                goal_id: goal_id.clone(),
            },
            &work_dir,
        )
        .await;

        assert!(
            !agent.is_cancelled(),
            "resuming a Goal must clear a stale cancel flag"
        );
        assert_ne!(
            manager.get(&goal_id).await.unwrap().status,
            tact::goal::GoalStatus::Cancelled,
            "a stale cancel flag must not destroy the Goal on resume"
        );
    }

    #[tokio::test]
    async fn resume_rolls_back_to_paused_when_the_lease_is_held() {
        install_test_config();
        let (agent_tx, _agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        let goal_id = paused_goal_with_one_required_criterion(&mut agent).await;
        let held = manager
            .claim_lease("other-live-runner", std::time::Duration::from_secs(60))
            .await
            .unwrap();

        super::handle_user_command(
            &mut agent,
            UserCommand::ResumeGoal {
                goal_id: goal_id.clone(),
            },
            &work_dir,
        )
        .await;

        assert_eq!(
            manager.get(&goal_id).await.unwrap().status,
            tact::goal::GoalStatus::Paused,
            "a resume that cannot claim a lease must not strand the Goal in Running"
        );
        manager.release_lease(&held).await.unwrap();
    }

    #[tokio::test]
    async fn accept_goal_ignores_a_stale_cancel_flag_and_succeeds() {
        install_test_config();
        let (agent_tx, _agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let mock = MockClient::new(vec![]);
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));
        let manager = agent.tool_context.goal_manager.clone();
        // A pending required human criterion. The acceptance is a human
        // decision; a stale cancel flag from an unrelated turn must not turn it
        // into a cancelled Goal.
        let created = manager
            .create(tact::goal::GoalCreate {
                title: "Acceptance continues".into(),
                objective: "Human text must not leave the goal cancelled".into(),
                criteria: vec![tact::goal::GoalCriterion::new(
                    "reviewed by a person",
                    true,
                    tact::goal::GoalVerificationKind::Human,
                )],
            })
            .await
            .unwrap();
        manager
            .update(
                &created.id,
                created.version,
                tact::goal::GoalUpdate {
                    status: Some(tact::goal::GoalStatus::Queued),
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();
        let queued = manager.get(&created.id).await.unwrap();
        manager
            .update(
                &created.id,
                queued.version,
                tact::goal::GoalUpdate {
                    status: Some(tact::goal::GoalStatus::Running),
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();
        let running = manager.get(&created.id).await.unwrap();
        manager
            .update(
                &created.id,
                running.version,
                tact::goal::GoalUpdate {
                    status: Some(tact::goal::GoalStatus::WaitingUser),
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();

        agent.cancel();
        super::handle_user_command(
            &mut agent,
            UserCommand::AcceptGoal {
                goal_id: created.id.clone(),
                text: "looks good".into(),
            },
            &work_dir,
        )
        .await;

        assert_eq!(
            manager.get(&created.id).await.unwrap().status,
            tact::goal::GoalStatus::Succeeded,
            "a stale cancel flag must not stop a human acceptance"
        );
    }

    #[tokio::test]
    async fn running_an_mcp_prompt_names_a_missing_prompt_name() {
        // The TUI forwards an incomplete `/mcp prompt` on purpose (see the
        // spec's note on arity); naming the missing piece is the driver's job,
        // because only the driver can also say "no such prompt".
        install_test_config();
        let (agent, _work_dir) = build_test_agent(MockClient::new(vec![]), None);

        let error = super::render_mcp_prompt(&agent, "bm", "", std::collections::BTreeMap::new())
            .await
            .expect_err("an empty name cannot be fetched");
        assert!(error.contains("needs a prompt name"), "{error}");
    }

    #[tokio::test]
    async fn running_an_mcp_prompt_on_an_unknown_server_names_it() {
        // An empty router is the honest case here: the fetch must not look like
        // a prompt that composed nothing.
        install_test_config();
        let (agent, _work_dir) = build_test_agent(MockClient::new(vec![]), None);

        let error = super::render_mcp_prompt(
            &agent,
            "nope",
            "getting_started",
            std::collections::BTreeMap::new(),
        )
        .await
        .expect_err("an unknown server is an error, not an empty prompt");
        assert!(error.contains("nope"), "{error}");
        assert!(error.contains("getting_started"), "{error}");
    }

    #[tokio::test]
    async fn set_thinking_budget_changes_the_next_request() {
        install_test_config();
        let mock = MockClient::with_responder(|request, _| {
            assert_eq!(
                request
                    .thinking
                    .as_ref()
                    .map(|thinking| thinking.budget_tokens),
                Some(64_000)
            );
            Ok((vec![text_block("done")], Some(StopReason::EndTurn), None))
        });
        let (mut agent, work_dir) = build_test_agent(mock, None);

        super::handle_user_command(
            &mut agent,
            UserCommand::SetThinkingBudget(64_000),
            &work_dir,
        )
        .await;
        assert_eq!(
            tact::config::settings().agent.thinking_budget,
            64_000,
            "the driver must publish the committed budget"
        );
        super::handle_user_command(
            &mut agent,
            UserCommand::SubmitTask("use the new budget".into()),
            &work_dir,
        )
        .await;
    }

    #[tokio::test]
    async fn set_thinking_budget_emits_model_info_for_status_bar() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));

        super::handle_user_command(
            &mut agent,
            UserCommand::SetThinkingBudget(32_000),
            &work_dir,
        )
        .await;

        let mut saw_model_info = false;
        while let Ok(update) = agent_rx.try_recv() {
            if let AgentUpdate::ModelInfo(params) = update {
                assert_eq!(params.thinking_budget, Some(32_000));
                assert!(params.max_tokens > 32_000);
                saw_model_info = true;
            }
        }
        assert!(
            saw_model_info,
            "SetThinkingBudget must emit ModelInfo so the TUI bar resyncs"
        );
    }

    #[tokio::test]
    async fn set_reasoning_effort_clears_stale_thinking_budget() {
        // Regression: switching an effort-semantic model (openai / deepseek /
        // kimi k3) must not leave a stale thinking budget behind — the bottom
        // bar would otherwise render a meaningless `think high(32K)`.
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));

        super::handle_user_command(
            &mut agent,
            UserCommand::SetThinkingBudget(32_000),
            &work_dir,
        )
        .await;
        super::handle_user_command(
            &mut agent,
            UserCommand::SetReasoningEffort(Some(tact_protocol::ReasoningEffort::High)),
            &work_dir,
        )
        .await;
        // Do not assert on `tact::config::settings()` here: sibling tests call
        // `build_test_agent` / `install_test_config` in parallel and overwrite
        // the process-global settings. The agent's emitted ModelInfo is the
        // non-shared state this regression is about (the status bar resyncs
        // from it), and it carries both fields that must move together.
        let mut last: Option<tact_protocol::ModelCallParams> = None;
        while let Ok(update) = agent_rx.try_recv() {
            if let AgentUpdate::ModelInfo(params) = update {
                last = Some(params);
            }
        }
        let last = last.expect("SetReasoningEffort must emit ModelInfo so the TUI bar resyncs");
        assert_eq!(
            last.reasoning_effort,
            Some(tact_protocol::ReasoningEffort::High)
        );
        assert_eq!(
            last.thinking_budget, None,
            "effort pick must clear stale thinking budget"
        );
    }

    #[tokio::test]
    async fn set_model_publishes_config_after_the_agent_commit() {
        install_test_config();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), None);

        super::handle_user_command(
            &mut agent,
            UserCommand::SetModel("mock-next".into()),
            &work_dir,
        )
        .await;

        assert_eq!(agent.model(), "mock-next");
        assert_eq!(tact::config::settings().llm.model, "mock-next");
        assert_eq!(tact::config::settings().agent.model, "mock-next");
    }

    #[tokio::test]
    async fn query_background_emits_a_popup_listing_when_no_tasks() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));

        super::handle_user_command(&mut agent, UserCommand::QueryBackground(None), &work_dir).await;

        let mut popup = None;
        while let Ok(update) = agent_rx.try_recv() {
            match update {
                AgentUpdate::PopupMarkdown { title, source } => popup = Some((title, source)),
                // The listing is a read-out: it must not land in the transcript.
                AgentUpdate::MdInfo(md) => panic!("background listing must not be MdInfo: {md}"),
                _ => {}
            }
        }
        let (title, source) = popup.expect("QueryBackground must emit PopupMarkdown");
        assert_eq!(title, "⚙️ Background Tasks");
        assert!(source.contains("No background tasks."), "source: {source}");
    }

    #[tokio::test]
    async fn query_background_unknown_id_emits_error() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));

        super::handle_user_command(
            &mut agent,
            UserCommand::QueryBackground(Some("deadbeef".into())),
            &work_dir,
        )
        .await;

        let mut saw_notice = false;
        while let Ok(update) = agent_rx.try_recv() {
            if let AgentUpdate::Info(message) = update {
                assert!(
                    message.contains("Unknown background task"),
                    "message: {message}"
                );
                saw_notice = true;
            }
        }
        assert!(
            saw_notice,
            "QueryBackground with unknown id must emit a notice"
        );
    }

    #[tokio::test]
    async fn mcp_list_emits_the_live_listing_without_reconnecting() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));

        super::handle_user_command(&mut agent, UserCommand::McpList, &work_dir).await;

        let mut saw_md = false;
        while let Ok(update) = agent_rx.try_recv() {
            if let AgentUpdate::MdInfo(md) = update {
                assert!(md.contains("MCP Servers"), "md: {md}");
                saw_md = true;
            }
        }
        assert!(saw_md, "McpList must emit MdInfo with the server listing");
    }

    #[tokio::test]
    async fn hooks_list_emits_the_review_listing() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));

        super::handle_user_command(&mut agent, UserCommand::HooksList, &work_dir).await;

        let mut rendered = None;
        while let Ok(update) = agent_rx.try_recv() {
            if let AgentUpdate::MdInfo(md) = update {
                rendered = Some(md);
            }
        }
        // Both wordings come from `rendering::render_hooks_listing`, so the
        // assertion holds whether or not this machine has hooks configured —
        // what it pins is that `/hooks list` reaches the loader and is shown,
        // rather than being silently dropped by the driver.
        let text = rendered.expect("HooksList must emit MdInfo");
        assert!(
            text.contains("hook(s) configured") || text.contains("No command hooks configured"),
            "unexpected listing: {text}"
        );
    }

    #[tokio::test]
    async fn hooks_trust_without_a_selector_reports_the_refusal() {
        // `trust_hooks` bails *before* touching the review store, so this is the
        // one trust path a test can exercise without writing the developer's
        // real `~/.tact/hooks-state.json`.
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(MockClient::new(vec![]), Some(agent_tx));

        super::handle_user_command(
            &mut agent,
            UserCommand::HooksTrust {
                all: false,
                source: None,
            },
            &work_dir,
        )
        .await;

        let mut message = None;
        while let Ok(update) = agent_rx.try_recv() {
            if let AgentUpdate::Info(text) = update {
                message = Some(text);
            }
        }
        let message = message.expect("a refusal must be reported, not swallowed");
        assert!(message.contains("Hooks trust failed"), "{message}");
        assert!(message.contains("--source"), "{message}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn subagent_finished_notification_is_not_lost_when_parent_finishes() {
        use std::sync::atomic::AtomicUsize;
        use std::time::Duration;

        install_test_config();
        let release = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let release_rx = release.clone();
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let calls_rx = calls.clone();
        let mock = MockClient::with_responder(move |_request, idx| {
            calls_rx.fetch_add(1, Ordering::Relaxed);
            if idx == 0 {
                while !release_rx.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            let text = if idx == 0 { "parent done" } else { "wake done" };
            Ok((vec![text_block(text)], Some(StopReason::EndTurn), None))
        });
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent, work_dir) = build_test_agent(mock, Some(agent_tx));
        // Share the parent's result queue so the test can enqueue the child's
        // summary exactly as the real async child does.
        let pending = agent.pending_subagent_results();
        let (user_cmd_tx, user_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let loop_handle = tokio::spawn(super::run_command_loop(agent, user_cmd_rx, work_dir));

        user_cmd_tx
            .send(UserCommand::SubmitTask("parent task".into()))
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            while calls.load(Ordering::Relaxed) == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("parent task should start");

        // The child enqueues its summary before emitting the notification, so
        // the wake-up turn's drain is guaranteed to see it.
        pending
            .lock()
            .unwrap()
            .push_back(tact::subagent::SubagentResult {
                child_id: "child-1".into(),
                summary: "finished".into(),
                success: true,
            });
        // The notification arrives while the parent turn is still running.
        user_cmd_tx
            .send(UserCommand::SubagentFinishedNotification {
                child_id: "child-1".into(),
                summary: "finished".into(),
                success: true,
            })
            .unwrap();
        release.store(true, Ordering::Relaxed);

        let mut completions = 0;
        let wait_result = tokio::time::timeout(Duration::from_secs(1), async {
            while completions < 2 {
                if let Some(AgentUpdate::TaskComplete(_)) = agent_rx.recv().await {
                    completions += 1;
                }
            }
        })
        .await;
        drop(user_cmd_tx);
        let _ = loop_handle.await;

        wait_result.expect("queued wake-up should run after the parent finishes");
        assert_eq!(completions, 2);
    }

    /// A notification whose result an earlier turn already drained must not
    /// spawn an empty wake-up turn: the summary is already in the parent's
    /// context, so the extra turn would have nothing to review.
    #[tokio::test(flavor = "multi_thread")]
    async fn subagent_notification_with_empty_queue_does_not_wake_parent() {
        use std::sync::atomic::AtomicUsize;
        use std::time::Duration;

        install_test_config();
        let release = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let release_rx = release.clone();
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let calls_rx = calls.clone();
        let mock = MockClient::with_responder(move |_request, _idx| {
            calls_rx.fetch_add(1, Ordering::Relaxed);
            while !release_rx.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok((
                vec![text_block("parent done")],
                Some(StopReason::EndTurn),
                None,
            ))
        });
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent, work_dir) = build_test_agent(mock, Some(agent_tx));
        let (user_cmd_tx, user_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let loop_handle = tokio::spawn(super::run_command_loop(agent, user_cmd_rx, work_dir));

        user_cmd_tx
            .send(UserCommand::SubmitTask("parent task".into()))
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            while calls.load(Ordering::Relaxed) == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("parent task should start");

        // The queue is deliberately left empty: this models a turn that already
        // drained and injected the summary.
        user_cmd_tx
            .send(UserCommand::SubagentFinishedNotification {
                child_id: "child-1".into(),
                summary: "already delivered".into(),
                success: true,
            })
            .unwrap();
        release.store(true, Ordering::Relaxed);

        // Give a wrongly-spawned wake-up turn time to reach the client.
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(user_cmd_tx);
        let _ = loop_handle.await;

        let mut completions = 0;
        while let Ok(update) = agent_rx.try_recv() {
            if let AgentUpdate::TaskComplete(_) = update {
                completions += 1;
            }
        }
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "an empty queue must not trigger a wake-up request"
        );
        assert_eq!(completions, 1, "only the parent turn should complete");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn query_stats_responds_immediately_while_task_runs() {
        use std::time::Duration;

        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        // The responder spins on an AtomicBool until the test releases it — a
        // deterministic "long running LLM call". A serialized QueryStats
        // (awaiting the task) would hang until the release fires.
        let release = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let release_rx = release.clone();
        let mock = MockClient::with_responder(move |_request, _| {
            while !release_rx.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok((vec![text_block("done")], Some(StopReason::EndTurn), None))
        });
        let (agent, work_dir) = build_test_agent(mock, Some(agent_tx));
        let (user_cmd_tx, user_cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        let loop_handle = tokio::spawn(super::run_command_loop(agent, user_cmd_rx, work_dir));

        // Start a task that is now stuck in the responder, then ask for stats.
        user_cmd_tx
            .send(UserCommand::SubmitTask("long task".into()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let start = std::time::Instant::now();
        user_cmd_tx.send(UserCommand::QueryStats).unwrap();

        // The stats snapshot must arrive while the task is still blocked.
        let mut saw_stats = false;
        loop {
            match tokio::time::timeout(Duration::from_millis(300), agent_rx.recv()).await {
                Ok(Some(AgentUpdate::PopupMarkdown { .. })) => {
                    saw_stats = true;
                    break;
                }
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => break,
            }
        }
        assert!(
            saw_stats,
            "expected the stats popup while the task is still running"
        );
        assert!(
            start.elapsed() < Duration::from_millis(450),
            "QueryStats must NOT await the in-flight task"
        );

        // Release the blocked task and let the loop drain.
        release.store(true, std::sync::atomic::Ordering::Relaxed);
        drop(user_cmd_tx);
        let _ = tokio::time::timeout(Duration::from_secs(5), loop_handle)
            .await
            .expect("command loop must finish");
    }

    /// `/background` is answered from the shared manager, so the popup opens
    /// while a turn still owns the Agent — the same guarantee `/stats` has.
    #[tokio::test(flavor = "multi_thread")]
    async fn query_background_responds_immediately_while_task_runs() {
        use std::time::Duration;

        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        // Deterministic "long running LLM call": the responder spins until the
        // test releases it, but never longer than `spin_cap` — a failed
        // assertion below must not leave a blocked worker behind.
        let release = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let release_rx = release.clone();
        let mock = MockClient::with_responder(move |_request, _| {
            let spin_cap = Duration::from_secs(2);
            let deadline = std::time::Instant::now() + spin_cap;
            while !release_rx.load(std::sync::atomic::Ordering::Relaxed)
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok((vec![text_block("done")], Some(StopReason::EndTurn), None))
        });
        let (agent, work_dir) = build_test_agent(mock, Some(agent_tx));
        let (user_cmd_tx, user_cmd_rx) = tokio::sync::mpsc::unbounded_channel();

        let loop_handle = tokio::spawn(super::run_command_loop(agent, user_cmd_rx, work_dir));

        user_cmd_tx
            .send(UserCommand::SubmitTask("long task".into()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let start = std::time::Instant::now();
        user_cmd_tx
            .send(UserCommand::QueryBackground(None))
            .unwrap();

        let mut saw_popup = false;
        loop {
            match tokio::time::timeout(Duration::from_millis(300), agent_rx.recv()).await {
                Ok(Some(AgentUpdate::PopupMarkdown { title, source })) => {
                    assert_eq!(title, "⚙️ Background Tasks");
                    assert!(source.contains("No background tasks."), "source: {source}");
                    saw_popup = true;
                    break;
                }
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => break,
            }
        }
        assert!(
            saw_popup,
            "expected the background popup while the task is still running"
        );
        assert!(
            start.elapsed() < Duration::from_millis(450),
            "QueryBackground must NOT await the in-flight task"
        );

        release.store(true, std::sync::atomic::Ordering::Relaxed);
        drop(user_cmd_tx);
        let _ = tokio::time::timeout(Duration::from_secs(5), loop_handle)
            .await
            .expect("command loop must finish");
    }

    /// The URL must reach the user while the flow is *still* waiting for the
    /// browser, which is exactly what the old buffer-then-flush version broke.
    #[tokio::test]
    async fn auth_progress_reaches_the_user_before_the_flow_finishes() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        use std::time::Duration;

        use super::stream_auth_progress;
        use tokio::sync::mpsc::unbounded_channel;

        let (line_tx, line_rx) = unbounded_channel::<String>();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let finished = Arc::new(AtomicBool::new(false));
        let finished_in_task = Arc::clone(&finished);
        let auth = async move {
            line_tx
                .send("https://example.test/authorize?state=abc".to_string())
                .expect("receiver alive");
            // Block like the real flow does on the loopback callback.
            let _ = release_rx.await;
            finished_in_task.store(true, Ordering::SeqCst);
        };

        let (seen_tx, mut seen_rx) = unbounded_channel::<String>();
        let progress = stream_auth_progress(auth, line_rx, move |line| {
            let _ = seen_tx.send(line);
        });
        tokio::pin!(progress);

        // The line arrives while the flow is still pending.
        let line = tokio::select! {
            line = seen_rx.recv() => line.expect("progress channel open"),
            _ = &mut progress => panic!("flow completed before the URL was released"),
            _ = tokio::time::sleep(Duration::from_millis(500)) => {
                panic!("URL must be emitted without waiting for the callback")
            }
        };
        assert_eq!(line, "https://example.test/authorize?state=abc");
        assert!(
            !finished.load(Ordering::SeqCst),
            "the URL must be emitted before the authorization flow completes"
        );

        release_tx.send(()).expect("auth future alive");
        tokio::time::timeout(Duration::from_millis(500), progress)
            .await
            .expect("flow completes once released");
        assert!(finished.load(Ordering::SeqCst));
    }

    /// A line produced in the same poll that completes the flow must not be
    /// lost to the `select!` race.
    #[tokio::test]
    async fn auth_progress_drains_lines_sent_at_completion() {
        use std::time::Duration;

        use super::stream_auth_progress;
        use tokio::sync::mpsc::unbounded_channel;

        let (line_tx, line_rx) = unbounded_channel::<String>();
        let auth = async move {
            line_tx.send("last".to_string()).expect("receiver alive");
        };

        let (seen_tx, mut seen_rx) = unbounded_channel::<String>();
        tokio::time::timeout(
            Duration::from_millis(500),
            stream_auth_progress(auth, line_rx, move |line| {
                let _ = seen_tx.send(line);
            }),
        )
        .await
        .expect("flow completes");

        assert_eq!(seen_rx.recv().await.as_deref(), Some("last"));
    }

    /// A turn that produced nothing is not a finished task.
    ///
    /// The provider can answer with an empty content array and no stop reason,
    /// which the transport normalises to `end_turn`. `agent_loop` then returns
    /// `Ok(())` like any completed turn, so the driver emitted `TaskComplete`
    /// and both frontends froze the turn as done — the reader saw a finished
    /// task with no answer and no error.
    #[tokio::test]
    async fn an_empty_turn_is_reported_as_a_failure_not_a_completion() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let mock = MockClient::new(vec![(Vec::new(), Some(StopReason::EndTurn))]);
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));

        super::handle_user_command(
            &mut agent,
            UserCommand::SubmitTask("say something".to_string()),
            &work_dir,
        )
        .await;

        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        assert!(
            !updates
                .iter()
                .any(|update| matches!(update, AgentUpdate::TaskComplete(_))),
            "an empty turn must not report the task complete: {updates:?}"
        );
        assert!(
            updates
                .iter()
                .any(|update| matches!(update, AgentUpdate::Error(_))),
            "the reader has to be told the turn produced nothing: {updates:?}"
        );
    }

    /// An empty turn is retried before it is reported.
    ///
    /// The provider can end a turn with nothing to read — a dropped stream, or
    /// a reply that was all reasoning. Freezing there costs the reader a click
    /// on `Try again` for a failure the driver can start over itself, so the
    /// first empty turn sends the protocol's continuation prompt and only a
    /// repeated one reaches the error row.
    #[tokio::test]
    async fn an_empty_turn_is_retried_before_it_is_reported() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let mock = MockClient::new(vec![
            (Vec::new(), Some(StopReason::EndTurn)),
            (
                vec![text_block("the answer after the retry")],
                Some(StopReason::EndTurn),
            ),
        ]);
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));

        super::handle_user_command(
            &mut agent,
            UserCommand::SubmitTask("say something".to_string()),
            &work_dir,
        )
        .await;

        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        assert!(
            !updates
                .iter()
                .any(|update| matches!(update, AgentUpdate::Error(_))),
            "the retry answered, so nothing failed: {updates:?}"
        );
        assert!(
            updates.iter().any(
                |update| matches!(update, AgentUpdate::TaskComplete(text) if text == "the answer after the retry")
            ),
            "the retried turn's answer is the task's answer: {updates:?}"
        );
        assert!(
            agent
                .context()
                .iter()
                .any(|message| tact::extract_text(&message.content)
                    == tact_protocol::TRY_AGAIN_PROMPT),
            "the retry continues the task instead of restarting it: {:?}",
            agent.context()
        );
    }

    /// A model that keeps stopping silently is bounded, then reported.
    ///
    /// The retry is a recovery, not a licence to loop: an empty turn every time
    /// would otherwise spin forever without telling the reader anything.
    #[tokio::test]
    async fn repeated_empty_turns_stop_after_the_retry_budget() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let mock = MockClient::with_responder(|_request, _idx| {
            Ok((Vec::new(), Some(StopReason::EndTurn), None))
        });
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));

        super::handle_user_command(
            &mut agent,
            UserCommand::SubmitTask("say something".to_string()),
            &work_dir,
        )
        .await;

        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        let retries = updates
            .iter()
            .filter(
                |update| matches!(update, AgentUpdate::Info(text) if text.contains("empty turn")),
            )
            .count();
        assert_eq!(retries, 2, "the retry budget is spent once: {updates:?}");
        let error = updates
            .iter()
            .find_map(|update| match update {
                AgentUpdate::Error(AgentErrorKind::Other(message)) => Some(message.clone()),
                _ => None,
            })
            .expect("an exhausted retry budget still reports a failure");
        assert!(
            error.contains("without writing an answer") && error.contains("automatic retries"),
            "the error must say what happened after the retries, got {error:?}"
        );
        assert!(
            !updates
                .iter()
                .any(|update| matches!(update, AgentUpdate::TaskComplete(_))),
            "a silent model never completes the task: {updates:?}"
        );
    }

    /// A provider refusal reaches the frontend as a refusal, not a plain error.
    ///
    /// The kernel turns `stop_reason=refusal` into a typed model error, and the
    /// driver used to flatten every model error into `Other`. That lost the one
    /// fact ACP needs: `refusal` is a protocol stop reason, and T3 renders it
    /// with its own sentence ("the agent refused this request") instead of a
    /// bare failure. The message must still say how to fix it.
    #[tokio::test]
    async fn a_refused_turn_reports_the_refusal_class() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let mock = MockClient::new(vec![(
            vec![text_block("I can't help with that.")],
            Some(StopReason::Refusal),
        )]);
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));

        super::handle_user_command(
            &mut agent,
            UserCommand::SubmitTask("say something refused".to_string()),
            &work_dir,
        )
        .await;

        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        let refused = updates
            .iter()
            .find_map(|update| match update {
                AgentUpdate::Error(AgentErrorKind::Refused(message)) => Some(message.clone()),
                _ => None,
            })
            .expect("a refusal must surface as a refusal class: {updates:?}");
        assert!(
            refused.contains("safety") || refused.contains("refused"),
            "the refusal must say what happened, got {refused:?}"
        );
        assert!(
            !updates
                .iter()
                .any(|update| matches!(update, AgentUpdate::TaskComplete(_))),
            "a refused turn never completes the task: {updates:?}"
        );
    }

    /// A reply cut off by the output limit is not a finished task either.
    ///
    /// `MaxTokens` reaches `Ok(())` through `agent_loop` the same way an empty
    /// turn does, so a reply that broke off mid-sentence reported itself as
    /// handled and the reader had to notice the break by eye.
    #[tokio::test]
    async fn a_truncated_reply_is_reported_as_a_failure_not_a_completion() {
        install_test_config();
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        // Every turn stops on the output limit, so the continuation budget is
        // spent and the kernel reports `MaxTokens`.
        let cut = || {
            (
                vec![ContentBlock::Text {
                    text: "half an ans".to_string(),
                }],
                Some(StopReason::MaxTokens),
            )
        };
        let mock = MockClient::new((0..8).map(|_| cut()).collect());
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));

        super::handle_user_command(
            &mut agent,
            UserCommand::SubmitTask("say something".to_string()),
            &work_dir,
        )
        .await;

        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        assert!(
            !updates
                .iter()
                .any(|update| matches!(update, AgentUpdate::TaskComplete(_))),
            "a cut-off reply must not report the task complete: {updates:?}"
        );
        assert!(
            updates
                .iter()
                .any(|update| matches!(update, AgentUpdate::Error(_))),
            "the reader has to be told the reply was cut: {updates:?}"
        );
    }
    /// A completed edit publishes the next-prompt chips the composer shows.
    /// The rules are pure; this pins the host wiring (turn end → update).
    #[tokio::test]
    async fn a_completed_edit_publishes_next_prompt_suggestions() {
        install_test_config();
        let mock = MockClient::new(vec![
            (
                vec![ContentBlock::ToolUse {
                    id: "write-1".into(),
                    name: "write_file".into(),
                    input: serde_json::json!({"path": "note.txt", "content": "hello"}),
                }],
                Some(StopReason::ToolUse),
            ),
            (vec![text_block("wrote it")], Some(StopReason::EndTurn)),
        ]);
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));

        let outcome =
            crate::turn_runner::run_user_turn(&mut agent, "create note.txt", &work_dir, true).await;
        assert!(matches!(
            outcome,
            crate::turn_runner::TurnOutcome::Completed(_)
        ));

        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        let suggestions = updates
            .iter()
            .find_map(|update| match update {
                AgentUpdate::PromptSuggestions { suggestions } => Some(suggestions.clone()),
                _ => None,
            })
            .expect("a completed turn publishes prompt suggestions");
        assert_eq!(
            suggestions,
            vec!["Run the tests".to_string(), "Review the diff".to_string()]
        );
    }

    #[tokio::test]
    async fn a_repeated_suggestion_is_not_published_twice() {
        install_test_config();
        let edit = |id: &str| {
            (
                vec![ContentBlock::ToolUse {
                    id: id.into(),
                    name: "write_file".into(),
                    input: serde_json::json!({"path": "note.txt", "content": "hello"}),
                }],
                Some(StopReason::ToolUse),
            )
        };
        let mock = MockClient::new(vec![
            edit("write-1"),
            (vec![text_block("wrote it")], Some(StopReason::EndTurn)),
            edit("write-2"),
            (
                vec![text_block("wrote it again")],
                Some(StopReason::EndTurn),
            ),
        ]);
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));

        let first =
            crate::turn_runner::run_user_turn(&mut agent, "create note.txt", &work_dir, true).await;
        assert!(matches!(
            first,
            crate::turn_runner::TurnOutcome::Completed(_)
        ));
        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        let first_suggestions = updates
            .iter()
            .find_map(|update| match update {
                AgentUpdate::PromptSuggestions { suggestions } => Some(suggestions.clone()),
                _ => None,
            })
            .expect("the first turn publishes suggestions");
        assert_eq!(
            first_suggestions,
            vec!["Run the tests".to_string(), "Review the diff".to_string()]
        );

        let second =
            crate::turn_runner::run_user_turn(&mut agent, "create note.txt", &work_dir, true).await;
        assert!(matches!(
            second,
            crate::turn_runner::TurnOutcome::Completed(_)
        ));
        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        let second_suggestions = updates
            .iter()
            .find_map(|update| match update {
                AgentUpdate::PromptSuggestions { suggestions } => Some(suggestions.clone()),
                _ => None,
            })
            .expect("the second turn still publishes a list");
        assert!(
            second_suggestions.is_empty(),
            "suggestions already shown must not repeat: {second_suggestions:?}"
        );
    }

    /// A turn that only answered a question withdraws the previous list
    /// instead of inventing a generic "continue".
    #[tokio::test]
    async fn a_question_only_turn_withdraws_prompt_suggestions() {
        install_test_config();
        let mock = MockClient::new(vec![(
            vec![text_block("it parses the input")],
            Some(StopReason::EndTurn),
        )]);
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));

        let outcome =
            crate::turn_runner::run_user_turn(&mut agent, "what does it do?", &work_dir, true)
                .await;
        assert!(matches!(
            outcome,
            crate::turn_runner::TurnOutcome::Completed(_)
        ));

        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        assert!(
            updates.iter().any(
                |update| matches!(update, AgentUpdate::PromptSuggestions { suggestions } if suggestions.is_empty())
            ),
            "a question-only turn must withdraw suggestions: {updates:?}"
        );
    }

    /// A question-only turn with an open task gets the plan step instead of an
    /// empty list, proving the host queries the session's own task store.
    #[tokio::test]
    async fn an_open_task_becomes_the_next_prompt() {
        install_test_config();
        let mock = MockClient::new(vec![(
            vec![text_block("the answer")],
            Some(StopReason::EndTurn),
        )]);
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut agent, work_dir) = build_test_agent(mock, Some(agent_tx));
        agent.tool_context.session_id = Some("suggest-plan".into());
        agent
            .tool_context
            .task_manager
            .create("wire the composer".into(), None, "suggest-plan".into())
            .await
            .expect("create task");

        let outcome =
            crate::turn_runner::run_user_turn(&mut agent, "what is next?", &work_dir, true).await;
        assert!(matches!(
            outcome,
            crate::turn_runner::TurnOutcome::Completed(_)
        ));

        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        let suggestions = updates
            .iter()
            .find_map(|update| match update {
                AgentUpdate::PromptSuggestions { suggestions } => Some(suggestions.clone()),
                _ => None,
            })
            .expect("a completed turn publishes prompt suggestions");
        assert_eq!(
            suggestions,
            vec!["Continue with “wire the composer”".to_string()]
        );
    }

    /// Model mode asks the active provider for candidates from a compact brief.
    #[tokio::test]
    async fn model_mode_publishes_the_models_candidates() {
        install_test_config();
        let mock = MockClient::new(vec![
            (vec![text_block("done")], Some(StopReason::EndTurn)),
            (
                vec![text_block("Add a test for the parser.")],
                Some(StopReason::EndTurn),
            ),
        ]);
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut config = crate::test_support::default_test_config();
        config.agent.prompt_suggestions_mode = tact::config::PromptSuggestionMode::Model;
        let (mut agent, work_dir) = crate::test_support::build_test_agent_with_config(
            mock,
            Some(agent_tx),
            PermissionMode::Auto,
            &config,
        );

        let outcome =
            crate::turn_runner::run_user_turn(&mut agent, "what next?", &work_dir, true).await;
        assert!(matches!(
            outcome,
            crate::turn_runner::TurnOutcome::Completed(_)
        ));

        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        let suggestions = updates
            .iter()
            .find_map(|update| match update {
                AgentUpdate::PromptSuggestions { suggestions } => Some(suggestions.clone()),
                _ => None,
            })
            .expect("a model-mode turn publishes suggestions");
        assert_eq!(suggestions, vec!["Add a test for the parser".to_string()]);
    }

    /// A session with no suggestion consumer skips the model call entirely.
    #[tokio::test]
    async fn model_mode_without_a_consumer_does_not_call_the_model() {
        install_test_config();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_for_mock = calls.clone();
        let mock = MockClient::with_responder(move |_request, _idx| {
            calls_for_mock.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok((vec![text_block("done")], Some(StopReason::EndTurn), None))
        });
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut config = crate::test_support::default_test_config();
        config.agent.prompt_suggestions_mode = tact::config::PromptSuggestionMode::Model;
        let (agent, work_dir) = crate::test_support::build_test_agent_with_config(
            mock,
            Some(agent_tx),
            PermissionMode::Auto,
            &config,
        );
        let mut agent = agent.with_prompt_suggestions_consumer(false);

        let outcome =
            crate::turn_runner::run_user_turn(&mut agent, "what next?", &work_dir, true).await;
        assert!(matches!(
            outcome,
            crate::turn_runner::TurnOutcome::Completed(_)
        ));
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "no consumer means no extra suggestion call"
        );
        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        let suggestions = updates
            .iter()
            .find_map(|update| match update {
                AgentUpdate::PromptSuggestions { suggestions } => Some(suggestions.clone()),
                _ => None,
            })
            .expect("a disabled session still publishes the withdrawal");
        assert!(suggestions.is_empty());
    }

    /// An unparseable model reply withdraws instead of showing unrelated rules.
    #[tokio::test]
    async fn model_mode_withdraws_on_a_bad_reply() {
        install_test_config();
        let mock = MockClient::new(vec![
            (
                vec![ContentBlock::ToolUse {
                    id: "write-1".into(),
                    name: "write_file".into(),
                    input: serde_json::json!({"path": "note.txt", "content": "hello"}),
                }],
                Some(StopReason::ToolUse),
            ),
            (vec![text_block("wrote it")], Some(StopReason::EndTurn)),
            (vec![text_block("[not json]")], Some(StopReason::EndTurn)),
        ]);
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut config = crate::test_support::default_test_config();
        config.agent.prompt_suggestions_mode = tact::config::PromptSuggestionMode::Model;
        let (mut agent, work_dir) = crate::test_support::build_test_agent_with_config(
            mock,
            Some(agent_tx),
            PermissionMode::Auto,
            &config,
        );

        let outcome =
            crate::turn_runner::run_user_turn(&mut agent, "create note.txt", &work_dir, true).await;
        assert!(matches!(
            outcome,
            crate::turn_runner::TurnOutcome::Completed(_)
        ));

        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        let suggestions = updates
            .iter()
            .find_map(|update| match update {
                AgentUpdate::PromptSuggestions { suggestions } => Some(suggestions.clone()),
                _ => None,
            })
            .expect("a model-mode turn publishes the withdrawal");
        assert!(suggestions.is_empty(), "{suggestions:?}");
    }

    /// The master switch wins over the mode: no rules, no model call.
    #[tokio::test]
    async fn disabled_suggestions_publish_an_empty_list() {
        install_test_config();
        let mock = MockClient::new(vec![
            (
                vec![ContentBlock::ToolUse {
                    id: "write-1".into(),
                    name: "write_file".into(),
                    input: serde_json::json!({"path": "note.txt", "content": "hello"}),
                }],
                Some(StopReason::ToolUse),
            ),
            (vec![text_block("wrote it")], Some(StopReason::EndTurn)),
            (
                vec![text_block("[\"A suggestion that must not appear\"]")],
                Some(StopReason::EndTurn),
            ),
        ]);
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut config = crate::test_support::default_test_config();
        config.agent.prompt_suggestions = false;
        config.agent.prompt_suggestions_mode = tact::config::PromptSuggestionMode::Model;
        let (mut agent, work_dir) = crate::test_support::build_test_agent_with_config(
            mock,
            Some(agent_tx),
            PermissionMode::Auto,
            &config,
        );

        let outcome =
            crate::turn_runner::run_user_turn(&mut agent, "create note.txt", &work_dir, true).await;
        assert!(matches!(
            outcome,
            crate::turn_runner::TurnOutcome::Completed(_)
        ));

        let updates: Vec<AgentUpdate> = std::iter::from_fn(|| agent_rx.try_recv().ok()).collect();
        let suggestions = updates
            .iter()
            .find_map(|update| match update {
                AgentUpdate::PromptSuggestions { suggestions } => Some(suggestions.clone()),
                _ => None,
            })
            .expect("a completed turn publishes suggestions");
        assert!(suggestions.is_empty(), "{suggestions:?}");
    }

    /// A permission-mode change must reach the gate of the turn that is already
    /// running, not wait for it to finish.
    ///
    /// The turn is held open by a `bash` call that sleeps far longer than this
    /// test's deadline, so the mode is flipped while the `Agent` is owned by the
    /// in-flight task — exactly the window where the old fallback arm awaited
    /// the join handle and deferred the change to the turn boundary.
    ///
    /// Without the fix this fails: the mode stays `Auto` until the sleep ends.
    #[tokio::test]
    async fn a_permission_mode_change_reaches_the_running_turn() {
        install_test_config();
        let mock = MockClient::new(vec![
            (
                vec![ContentBlock::ToolUse {
                    id: "bash-1".into(),
                    name: "bash".into(),
                    input: serde_json::json!({ "command": "sleep 6" }),
                }],
                Some(StopReason::ToolUse),
            ),
            (vec![text_block("done")], Some(StopReason::EndTurn)),
        ]);
        let (agent_tx, mut agent_rx) = tokio::sync::mpsc::unbounded_channel();
        let (agent, work_dir) =
            build_test_agent_with_mode(mock, Some(agent_tx), PermissionMode::Auto);

        // Reading through the same handle the loop uses is what makes "did it
        // land?" observable from outside the `Agent`.
        let permissions = agent.permission_handle();
        assert_eq!(permissions.mode(), PermissionMode::Auto);

        let (user_cmd_tx, user_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let loop_handle = tokio::spawn(super::run_command_loop(agent, user_cmd_rx, work_dir));

        user_cmd_tx
            .send(UserCommand::SubmitTask("run the test".into()))
            .unwrap();

        // Wait until the tool actually starts: that proves the `Agent` is owned
        // by the in-flight task, so the fallback arm could not serve this.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut started = false;
        while std::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(200), agent_rx.recv()).await {
                Ok(Some(AgentUpdate::StepStarted { .. })) => {
                    started = true;
                    break;
                }
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => break,
            }
        }
        assert!(started, "the bash call must start before the mode change");

        user_cmd_tx
            .send(UserCommand::SetPermissionMode(PermissionMode::Plan))
            .unwrap();

        // The `sleep 6` still has several seconds to run. Deferring the change to
        // the turn boundary would leave this at `Auto`.
        let deadline = std::time::Instant::now() + Duration::from_millis(2500);
        while std::time::Instant::now() < deadline && permissions.mode() != PermissionMode::Plan {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            permissions.mode(),
            PermissionMode::Plan,
            "the change must land while the turn is still running"
        );

        drop(user_cmd_tx);
        let _ = tokio::time::timeout(Duration::from_secs(30), loop_handle).await;
    }

    #[tokio::test]
    async fn exclusive_set_model_during_active_turn_does_not_starve_ui_response() {
        install_test_config();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        // PermissionMode::Default prompts via RequestSelect before bash runs.
        let mock = MockClient::new(vec![
            (
                vec![ContentBlock::ToolUse {
                    id: "t-perm-1".to_string(),
                    name: "bash".to_string(),
                    input: serde_json::json!({ "command": "rm -f needs_permission.tmp" }),
                }],
                Some(StopReason::ToolUse),
            ),
            (vec![text_block("done")], Some(StopReason::EndTurn)),
        ]);
        let (agent, work_dir) = build_test_agent_with_mode(mock, Some(tx), PermissionMode::Default);
        let (user_cmd_tx, user_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let loop_handle = tokio::spawn(super::run_command_loop(agent, user_cmd_rx, work_dir));

        user_cmd_tx
            .send(UserCommand::SubmitTask("run bash".into()))
            .unwrap();

        let request_id = loop {
            match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
                Ok(Some(AgentUpdate::RequestSelect { request_id, .. })) => break request_id,
                Ok(Some(_)) => continue,
                other => panic!("expected permission RequestSelect, got {other:?}"),
            }
        };

        // Send an exclusive command (`SetModel`) BEFORE answering the prompt.
        // Previously, `driver.rs` blocked on `active.take().await` here and
        // starved the subsequent `UiResponse` forever.
        user_cmd_tx
            .send(UserCommand::SetModel("mock-queued-model".into()))
            .unwrap();
        user_cmd_tx
            .send(UserCommand::UiResponse(tact_protocol::UiResponse::Select {
                request_id,
                choice: Some(0),
            }))
            .unwrap();

        let mut completed = false;
        let mut switched_model = false;
        while !(completed && switched_model) {
            match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
                Ok(Some(AgentUpdate::TaskComplete(text))) if text == "done" => {
                    completed = true;
                }
                Ok(Some(AgentUpdate::ModelInfo(params))) if params.model == "mock-queued-model" => {
                    switched_model = true;
                }
                Ok(Some(_)) => continue,
                other => panic!(
                    "timed out or closed waiting for TaskComplete + ModelInfo (completed={completed}, switched_model={switched_model}): {other:?}"
                ),
            }
        }

        drop(user_cmd_tx);
        let final_agent = tokio::time::timeout(Duration::from_secs(5), loop_handle)
            .await
            .expect("command loop exit timeout")
            .expect("command loop join");
        assert_eq!(final_agent.model(), "mock-queued-model");
    }
}
