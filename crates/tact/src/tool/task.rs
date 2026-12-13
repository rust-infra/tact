use std::str::FromStr;

use crate::tool::{TaskOperation, ToolMetadata};
use anyhow::Result;
use schemars::JsonSchema;
use serde::Deserialize;
use tool_refactor_macros::tool;

use crate::{
    task::{
        TaskStatus, TaskUpdate, emit_session_tasks_changed, render_task_json, render_task_list,
    },
    tool::ToolContext,
};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TaskCreateInput {
    #[schemars(description = "Short subject for the task.")]
    pub subject: String,
    #[schemars(description = "Optional detailed task description.")]
    pub description: Option<String>,
}

pub const TASK_CREATE_METADATA: ToolMetadata = ToolMetadata::task_write(
    "task_create",
    "Create a new persistent task. Use at the start of multi-step work (3+ steps) to record the plan.",
    "📋 Task",
    TaskOperation::Create,
);

#[tool]
/// # Errors
///
/// Returns an error if the task manager fails to create the task
/// (e.g., storage error).
pub async fn task_create(ctx: ToolContext, input: TaskCreateInput) -> Result<String> {
    let description = input
        .description
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let session_id = ctx.session_id.clone().unwrap_or_default();
    let task = match ctx.active_goal_id.clone() {
        // A Goal activation's tasks belong to that Goal: the runner reads
        // `list_for_goal` for context and the panel, and the binding is the
        // only Goal identity the model can be trusted to use.
        Some(goal_id) => {
            ctx.task_manager
                .create_for_goal(input.subject, description, session_id, goal_id)
                .await?
        }
        None => {
            ctx.task_manager
                .create(input.subject, description, session_id)
                .await?
        }
    };
    let listed = ctx.task_manager.list().await.unwrap_or_default();
    emit_session_tasks_changed(
        &ctx.events,
        listed,
        ctx.session_id.as_deref(),
        tact_protocol::TasksChangeReason::Created,
    );
    render_task_json(&task)
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TaskGetInput {
    #[schemars(description = "Task id to fetch.")]
    pub task_id: u64,
}

pub const TASK_GET_METADATA: ToolMetadata = ToolMetadata::task_read(
    "task_get",
    "Get full details of a task by ID.",
    "📋 Task",
    TaskOperation::Get,
);

#[tool]
/// # Errors
///
/// Returns an error if the task ID does not exist.
pub async fn task_get(ctx: ToolContext, input: TaskGetInput) -> Result<String> {
    let task = ctx.task_manager.get(input.task_id).await?;
    render_task_json(&task)
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TaskListInput {}

pub const TASK_LIST_METADATA: ToolMetadata = ToolMetadata::task_read(
    "task_list",
    "List all tasks with status summary. Use to recover the plan after compaction or a restart.",
    "📋 Task",
    TaskOperation::List,
);

#[tool]
/// # Errors
///
/// Returns an error if the task manager fails to retrieve the task list.
pub async fn task_list(ctx: ToolContext, _input: TaskListInput) -> Result<String> {
    Ok(render_task_list(ctx.task_manager.list().await?))
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TaskUpdateInput {
    #[schemars(description = "Task id to update.")]
    pub task_id: u64,
    #[schemars(description = "Optional status: pending, in_progress, completed, or deleted.")]
    pub status: Option<String>,
    #[schemars(description = "Optional owner or teammate name.")]
    pub owner: Option<String>,
    #[serde(rename = "addBlockedBy", default)]
    #[schemars(description = "Task ids that block this task.")]
    pub add_blocked_by: Vec<u64>,
    #[serde(rename = "addBlocks", default)]
    #[schemars(description = "Task ids blocked by this task.")]
    pub add_blocks: Vec<u64>,
}

pub const TASK_UPDATE_METADATA: ToolMetadata = ToolMetadata::task_write(
    "task_update",
    "Update a task's status, owner, or dependencies. Mark a task in_progress before starting it and completed when done.",
    "📋 Task",
    TaskOperation::Update,
);

#[tool]
/// # Errors
///
/// Returns an error if:
/// - The status string is invalid (must be one of: pending, in_progress, completed, or deleted).
/// - The task ID does not exist.
/// - The task manager fails to update the task.
pub async fn task_update(ctx: ToolContext, input: TaskUpdateInput) -> Result<String> {
    let status = input
        .status
        .as_deref()
        .map(TaskStatus::from_str)
        .transpose()
        .map_err(|_| {
            anyhow::anyhow!("Invalid status. Use pending, in_progress, completed, or deleted")
        })?;

    let task = ctx
        .task_manager
        .update(
            input.task_id,
            TaskUpdate {
                status,
                owner: input.owner,
                add_blocked_by: input.add_blocked_by,
                add_blocks: input.add_blocks,
            },
        )
        .await?;
    let listed = ctx.task_manager.list().await.unwrap_or_default();
    emit_session_tasks_changed(
        &ctx.events,
        listed,
        ctx.session_id.as_deref(),
        tact_protocol::TasksChangeReason::Updated,
    );
    render_task_json(&task)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::{ToolRouter, test_support::test_context};
    use tact_protocol::{AgentUpdate, TasksChangeReason, UpdateSink};

    #[tokio::test]
    async fn task_create_strips_empty_description() {
        let router = ToolRouter::new().route(TaskCreateTool).unwrap();
        let context = test_context("task_create_strips_empty_description");

        let output = router
            .call(
                &context,
                "task_create",
                serde_json::json!({
                    "subject": "No description",
                    "description": "   "
                }),
            )
            .await
            .unwrap();

        assert!(output.contains("\"subject\": \"No description\""));
        assert!(!output.contains("\"description\""));
    }

    #[tokio::test]
    async fn task_create_links_the_active_goal() {
        let router = ToolRouter::new().route(TaskCreateTool).unwrap();
        let mut context = test_context("task_create_links_the_active_goal");
        let goal = context
            .goal_manager
            .create(crate::goal::GoalCreate {
                title: "linked goal".into(),
                objective: "keep the task graph on the Goal".into(),
                criteria: vec![crate::goal::GoalCriterion::required("done")],
            })
            .await
            .unwrap();
        context.active_goal_id = Some(goal.id.clone());

        let created = router
            .call(
                &context,
                "task_create",
                serde_json::json!({ "subject": "linked task" }),
            )
            .await
            .unwrap();
        let id: u64 = serde_json::from_str::<serde_json::Value>(&created)
            .unwrap()
            .get("id")
            .unwrap()
            .as_u64()
            .unwrap();

        let task = context.task_manager.get(id).await.unwrap();
        assert_eq!(task.goal_id.as_deref(), Some(goal.id.as_str()));
        assert_eq!(
            context
                .task_manager
                .list_for_goal(&goal.id)
                .await
                .unwrap()
                .len(),
            1,
            "the Goal context and panel can now see the task"
        );
    }

    #[tokio::test]
    async fn task_update_rejects_invalid_status() {
        let router = ToolRouter::new()
            .route(TaskCreateTool)
            .unwrap()
            .route(TaskUpdateTool)
            .unwrap();
        let context = test_context("task_update_rejects_invalid_status");

        let created = router
            .call(
                &context,
                "task_create",
                serde_json::json!({ "subject": "Bad status" }),
            )
            .await
            .unwrap();
        let id: u64 = serde_json::from_str::<serde_json::Value>(&created)
            .unwrap()
            .get("id")
            .unwrap()
            .as_u64()
            .unwrap();

        let error = router
            .call(
                &context,
                "task_update",
                serde_json::json!({
                    "task_id": id,
                    "status": "not_a_status"
                }),
            )
            .await
            .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("Invalid status. Use pending, in_progress, completed, or deleted")
        );
    }

    #[tokio::test]
    async fn task_create_emits_tasks_changed() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let router = ToolRouter::new().route(TaskCreateTool).unwrap();
        let mut context = test_context("task_create_emits");
        context.events = UpdateSink::for_ui(tx);

        router
            .call(
                &context,
                "task_create",
                serde_json::json!({ "subject": "Ship panel" }),
            )
            .await
            .unwrap();

        let update = rx.try_recv().expect("TasksChanged");
        match update {
            AgentUpdate::TasksChanged { tasks, reason } => {
                assert!(matches!(reason, TasksChangeReason::Created));
                assert_eq!(tasks.len(), 1);
                assert_eq!(tasks[0].subject, "Ship panel");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn task_update_emits_tasks_changed_and_filters_deleted() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let router = ToolRouter::new()
            .route(TaskCreateTool)
            .unwrap()
            .route(TaskUpdateTool)
            .unwrap();
        let mut context = test_context("task_update_emits");
        context.events = UpdateSink::for_ui(tx.clone());

        let created = router
            .call(
                &context,
                "task_create",
                serde_json::json!({ "subject": "Temp" }),
            )
            .await
            .unwrap();
        let _ = rx.try_recv();
        let id: u64 = serde_json::from_str::<serde_json::Value>(&created)
            .unwrap()
            .get("id")
            .unwrap()
            .as_u64()
            .unwrap();

        context.events = UpdateSink::for_ui(tx);
        router
            .call(
                &context,
                "task_update",
                serde_json::json!({
                    "task_id": id,
                    "status": "deleted"
                }),
            )
            .await
            .unwrap();

        let update = rx.try_recv().expect("TasksChanged after update");
        match update {
            AgentUpdate::TasksChanged { tasks, reason } => {
                assert!(matches!(reason, TasksChangeReason::Updated));
                assert!(tasks.is_empty(), "deleted tasks omitted from snapshot");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// A task tool publishes only the calling session's tasks.
    ///
    /// `task_manager.list()` is workspace-global, so publishing it verbatim
    /// would show one session another's tasks — the regression this pins.
    #[tokio::test]
    async fn task_tools_publish_only_the_calling_sessions_tasks() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let router = ToolRouter::new().route(TaskCreateTool).unwrap();
        let mut context = test_context("task_create_scopes_to_session");
        context.events = UpdateSink::for_ui(tx.clone());

        // One task created under another session's identity, then one of ours.
        context.session_id = Some("other-session".to_string());
        router
            .call(
                &context,
                "task_create",
                serde_json::json!({ "subject": "theirs" }),
            )
            .await
            .unwrap();
        let _ = rx.try_recv();

        context.session_id = Some("mine".to_string());
        router
            .call(
                &context,
                "task_create",
                serde_json::json!({ "subject": "mine" }),
            )
            .await
            .unwrap();

        let update = rx.try_recv().expect("TasksChanged");
        match update {
            AgentUpdate::TasksChanged { tasks, .. } => {
                assert_eq!(
                    tasks
                        .iter()
                        .map(|task| task.subject.as_str())
                        .collect::<Vec<_>>(),
                    vec!["mine"],
                    "the other session's task is not published"
                );
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn task_list_does_not_emit_tasks_changed() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let router = ToolRouter::new()
            .route(TaskCreateTool)
            .unwrap()
            .route(TaskListTool)
            .unwrap();
        let mut context = test_context("task_list_no_emit");
        context.events = UpdateSink::for_ui(tx.clone());
        let _ = router
            .call(
                &context,
                "task_create",
                serde_json::json!({ "subject": "x" }),
            )
            .await
            .unwrap();
        while rx.try_recv().is_ok() {}

        context.events = UpdateSink::for_ui(tx);
        router
            .call(&context, "task_list", serde_json::json!({}))
            .await
            .unwrap();
        assert!(rx.try_recv().is_err(), "task_list must not emit");
    }
}
