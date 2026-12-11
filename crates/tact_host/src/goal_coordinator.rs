//! Durable Goal coordination for host sessions.
//!
//! Concentrates Goal recovery, lease reconciliation, snapshot projection,
//! steering, unified pause/cancel stop requests, question-answer routing,
//! activation resume, and human acceptance behind one host module.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::Result;
use chrono::Utc;
use tact::{
    Agent,
    goal::{
        Goal, GoalCreate, GoalCriterion, GoalCriterionStatus, GoalEvent, GoalEventKind,
        GoalEventSource, GoalEvidenceUpdate, GoalPhase, GoalStatus, GoalUpdate, GoalVerification,
        GoalVerificationKind, GoalVerifier, SharedGoalManager, new_event_id,
    },
    store::goal_store::GoalStoreError,
    task::{SharedTaskManager, TaskStatus},
};
use tact_protocol::{
    AgentErrorKind, AgentUpdate, GoalAcceptanceSnapshot, GoalCriterionSnapshot,
    GoalCriterionStatusSnapshot, GoalPhaseSnapshot, GoalRunBudgetSnapshot, GoalSnapshot,
    GoalStatusSnapshot, UpdateSink,
};

use crate::goal_runner::{GoalLimits, GoalRunner};

/// How often the command loop re-checks whether a Goal run lost its holder.
pub(crate) const GOAL_RECONCILE_INTERVAL: Duration = Duration::from_secs(15);

/// Stop action requested against a non-terminal Goal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalStopKind {
    /// Non-terminal pause (`/goal pause`).
    Pause,
    /// Terminal cancellation (`/goal cancel`).
    Cancel,
}

/// Resolved `[goal]` budgets, falling back to built-in defaults when settings
/// are not installed.
pub(crate) fn goal_limits() -> GoalLimits {
    tact::config::try_settings()
        .map(|settings| GoalLimits::from_settings(&settings.goal))
        .unwrap_or_default()
}

fn session_goal_runner(
    goal_manager: &SharedGoalManager,
    limits: GoalLimits,
    session_id: Option<&str>,
    events: &UpdateSink,
) -> GoalRunner {
    let runner = GoalRunner::new(goal_manager.clone(), limits).with_ui(events.ui().cloned());
    match session_id {
        Some(session_id) => runner.with_owner(format!("tact-host:{session_id}")),
        None => runner,
    }
}

/// Reconcile durable Goal/run state once at startup before serving commands.
pub(crate) async fn recover_interrupted_goals(agent: &Agent) {
    let runner = session_goal_runner(
        &agent.tool_context.goal_manager,
        goal_limits(),
        agent.session_id(),
        agent.events(),
    );
    match runner.recover_interrupted().await {
        Ok(recovered) => {
            for run in recovered {
                agent.emit_update(AgentUpdate::Info(format!(
                    "🎯 recovered interrupted run {}; goal {} paused (this session ran the recovery)",
                    run.id, run.goal_id
                )));
            }
        }
        Err(error) => agent.emit_update(AgentUpdate::Info(format!(
            "⚠ Goal recovery failed; goal state may be stale: {error:#}"
        ))),
    }
}

/// Reclaim runs whose lease holder died while this host session is up.
pub(crate) async fn reconcile_goal_runs(
    goal_manager: &SharedGoalManager,
    task_manager: &SharedTaskManager,
    limits: GoalLimits,
    events: &UpdateSink,
    session_id: Option<&str>,
    failure_reported: &AtomicBool,
) {
    let runner = session_goal_runner(goal_manager, limits, session_id, events);
    match runner.reconcile_dead_runs().await {
        Ok(recovered) => {
            failure_reported.store(false, Ordering::Relaxed);
            if recovered.is_empty() {
                return;
            }
            events.send(AgentUpdate::Info(format!(
                "🎯 Goal reconciliation reclaimed {} interrupted run(s); the Goal panel shows which",
                recovered.len()
            )));
            emit_goals_changed(goal_manager, task_manager, limits, events).await;
        }
        Err(error) => {
            if !failure_reported.swap(true, Ordering::Relaxed) {
                events.send(AgentUpdate::Info(format!(
                    "⚠ Goal reconciliation failed; goal state may be stale: {error:#}"
                )));
            }
        }
    }
}

/// Spawn one non-blocking reconciliation pass off the command loop.
pub(crate) fn spawn_goal_reconcile(
    goal_manager: &SharedGoalManager,
    task_manager: &SharedTaskManager,
    limits: GoalLimits,
    events: &UpdateSink,
    session_id: Option<String>,
    failure_reported: Arc<AtomicBool>,
) {
    let goal_manager = goal_manager.clone();
    let task_manager = task_manager.clone();
    let events = events.clone();
    tokio::spawn(async move {
        reconcile_goal_runs(
            &goal_manager,
            &task_manager,
            limits,
            &events,
            session_id.as_deref(),
            &failure_reported,
        )
        .await;
    });
}

fn goal_status_snapshot(status: GoalStatus) -> GoalStatusSnapshot {
    match status {
        GoalStatus::Draft => GoalStatusSnapshot::Draft,
        GoalStatus::Queued => GoalStatusSnapshot::Queued,
        GoalStatus::Running => GoalStatusSnapshot::Running,
        GoalStatus::WaitingUser => GoalStatusSnapshot::WaitingUser,
        GoalStatus::WaitingPermission => GoalStatusSnapshot::WaitingPermission,
        GoalStatus::Paused => GoalStatusSnapshot::Paused,
        GoalStatus::Verifying => GoalStatusSnapshot::Verifying,
        GoalStatus::Succeeded => GoalStatusSnapshot::Succeeded,
        GoalStatus::Failed => GoalStatusSnapshot::Failed,
        GoalStatus::Cancelled => GoalStatusSnapshot::Cancelled,
    }
}

fn goal_phase_snapshot(phase: GoalPhase) -> GoalPhaseSnapshot {
    match phase {
        GoalPhase::Planning => GoalPhaseSnapshot::Planning,
        GoalPhase::Execution => GoalPhaseSnapshot::Execution,
        GoalPhase::Verification => GoalPhaseSnapshot::Verification,
    }
}

fn criterion_status_snapshot(status: GoalCriterionStatus) -> GoalCriterionStatusSnapshot {
    match status {
        GoalCriterionStatus::Pending => GoalCriterionStatusSnapshot::Pending,
        GoalCriterionStatus::Passed => GoalCriterionStatusSnapshot::Passed,
        GoalCriterionStatus::Rejected => GoalCriterionStatusSnapshot::Rejected,
    }
}

pub(crate) async fn goal_snapshots(
    goal_manager: &SharedGoalManager,
    task_manager: &SharedTaskManager,
    limits: GoalLimits,
) -> Result<Vec<GoalSnapshot>> {
    goal_snapshots_with(goal_manager, task_manager, limits, false).await
}

pub(crate) async fn goal_snapshots_with(
    goal_manager: &SharedGoalManager,
    task_manager: &SharedTaskManager,
    limits: GoalLimits,
    include_archived: bool,
) -> Result<Vec<GoalSnapshot>> {
    let running_by_goal: HashMap<_, _> = goal_manager
        .list_running_runs()
        .await?
        .into_iter()
        .map(|run| (run.goal_id.clone(), run))
        .collect();
    let mut snapshots = Vec::new();
    for goal in goal_manager.list().await? {
        if goal.is_archived() && !include_archived {
            continue;
        }
        let tasks = task_manager.list_for_goal(&goal.id).await?;
        let wait_reason = if matches!(
            goal.status,
            GoalStatus::WaitingUser | GoalStatus::WaitingPermission | GoalStatus::Paused
        ) {
            let status_reason = goal_manager
                .latest_event_with_status(&goal.id, goal.status)
                .await?
                .and_then(|event| event.payload);
            if goal.status == GoalStatus::WaitingUser {
                let question = goal_manager
                    .latest_event_of_kind(&goal.id, GoalEventKind::NeedsUser)
                    .await?;
                let last_running = goal_manager
                    .latest_event_with_status(&goal.id, GoalStatus::Running)
                    .await?;
                match (question, last_running) {
                    (Some(question), Some(running))
                        if question.occurred_at >= running.occurred_at =>
                    {
                        question.payload.or(status_reason)
                    }
                    (Some(question), None) => question.payload.or(status_reason),
                    _ => status_reason,
                }
            } else {
                status_reason
            }
        } else {
            None
        };
        let criteria: Vec<_> = goal
            .criteria
            .iter()
            .map(|criterion| GoalCriterionSnapshot {
                id: criterion.id.clone(),
                description: criterion.description.clone(),
                required: criterion.required,
                human: criterion.verification_kind == GoalVerificationKind::Human,
                status: criterion_status_snapshot(criterion.status),
                evidence_count: criterion.evidence.len(),
            })
            .collect();
        let required = goal.criteria.iter().filter(|criterion| criterion.required);
        let acceptance = GoalAcceptanceSnapshot {
            required: required.clone().count(),
            passed: required
                .clone()
                .filter(|criterion| criterion.status == GoalCriterionStatus::Passed)
                .count(),
            pending: required
                .clone()
                .filter(|criterion| criterion.status == GoalCriterionStatus::Pending)
                .count(),
            rejected: required
                .filter(|criterion| criterion.status == GoalCriterionStatus::Rejected)
                .count(),
        };
        let run_budget = running_by_goal
            .get(&goal.id)
            .map(|run| GoalRunBudgetSnapshot {
                turns_used: run.turns_used.min(u32::MAX as u64) as u32,
                turn_limit: limits.max_turns,
                tool_calls_used: run.tool_calls_used.min(u32::MAX as u64) as u32,
                elapsed_ms: run.elapsed_ms,
                wall_clock_limit_ms: limits.max_elapsed.as_millis().min(u64::MAX as u128) as u64,
            });
        let archived = goal.is_archived();
        snapshots.push(GoalSnapshot {
            id: goal.id.clone(),
            title: goal.title,
            objective: goal.objective,
            status: goal_status_snapshot(goal.status),
            phase: goal_phase_snapshot(goal.phase),
            criteria,
            task_total: tasks.len(),
            task_completed: tasks
                .iter()
                .filter(|task| task.status == TaskStatus::Completed)
                .count(),
            wait_reason,
            acceptance,
            run_budget,
            archived,
        });
    }
    Ok(snapshots)
}

pub(crate) async fn emit_goals_changed(
    goal_manager: &SharedGoalManager,
    task_manager: &SharedTaskManager,
    limits: GoalLimits,
    events: &UpdateSink,
) {
    match goal_snapshots(goal_manager, task_manager, limits).await {
        Ok(goals) => {
            events.send(AgentUpdate::GoalsChanged { goals });
        }
        Err(error) => emit_goal_error(events, format!("Goal snapshot failed: {error:#}")),
    }
}

pub(crate) async fn list_goals(
    goal_manager: &SharedGoalManager,
    task_manager: &SharedTaskManager,
    limits: GoalLimits,
    events: &UpdateSink,
    include_archived: bool,
) {
    match goal_snapshots_with(goal_manager, task_manager, limits, include_archived).await {
        Ok(goals) => {
            if goals.is_empty() {
                events.send(AgentUpdate::Info("(no goals)".to_string()));
            }
            events.send(AgentUpdate::GoalsChanged { goals });
        }
        Err(error) => emit_goal_error(events, format!("Goal snapshot failed: {error:#}")),
    }
}

pub(crate) async fn create_goal(
    agent: &mut Agent,
    title: String,
    objective: String,
    criteria: Vec<String>,
) -> Option<String> {
    let criteria = criteria
        .into_iter()
        .map(|description| GoalCriterion::new(description, true, GoalVerificationKind::Human))
        .collect::<Vec<_>>();
    match agent
        .tool_context
        .goal_manager
        .create(GoalCreate {
            title,
            objective,
            criteria,
        })
        .await
    {
        Ok(goal) => {
            let criteria_note = if goal.has_required_criteria() {
                ""
            } else {
                " - no acceptance criteria: completion will be self-attested"
            };
            emit_goals_changed(
                &agent.tool_context.goal_manager,
                &agent.tool_context.task_manager,
                goal_limits(),
                agent.events(),
            )
            .await;
            agent.events().send(AgentUpdate::Info(format!(
                "🎯 Goal {} created ({}) - starting run{criteria_note}",
                goal.id, goal.title,
            )));
            Some(goal.id)
        }
        Err(error) => {
            emit_goal_error(agent.events(), format!("Goal creation failed: {error:#}"));
            None
        }
    }
}

pub(crate) async fn set_goal_archived(
    goal_manager: &SharedGoalManager,
    task_manager: &SharedTaskManager,
    limits: GoalLimits,
    events: &UpdateSink,
    goal_id: &str,
    archived: bool,
) {
    let goal = match goal_manager.get(goal_id).await {
        Ok(goal) => goal,
        Err(error) => {
            emit_goal_error(events, format!("Goal {goal_id} not found: {error:#}"));
            return;
        }
    };
    if archived && !goal.status.is_terminal() {
        emit_goal_error(
            events,
            format!(
                "Goal {goal_id} is {:?}; only a finished Goal can be archived",
                goal.status
            ),
        );
        return;
    }
    if goal.is_archived() == archived {
        events.send(AgentUpdate::Info(format!(
            "Goal {goal_id} is {}",
            if archived {
                "already archived"
            } else {
                "not archived"
            }
        )));
        return;
    }
    let kind = if archived {
        GoalEventKind::Archived
    } else {
        GoalEventKind::Unarchived
    };
    let event = goal_event(
        &goal,
        kind,
        None,
        format!("{kind} by user"),
        GoalEventSource::User,
    );
    match goal_manager
        .update(
            goal_id,
            goal.version,
            GoalUpdate {
                archived: Some(archived),
                ..GoalUpdate::default()
            },
            Some(event),
            None,
        )
        .await
    {
        Ok(updated) => {
            emit_goals_changed(goal_manager, task_manager, limits, events).await;
            events.send(AgentUpdate::Info(format!(
                "🎯 Goal {} {kind} ({})",
                updated.id, updated.title
            )));
        }
        Err(error) => {
            emit_goal_error(events, format!("Goal {goal_id} {kind} failed: {error:#}"));
        }
    }
}

pub(crate) async fn show_goal(
    goal_manager: &SharedGoalManager,
    task_manager: &SharedTaskManager,
    limits: GoalLimits,
    goal_id: &str,
    events: &UpdateSink,
) {
    match goal_snapshots_with(goal_manager, task_manager, limits, true).await {
        Ok(goals) => {
            let selected = goals.iter().find(|goal| goal.id == goal_id).cloned();
            events.send(AgentUpdate::GoalsChanged {
                goals: goals
                    .iter()
                    .filter(|goal| !goal.archived)
                    .cloned()
                    .collect(),
            });
            match selected {
                Some(goal) => {
                    let criteria = if goal.criteria.is_empty() {
                        "- (none)".to_string()
                    } else {
                        goal.criteria
                            .iter()
                            .map(|criterion| {
                                format!(
                                    "- {:?}: {}{}",
                                    criterion.status,
                                    criterion.description,
                                    if criterion.required {
                                        " (required)"
                                    } else {
                                        ""
                                    }
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    events.send(AgentUpdate::PopupMarkdown {
                        title: format!("Goal: {}", goal.title),
                        source: format!(
                            "**ID:** `{}`\n\n**Status:** `{:?}` / `{:?}`{}\n\n{}\n\n**Tasks:** {}/{}\n\n**Acceptance:** {}/{} passed\n\n{}",
                            goal.id,
                            goal.status,
                            goal.phase,
                            if goal.archived { "\n\n**Archived:** yes" } else { "" },
                            goal.objective,
                            goal.task_completed,
                            goal.task_total,
                            goal.acceptance.passed,
                            goal.acceptance.required,
                            criteria
                        ),
                    });
                }
                None => emit_goal_error(events, format!("Goal {goal_id} not found")),
            }
        }
        Err(error) => emit_goal_error(events, format!("Goal show failed: {error:#}")),
    }
}

pub(crate) fn goal_event(
    goal: &Goal,
    kind: GoalEventKind,
    status: Option<GoalStatus>,
    payload: String,
    source: GoalEventSource,
) -> GoalEvent {
    GoalEvent {
        id: new_event_id(),
        goal_id: goal.id.clone(),
        run_id: None,
        kind,
        source,
        status,
        outcome: None,
        payload: Some(payload),
        occurred_at: Utc::now(),
    }
}

fn emit_goal_error(events: &UpdateSink, message: String) {
    events.send(AgentUpdate::Error(AgentErrorKind::Other(message)));
}

pub(crate) async fn steer_goal(
    goal_manager: &SharedGoalManager,
    task_manager: &SharedTaskManager,
    events: &UpdateSink,
    requested: Option<&str>,
    text: &str,
) {
    let text = text.trim();
    if text.is_empty() {
        emit_goal_error(events, "Goal steering text must not be empty".to_string());
        return;
    }
    let goals = match goal_manager.list().await {
        Ok(goals) => goals,
        Err(error) => {
            emit_goal_error(events, format!("Goal steering failed: {error:#}"));
            return;
        }
    };

    let resolved = match requested {
        Some(prefix) => match unique_goal_matching(&goals, prefix) {
            Ok(Some(goal)) if !goal.status.is_terminal() => Ok((goal, text.to_string())),
            Ok(Some(goal)) => Err(format!(
                "Goal {} is terminal ({:?}); there is nothing left to steer",
                goal.id, goal.status
            )),
            Ok(None) => Err(format!("Goal {prefix} not found")),
            Err(count) => Err(format!(
                "Goal id prefix {prefix} matches {count} goals; type more characters"
            )),
        },
        None => {
            let mut parts = text.splitn(2, char::is_whitespace);
            let first = parts.next().unwrap_or_default();
            let rest = parts.next().unwrap_or_default().trim();
            match unique_goal_matching(&goals, first) {
                Ok(Some(goal)) if !rest.is_empty() && !goal.status.is_terminal() => {
                    Ok((goal, rest.to_string()))
                }
                Ok(Some(_)) => Err("goal steering text must not be empty".to_string()),
                Err(count) => Err(format!(
                    "Goal id prefix {first} matches {count} goals; type more characters"
                )),
                Ok(None) => match implicit_steer_target(&goals) {
                    Ok(Some(goal)) => Ok((goal, text.to_string())),
                    Ok(None) => {
                        Err("no running Goal to steer; use /goal steer <goal-id> <text>"
                            .to_string())
                    }
                    Err(count) => Err(format!(
                        "{count} goals are open and none is uniquely running; use /goal steer <goal-id> <text>"
                    )),
                },
            }
        }
    };
    let (goal, instruction) = match resolved {
        Ok(pair) => pair,
        Err(message) => {
            emit_goal_error(events, message);
            return;
        }
    };

    match goal_manager
        .append_event(goal_event(
            goal,
            GoalEventKind::Steering,
            None,
            instruction,
            GoalEventSource::User,
        ))
        .await
    {
        Ok(_) => {
            emit_goals_changed(goal_manager, task_manager, goal_limits(), events).await;
        }
        Err(error) => emit_goal_error(
            events,
            format!("Goal {} steering failed: {error:#}", goal.id),
        ),
    }
}

pub(crate) fn unique_goal_matching<'a>(
    goals: &'a [Goal],
    prefix: &str,
) -> Result<Option<&'a Goal>, usize> {
    let mut matches = goals
        .iter()
        .filter(|goal| goal.id == prefix || goal.id.starts_with(prefix));
    match (matches.next(), matches.next()) {
        (None, _) => Ok(None),
        (Some(goal), None) => Ok(Some(goal)),
        (Some(_), Some(_)) => {
            let count = goals
                .iter()
                .filter(|goal| goal.id == prefix || goal.id.starts_with(prefix))
                .count();
            Err(count)
        }
    }
}

pub(crate) fn implicit_steer_target(goals: &[Goal]) -> Result<Option<&Goal>, usize> {
    let running: Vec<&Goal> = goals
        .iter()
        .filter(|goal| goal.status == GoalStatus::Running)
        .collect();
    match running.len() {
        1 => Ok(Some(running[0])),
        0 => {
            let open: Vec<&Goal> = goals
                .iter()
                .filter(|goal| !goal.status.is_terminal())
                .collect();
            match open.len() {
                0 => Ok(None),
                1 => Ok(Some(open[0])),
                count => Err(count),
            }
        }
        count => Err(count),
    }
}

/// The shared host state one goal stop needs.
///
/// Borrowed rather than cloned: the stop only reads the managers and sends on
/// the sinks, so owning them would copy six `Arc`s per keypress.
pub(crate) struct GoalStopHost<'a> {
    pub goal_manager: &'a SharedGoalManager,
    pub task_manager: &'a SharedTaskManager,
    pub limits: GoalLimits,
    pub events: &'a UpdateSink,
    pub cancel_flag: &'a Arc<tact::CancelController>,
}

fn is_active_run_error(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<GoalStoreError>(),
            Some(GoalStoreError::ActiveRunExists)
        )
    })
}

/// Unified active-run-safe stop request for `/goal pause` and `/goal cancel`.
///
/// Records a durable stop-request event when an activation is currently running
/// (or races to start before the status write commits), interrupting the local
/// cancel controller only when this host session owns that activation.
///
/// The host handles travel as one value: the two intents differ only in
/// `stop_kind`, and a bespoke six-handle argument list made every new handle a
/// two-call-site edit with a silent mis-order waiting to happen.
pub(crate) async fn request_goal_stop(
    host: &GoalStopHost<'_>,
    goal_id: &str,
    interrupt_local: bool,
    stop_kind: GoalStopKind,
) {
    let GoalStopHost {
        goal_manager,
        task_manager,
        limits,
        events,
        cancel_flag,
    } = *host;
    let goal = match goal_manager.get(goal_id).await {
        Ok(goal) => goal,
        Err(error) => {
            emit_goal_error(events, format!("Goal {goal_id} not found: {error:#}"));
            return;
        }
    };

    match stop_kind {
        GoalStopKind::Pause => {
            if goal.status.is_terminal() {
                emit_goal_error(
                    events,
                    format!(
                        "Goal {goal_id} is already {:?}; nothing to pause",
                        goal.status
                    ),
                );
                return;
            }
            if goal.status == GoalStatus::Paused {
                events.send(AgentUpdate::Info(format!(
                    "Goal {goal_id} is already paused"
                )));
                return;
            }
        }
        GoalStopKind::Cancel => {
            if goal.status.is_terminal() {
                events.send(AgentUpdate::Info(format!(
                    "Goal {goal_id} is already {:?}",
                    goal.status
                )));
                return;
            }
        }
    }

    let (verb, past, request_event_kind, target_status, active_notice) = match stop_kind {
        GoalStopKind::Pause => (
            "pause",
            "paused",
            GoalEventKind::PauseRequested,
            GoalStatus::Paused,
            format!(
                "🎯 Goal {goal_id} pause requested; stopping the current run at the next safe point"
            ),
        ),
        GoalStopKind::Cancel => (
            "cancel",
            "cancelled",
            GoalEventKind::CancelRequested,
            GoalStatus::Cancelled,
            format!("🎯 Goal {goal_id} cancel requested; stopping the current run"),
        ),
    };
    let payload = format!("{past} by user");

    let runs = match goal_manager.list_running_runs().await {
        Ok(runs) => runs,
        Err(error) => {
            emit_goal_error(events, format!("Goal {goal_id} {verb} failed: {error:#}"));
            return;
        }
    };
    let target_active = runs.iter().any(|run| run.goal_id == goal.id);

    let append_active_request = || async {
        match goal_manager
            .append_event(goal_event(
                &goal,
                request_event_kind,
                None,
                payload.clone(),
                GoalEventSource::User,
            ))
            .await
        {
            Ok(_) => {
                if interrupt_local {
                    cancel_flag.cancel();
                }
                events.send(AgentUpdate::Info(active_notice.clone()));
                true
            }
            Err(error) => {
                emit_goal_error(
                    events,
                    format!("Goal {goal_id} {verb} request failed: {error:#}"),
                );
                false
            }
        }
    };

    if target_active {
        if !append_active_request().await {
            return;
        }
    } else {
        match goal_manager
            .update(
                &goal.id,
                goal.version,
                GoalUpdate {
                    status: Some(target_status),
                    ..GoalUpdate::default()
                },
                Some(goal_event(
                    &goal,
                    GoalEventKind::StatusChanged,
                    Some(target_status),
                    payload.clone(),
                    GoalEventSource::User,
                )),
                None,
            )
            .await
        {
            Ok(_) => {
                events.send(AgentUpdate::Info(format!("🎯 Goal {goal_id} {past}")));
            }
            Err(error) if is_active_run_error(&error) => {
                if !append_active_request().await {
                    return;
                }
            }
            Err(error) => {
                emit_goal_error(events, format!("Goal {goal_id} {verb} failed: {error:#}"));
            }
        }
    }
    emit_goals_changed(goal_manager, task_manager, limits, events).await;
}

async fn update_goal_status(
    agent: &Agent,
    goal_id: &str,
    status: GoalStatus,
    reason: &str,
) -> bool {
    let manager = &agent.tool_context.goal_manager;
    let result = async {
        let goal = manager.get(goal_id).await?;
        manager
            .update(
                goal_id,
                goal.version,
                GoalUpdate {
                    status: Some(status),
                    ..GoalUpdate::default()
                },
                Some(goal_event(
                    &goal,
                    GoalEventKind::StatusChanged,
                    Some(status),
                    reason.into(),
                    GoalEventSource::Runner,
                )),
                None,
            )
            .await
    }
    .await;
    match result {
        Ok(_) => {
            emit_goals_changed(
                manager,
                &agent.tool_context.task_manager,
                goal_limits(),
                agent.events(),
            )
            .await;
            true
        }
        Err(error) => {
            emit_goal_error(
                agent.events(),
                format!("Goal {goal_id} status update failed: {error:#}"),
            );
            false
        }
    }
}

pub(crate) async fn goal_awaiting_answer(manager: &SharedGoalManager) -> Option<String> {
    let goals = manager.list().await.ok()?;
    let mut waiting = Vec::new();
    for goal in goals
        .iter()
        .filter(|goal| goal.status == GoalStatus::WaitingUser)
    {
        let question = manager
            .latest_event_of_kind(&goal.id, GoalEventKind::NeedsUser)
            .await
            .ok()
            .flatten();
        let Some(question) = question else {
            continue;
        };
        let asked_since_running = match manager
            .latest_event_with_status(&goal.id, GoalStatus::Running)
            .await
            .ok()
            .flatten()
        {
            Some(running) => question.occurred_at >= running.occurred_at,
            None => true,
        };
        if asked_since_running {
            waiting.push(goal.id.clone());
        }
    }
    (waiting.len() == 1).then(|| waiting.remove(0))
}

pub(crate) async fn answer_goal(agent: &mut Agent, goal_id: &str, text: &str) {
    let manager = agent.tool_context.goal_manager.clone();
    if let Ok(goal) = manager.get(goal_id).await {
        let _ = manager
            .append_event(goal_event(
                &goal,
                GoalEventKind::UserAnswer,
                None,
                text.to_string(),
                GoalEventSource::User,
            ))
            .await;
    }
    agent.events().send(AgentUpdate::Info(format!(
        "🎯 Goal {goal_id} was waiting for input — recorded your reply as the answer and resuming"
    )));
    resume_goal(agent, goal_id).await;
}

pub(crate) async fn resume_goal(agent: &mut Agent, goal_id: &str) {
    let goal = match agent.tool_context.goal_manager.get(goal_id).await {
        Ok(goal) => goal,
        Err(error) => {
            emit_goal_error(
                agent.events(),
                format!("Goal {goal_id} not found: {error:#}"),
            );
            return;
        }
    };
    let original_status = goal.status;
    if matches!(
        goal.status,
        GoalStatus::Paused | GoalStatus::WaitingUser | GoalStatus::WaitingPermission
    ) && !update_goal_status(agent, goal_id, GoalStatus::Running, "resumed by user").await
    {
        return;
    }
    agent.begin_user_turn();
    let runner = GoalRunner::new(agent.tool_context.goal_manager.clone(), goal_limits());
    if let Err(error) = runner.run_once(agent, goal_id).await {
        emit_goal_error(
            agent.events(),
            format!("Goal {goal_id} activation failed: {error:#}"),
        );
        if matches!(
            original_status,
            GoalStatus::Paused | GoalStatus::WaitingUser | GoalStatus::WaitingPermission
        ) {
            let manager = &agent.tool_context.goal_manager;
            if let Ok(current) = manager.get(goal_id).await
                && current.status == GoalStatus::Running
                && manager
                    .list_running_runs()
                    .await
                    .map(|runs| !runs.iter().any(|run| run.goal_id == current.id))
                    .unwrap_or(false)
            {
                let _ = manager
                    .update(
                        goal_id,
                        current.version,
                        GoalUpdate {
                            status: Some(GoalStatus::Paused),
                            ..GoalUpdate::default()
                        },
                        Some(goal_event(
                            &current,
                            GoalEventKind::StatusChanged,
                            Some(GoalStatus::Paused),
                            "activation could not start; restored paused".into(),
                            GoalEventSource::Runner,
                        )),
                        None,
                    )
                    .await;
            }
        }
    }
    emit_goals_changed(
        &agent.tool_context.goal_manager,
        &agent.tool_context.task_manager,
        goal_limits(),
        agent.events(),
    )
    .await;
}

pub(crate) async fn accept_goal(agent: &mut Agent, goal_id: &str, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        emit_goal_error(
            agent.events(),
            format!("Goal {goal_id} acceptance text must not be empty"),
        );
        return;
    }
    let manager = agent.tool_context.goal_manager.clone();
    let goal = match manager.get(goal_id).await {
        Ok(goal) => goal,
        Err(error) => {
            emit_goal_error(
                agent.events(),
                format!("Goal {goal_id} not found: {error:#}"),
            );
            return;
        }
    };
    let active_run = match manager.list_running_runs().await {
        Ok(runs) => runs.iter().any(|run| run.goal_id == goal.id),
        Err(error) => {
            emit_goal_error(
                agent.events(),
                format!("Goal {goal_id} acceptance failed: {error:#}"),
            );
            return;
        }
    };
    let acceptable = matches!(goal.status, GoalStatus::WaitingUser | GoalStatus::Paused)
        || (goal.status == GoalStatus::Running && !active_run);
    if !acceptable {
        let suffix = if active_run {
            " (an activation is in flight)"
        } else {
            ""
        };
        emit_goal_error(
            agent.events(),
            format!(
                "Goal {goal_id} is {:?}{suffix}; acceptance requires waiting_user, paused, or an idle running Goal",
                goal.status
            ),
        );
        return;
    }
    let evidence: Vec<_> = goal
        .criteria
        .iter()
        .filter(|criterion| {
            criterion.required && !criterion.has_valid_evidence(goal.criteria_version)
        })
        .map(|criterion| GoalEvidenceUpdate {
            criterion_id: criterion.id.clone(),
            value: text.to_string(),
        })
        .collect();
    if evidence.is_empty() {
        let hint = if goal.has_required_criteria() {
            "already accepted, or none pending"
        } else {
            "a Goal without acceptance criteria completes on its own"
        };
        emit_goal_error(
            agent.events(),
            format!("Goal {goal_id} has no pending required criterion ({hint})"),
        );
        return;
    }
    let first = GoalUpdate {
        evidence,
        status: matches!(goal.status, GoalStatus::WaitingUser | GoalStatus::Paused)
            .then_some(GoalStatus::Running),
        ..GoalUpdate::default()
    };
    let mut candidate = goal.clone();
    if let Err(error) = candidate.update(first.clone()) {
        emit_goal_error(
            agent.events(),
            format!("Goal {goal_id} acceptance failed: {error:#}"),
        );
        return;
    }
    let verification = GoalVerifier::verify(&candidate);
    let mut updates = vec![(
        first,
        goal_event(
            &goal,
            GoalEventKind::UserAccepted,
            Some(GoalStatus::Running),
            text.to_string(),
            GoalEventSource::User,
        ),
    )];
    if verification == GoalVerification::Verified {
        updates.push((
            GoalUpdate {
                status: Some(GoalStatus::Verifying),
                ..GoalUpdate::default()
            },
            goal_event(
                &candidate,
                GoalEventKind::StatusChanged,
                Some(GoalStatus::Verifying),
                "human acceptance verified".into(),
                GoalEventSource::Runner,
            ),
        ));
        updates.push((
            GoalUpdate {
                status: Some(GoalStatus::Succeeded),
                ..GoalUpdate::default()
            },
            goal_event(
                &candidate,
                GoalEventKind::StatusChanged,
                Some(GoalStatus::Succeeded),
                "accepted by user".into(),
                GoalEventSource::Runner,
            ),
        ));
    }
    if let Err(error) = manager
        .update_chain(goal_id, goal.version, updates, None)
        .await
    {
        emit_goal_error(
            agent.events(),
            format!("Goal {goal_id} acceptance failed: {error:#}"),
        );
        return;
    }

    match verification {
        GoalVerification::Verified => {
            agent.emit_update(AgentUpdate::Info(format!(
                "🎯 Goal {goal_id} accepted — succeeded"
            )));
        }
        GoalVerification::Rejected { .. } => {
            agent.begin_user_turn();
            let runner = GoalRunner::new(manager.clone(), goal_limits());
            if let Err(error) = runner.run_once(agent, goal_id).await {
                emit_goal_error(
                    agent.events(),
                    format!("Goal {goal_id} continuation failed: {error:#}"),
                );
            }
        }
        GoalVerification::NeedsUser { .. } => {
            emit_goal_error(
                agent.events(),
                format!("Goal {goal_id} still needs additional human acceptance"),
            );
        }
    }
    emit_goals_changed(
        &manager,
        &agent.tool_context.task_manager,
        goal_limits(),
        agent.events(),
    )
    .await;
}
