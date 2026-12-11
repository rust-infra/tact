//! The markdown payloads behind the reader overlays.
//!
//! Every reader is a pure projection of `DesktopState`: the transcript rows,
//! runtime counters, surfaces, and inspector snapshots already hold the text.
//! Keeping the projection free of the actor lets the off-screen harness render
//! the same payload the effect channel would have delivered.

use std::sync::Arc;

use crate::{
    AccountView, CatalogLocale, DesktopState, ReaderRef, ReaderRequest, RowBody, ToolGroupItem,
    text::localized,
};

/// The keyboard-shortcut reader shown by `/help`.
///
/// It is a free function so the shell's off-screen harness can render the same
/// content without going through the actor's effect channel.
pub fn help_reader(language: CatalogLocale) -> ReaderRequest {
    let primary = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };
    let option = if cfg!(target_os = "macos") {
        "Option"
    } else {
        "Alt"
    };
    let title = localized(language, "Keyboard Shortcuts", "键盘快捷键");
    let markdown = match language {
        CatalogLocale::En => format!(
            "# Keyboard Shortcuts\n\n- {primary}+K Command Center\n- {primary}+B Toggle sessions\n- {primary}+Alt+B Toggle inspector\n- {primary}+Enter Send\n- Esc Close/cancel\n- {primary}+. Stop\n- {primary}+1..5 Inspector tabs\n- {option}+Up/Down Queue navigation\n- Space Toggle multi-select\n- Enter Activate focused control\n- Tab / Shift+Tab Traverse controls"
        ),
        CatalogLocale::Zh => format!(
            "# 键盘快捷键\n\n- {primary}+K 命令中心\n- {primary}+B 切换会话栏\n- {primary}+Alt+B 切换检查器\n- {primary}+Enter 发送\n- Esc 关闭/取消\n- {primary}+. 停止\n- {primary}+1..5 检查器标签\n- {option}+Up/Down 队列导航\n- Space 切换多选项\n- Enter 激活当前控件\n- Tab / Shift+Tab 遍历控件"
        ),
    };
    ReaderRequest {
        title: Arc::from(title),
        markdown: Arc::from(markdown),
    }
}

/// Builds the reader payload for one row or surface.
pub(crate) fn reader_request(state: &DesktopState, reader: ReaderRef) -> ReaderRequest {
    let view = state.reducer.view();
    match reader {
        ReaderRef::ToolOutput(row) | ReaderRef::Diff(row) | ReaderRef::Thinking(row) => {
            for item in view.iter() {
                match (&item.body, item.id == row) {
                    (RowBody::Thinking(thinking), true) => {
                        return ReaderRequest {
                            title: Arc::from(localized(state.language, "Thinking", "思考")),
                            markdown: thinking.markdown.clone(),
                        };
                    }
                    (RowBody::Diff(diff), true) => {
                        return ReaderRequest {
                            title: Arc::from(diff.path.as_deref().unwrap_or(localized(
                                state.language,
                                "Diff",
                                "差异",
                            ))),
                            markdown: diff.patch.clone(),
                        };
                    }
                    (RowBody::ToolGroup(group), _) => {
                        if let Some(tool) = group.items.iter().find_map(|item| match item {
                            ToolGroupItem::Tool(tool) if tool.id == row => Some(tool),
                            _ => None,
                        }) {
                            return ReaderRequest {
                                title: Arc::from(tool.name.as_ref()),
                                markdown: tool.output.detail.clone().unwrap_or_default(),
                            };
                        }
                    }
                    _ => {}
                }
            }
            ReaderRequest {
                title: Arc::from(localized(state.language, "Reader", "阅读器")),
                markdown: Arc::from(localized(
                    state.language,
                    "Nothing to show.",
                    "没有可显示的内容。",
                )),
            }
        }
        ReaderRef::Help => help_reader(state.language),
        ReaderRef::Stats => ReaderRequest {
            title: Arc::from(localized(state.language, "Session Statistics", "会话统计")),
            markdown: Arc::from(format!(
                "{}\n\n{}: {}\n{}: {}",
                localized(state.language, "# Session Statistics", "# 会话统计"),
                localized(state.language, "Turns", "轮次"),
                state.runtime.turns_taken,
                localized(state.language, "Tokens", "Token"),
                state.runtime.usage.total_tokens
            )),
        },
        ReaderRef::TasksDag => {
            let mut markdown = format!(
                "{}\n\n",
                localized(state.language, "# Task DAG", "# 任务 DAG")
            );
            if state.tasks.is_empty() {
                markdown.push_str(localized(
                    state.language,
                    "No tasks in this session.",
                    "此会话中没有任务。",
                ));
            } else {
                for task in &state.tasks {
                    markdown.push_str(&format!(
                        "- **#{} {}** — {}, {}: {}\n",
                        task.id,
                        task.subject,
                        task_status_label(state.language, task.status),
                        localized(state.language, "owner", "负责人"),
                        task.owner
                    ));
                    if !task.blocked_by.is_empty() {
                        markdown.push_str(&format!(
                            "  - {}: {}\n",
                            localized(state.language, "blocked by", "阻塞于"),
                            task.blocked_by
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    }
                }
            }
            ReaderRequest {
                title: Arc::from(localized(state.language, "Task DAG", "任务 DAG")),
                markdown: Arc::from(markdown),
            }
        }
        ReaderRef::History => ReaderRequest {
            title: Arc::from(localized(state.language, "History", "历史")),
            markdown: Arc::from(match &state.surface {
                Some(tact_protocol::SurfaceSnapshot::History(entries)) => {
                    let mut markdown =
                        format!("{}\n\n", localized(state.language, "# History", "# 历史"));
                    for entry in entries {
                        markdown.push_str(&format!(
                            "- **{}** ({}) — {}\n",
                            entry.task, entry.timestamp, entry.summary
                        ));
                    }
                    markdown
                }
                _ => localized(
                    state.language,
                    "History is loading. Run /history again.",
                    "历史正在加载，请再次运行 /history。",
                )
                .to_string(),
            }),
        },
        ReaderRef::Balance => ReaderRequest {
            title: Arc::from(localized(state.language, "Account", "账户")),
            markdown: Arc::from(match &state.account {
                Some(AccountView::Balance { currency, total }) => {
                    format!("{total} {currency}")
                }
                Some(AccountView::UsageQuota { .. }) => {
                    localized(state.language, "Usage quota available", "用量配额可用").to_string()
                }
                Some(AccountView::Error(error)) => error.to_string(),
                None => localized(
                    state.language,
                    "No account snapshot available.",
                    "暂无账户快照。",
                )
                .to_string(),
            }),
        },
        ReaderRef::SystemPrompt => ReaderRequest {
            title: Arc::from(localized(state.language, "System prompt", "系统提示")),
            markdown: Arc::from(match &state.surface {
                Some(tact_protocol::SurfaceSnapshot::SystemPrompt(prompt)) => prompt.clone(),
                _ => localized(
                    state.language,
                    "System prompt is loading. Run /view-system-prompt again.",
                    "系统提示正在加载，请再次运行 /view-system-prompt。",
                )
                .to_string(),
            }),
        },
        ReaderRef::Subagent(child_id) => {
            let summary = state
                .subagents
                .iter()
                .find(|agent| agent.child_id.as_ref() == child_id)
                .map(|agent| {
                    format!(
                        "# {} {}\n\n- {}: {}\n- {}: {} ms\n- {}: {}\n",
                        localized(state.language, "Subagent", "子代理"),
                        agent.child_id,
                        localized(state.language, "Status", "状态"),
                        subagent_status_label(state.language, agent.status),
                        localized(state.language, "Elapsed", "耗时"),
                        agent.elapsed_ms,
                        localized(state.language, "Summary", "摘要"),
                        agent.summary
                    )
                })
                .unwrap_or_else(|| {
                    format!(
                        "# {} {child_id}\n\n{}",
                        localized(state.language, "Subagent", "子代理"),
                        localized(
                            state.language,
                            "No status snapshot available.",
                            "暂无状态快照。"
                        )
                    )
                });
            ReaderRequest {
                title: Arc::from(format!(
                    "{} {child_id}",
                    localized(state.language, "Subagent", "子代理")
                )),
                markdown: Arc::from(summary),
            }
        }
        ReaderRef::Background(task_id) => {
            let markdown = if task_id.is_empty() {
                let mut markdown = format!(
                    "{}\n\n",
                    localized(state.language, "# Background tasks", "# 后台任务")
                );
                if state.background.is_empty() {
                    markdown.push_str(localized(
                        state.language,
                        "No background tasks are running.",
                        "当前没有运行中的后台任务。",
                    ));
                } else {
                    for task in &state.background {
                        markdown.push_str(&format!(
                            "- **{}** `{}` — {}\n",
                            task.id,
                            task.command,
                            background_status_label(state.language, task.status)
                        ));
                    }
                }
                markdown
            } else {
                state
                    .background
                    .iter()
                    .find(|task| task.id.as_ref() == task_id)
                    .map(|task| {
                        format!(
                            "# {} {}\n\n- {}: `{}`\n- {}: {}\n- {}: {}\n- {}: {}\n- {}: {}\n\n```text\n{}\n```",
                            localized(state.language, "Background", "后台"),
                            task.id,
                            localized(state.language, "Command", "命令"),
                            task.command,
                            localized(state.language, "Status", "状态"),
                            background_status_label(state.language, task.status),
                            localized(state.language, "Started", "开始时间"),
                            task.started_at,
                            localized(state.language, "Finished", "结束时间"),
                            task.finished_at
                                .map(|timestamp| timestamp.to_string())
                                .unwrap_or_else(|| "—".to_string()),
                            localized(state.language, "Output path", "输出路径"),
                            task.output_path.as_deref().unwrap_or("—"),
                            task.output_tail
                        )
                    })
                    .unwrap_or_else(|| {
                        format!(
                            "# {} {task_id}\n\n{}",
                            localized(state.language, "Background", "后台"),
                            localized(
                                state.language,
                                "No task snapshot available.",
                                "暂无任务快照。"
                            )
                        )
                    })
            };
            ReaderRequest {
                title: Arc::from(localized(state.language, "Background task", "后台任务")),
                markdown: Arc::from(markdown),
            }
        }
    }
}

/// The whole visible transcript as one markdown document.
pub(crate) fn transcript_markdown(state: &DesktopState) -> String {
    let mut markdown = String::new();
    for row in state.reducer.view().iter() {
        match &row.body {
            RowBody::User(user) => {
                markdown.push_str(&format!("# User\n\n{}\n\n", user.text));
            }
            RowBody::Assistant(assistant) => {
                markdown.push_str(&format!("# Assistant\n\n{}\n\n", assistant.markdown));
            }
            RowBody::Thinking(thinking) => {
                markdown.push_str(&format!(
                    "<details><summary>Thinking</summary>\n\n{}\n\n</details>\n\n",
                    thinking.markdown
                ));
            }
            RowBody::ToolGroup(group) => {
                markdown.push_str("## Tools\n\n");
                for item in group.items.iter() {
                    if let ToolGroupItem::Tool(tool) = item {
                        markdown.push_str(&format!(
                            "- `{}` {}: {}\n",
                            tool.name, tool.arg_summary, tool.output.preview
                        ));
                    }
                }
                markdown.push('\n');
            }
            _ => {}
        }
    }
    markdown
}

fn task_status_label(
    locale: CatalogLocale,
    status: tact_protocol::TaskStatusSnapshot,
) -> &'static str {
    match (locale, status) {
        (CatalogLocale::En, tact_protocol::TaskStatusSnapshot::Pending) => "Pending",
        (CatalogLocale::Zh, tact_protocol::TaskStatusSnapshot::Pending) => "待处理",
        (CatalogLocale::En, tact_protocol::TaskStatusSnapshot::InProgress) => "In progress",
        (CatalogLocale::Zh, tact_protocol::TaskStatusSnapshot::InProgress) => "进行中",
        (CatalogLocale::En, tact_protocol::TaskStatusSnapshot::Completed) => "Completed",
        (CatalogLocale::Zh, tact_protocol::TaskStatusSnapshot::Completed) => "已完成",
    }
}

fn background_status_label(
    locale: CatalogLocale,
    status: tact_protocol::BackgroundTaskStatusSnapshot,
) -> &'static str {
    match (locale, status) {
        (CatalogLocale::En, tact_protocol::BackgroundTaskStatusSnapshot::Running) => "Running",
        (CatalogLocale::Zh, tact_protocol::BackgroundTaskStatusSnapshot::Running) => "运行中",
        (CatalogLocale::En, tact_protocol::BackgroundTaskStatusSnapshot::Completed) => "Completed",
        (CatalogLocale::Zh, tact_protocol::BackgroundTaskStatusSnapshot::Completed) => "已完成",
        (CatalogLocale::En, tact_protocol::BackgroundTaskStatusSnapshot::Error) => "Error",
        (CatalogLocale::Zh, tact_protocol::BackgroundTaskStatusSnapshot::Error) => "错误",
    }
}

fn subagent_status_label(
    locale: CatalogLocale,
    status: tact_protocol::SubagentStatusSnapshot,
) -> &'static str {
    match (locale, status) {
        (CatalogLocale::En, tact_protocol::SubagentStatusSnapshot::Running) => "Running",
        (CatalogLocale::Zh, tact_protocol::SubagentStatusSnapshot::Running) => "运行中",
        (CatalogLocale::En, tact_protocol::SubagentStatusSnapshot::Completed) => "Completed",
        (CatalogLocale::Zh, tact_protocol::SubagentStatusSnapshot::Completed) => "已完成",
        (CatalogLocale::En, tact_protocol::SubagentStatusSnapshot::Failed) => "Failed",
        (CatalogLocale::Zh, tact_protocol::SubagentStatusSnapshot::Failed) => "失败",
        (CatalogLocale::En, tact_protocol::SubagentStatusSnapshot::Cancelled) => "Cancelled",
        (CatalogLocale::Zh, tact_protocol::SubagentStatusSnapshot::Cancelled) => "已取消",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_reader_lists_the_primary_shortcuts() {
        let english = help_reader(CatalogLocale::En);
        assert_eq!(english.title.as_ref(), "Keyboard Shortcuts");
        assert!(english.markdown.contains("Command Center"));
        assert!(english.markdown.contains("Inspector tabs"));

        let chinese = help_reader(CatalogLocale::Zh);
        assert_eq!(chinese.title.as_ref(), "键盘快捷键");
        assert!(chinese.markdown.contains("命令中心"));
    }
}
