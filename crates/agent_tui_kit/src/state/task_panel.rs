//! Sticky task-progress panel state and pure format helpers.

use crate::protocol::{TaskSnapshot, TaskStatusSnapshot};

use crate::i18n::Messages;

#[derive(Debug, Clone)]
pub struct TaskPanelState {
    pub snapshot: Vec<TaskSnapshot>,
    /// Set on first [`AgentUpdate::TasksChanged`] this UI session.
    pub session_seen: bool,
    pub visible: bool,
    pub expanded: bool,
    pub scroll: usize,
    pub max_visible: usize,
}

impl Default for TaskPanelState {
    fn default() -> Self {
        Self {
            snapshot: Vec::new(),
            session_seen: false,
            visible: false,
            expanded: false,
            scroll: 0,
            max_visible: 10,
        }
    }
}

impl TaskPanelState {
    pub fn apply_snapshot(&mut self, tasks: Vec<TaskSnapshot>) {
        self.scroll = 0;
        let was_visible = self.visible;
        self.snapshot = tasks;
        self.session_seen = true;
        self.visible = has_open_items(&self.snapshot);
        if self.visible {
            if !was_visible {
                // Default expanded when the strip first appears (or reappears).
                self.expanded = true;
            }
        } else {
            self.expanded = false;
        }
    }
}

pub fn has_open_items(tasks: &[TaskSnapshot]) -> bool {
    tasks.iter().any(|t| {
        matches!(
            t.status,
            TaskStatusSnapshot::Pending | TaskStatusSnapshot::InProgress
        )
    })
}

pub fn sticky_height(expanded: bool, snapshot: &[TaskSnapshot]) -> usize {
    if !expanded {
        return 1;
    }
    2 + format_grouped_lines(snapshot, 0, 10).len().max(1)
}

pub fn completed_count(tasks: &[TaskSnapshot]) -> usize {
    tasks
        .iter()
        .filter(|t| t.status == TaskStatusSnapshot::Completed)
        .count()
}

/// The task's elapsed label; see [`super::sticky_panel::elapsed_label`].
pub fn format_duration(started_at: Option<i64>, completed_at: Option<i64>) -> Option<String> {
    super::sticky_panel::elapsed_label(started_at, completed_at)
}

pub fn focus_subject(tasks: &[TaskSnapshot]) -> Option<&str> {
    tasks
        .iter()
        .find(|t| t.status == TaskStatusSnapshot::InProgress)
        .or_else(|| {
            tasks
                .iter()
                .filter(|t| t.status == TaskStatusSnapshot::Pending)
                .min_by_key(|t| t.id)
        })
        .map(|t| t.subject.as_str())
}

/// Dependency-tree-free grouped lines: In Progress, Pending. Completed tasks
/// are hidden. In Progress sorts by elapsed time ascending; Pending sorts by
/// task id ascending. Supports scrolling.
pub fn format_grouped_lines(
    tasks: &[TaskSnapshot],
    scroll: usize,
    max_visible: usize,
) -> Vec<String> {
    if tasks.is_empty() {
        return Vec::new();
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;

    let mut in_progress: Vec<&TaskSnapshot> = Vec::new();
    let mut pending: Vec<&TaskSnapshot> = Vec::new();

    for t in tasks {
        match t.status {
            TaskStatusSnapshot::InProgress => in_progress.push(t),
            TaskStatusSnapshot::Pending => pending.push(t),
            TaskStatusSnapshot::Completed => {} // completed tasks are hidden from the sticky
        }
    }

    // Sort: InProgress by elapsed time, Pending by id ascending (queue order).
    in_progress.sort_by_key(|t| {
        let start = t.started_at.unwrap_or(0);
        (now - start).max(0)
    });
    pending.sort_by_key(|t| t.id);

    let mut all_lines: Vec<String> = Vec::new();

    fn push_group(out: &mut Vec<String>, header: &str, items: &[&TaskSnapshot]) {
        if items.is_empty() {
            return;
        }
        out.push(format!("── {} ──", header));
        for t in items {
            let meta_parts: Vec<String> = [
                if t.owner.is_empty() {
                    None
                } else {
                    Some(t.owner.clone())
                },
                if t.blocked_by.is_empty() {
                    None
                } else {
                    let ids: Vec<String> =
                        t.blocked_by.iter().map(|id| format!("#{}", id)).collect();
                    Some(format!("⏳ {}", ids.join(", ")))
                },
                format_duration(t.started_at, t.completed_at).map(|d| format!("⏱ {}", d)),
            ]
            .into_iter()
            .flatten()
            .collect();

            let meta = if meta_parts.is_empty() {
                String::new()
            } else {
                format!("  {}", meta_parts.join("  "))
            };

            out.push(format!(
                "{} #{} {}{}",
                t.status.marker(),
                t.id,
                t.subject,
                meta
            ));
        }
    }

    push_group(&mut all_lines, "In Progress", &in_progress);
    push_group(&mut all_lines, "Pending", &pending);

    super::sticky_panel::scroll_window(all_lines, scroll, max_visible)
}

pub fn format_sticky_title_line(msgs: &Messages, tasks: &[TaskSnapshot]) -> String {
    let done = completed_count(tasks);
    let total = tasks.len();
    let title = msgs.tasks_sticky_title;
    match focus_subject(tasks) {
        Some(subject) => format!("▸ {title} {done}/{total} · {subject}  ▼"),
        None => format!("▸ {title} {done}/{total}  ▼"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(id: u64, status: TaskStatusSnapshot) -> TaskSnapshot {
        TaskSnapshot {
            id,
            subject: format!("task-{id}"),
            status,
            owner: String::new(),
            blocks: Vec::new(),
            blocked_by: Vec::new(),
            ..Default::default()
        }
    }

    #[test]
    fn has_open_items_detects_pending_and_in_progress() {
        assert!(!has_open_items(&[]));
        assert!(has_open_items(&[snap(1, TaskStatusSnapshot::Pending)]));
        assert!(has_open_items(&[snap(1, TaskStatusSnapshot::InProgress)]));
        assert!(!has_open_items(&[snap(1, TaskStatusSnapshot::Completed)]));
    }

    #[test]
    fn sticky_height_collapsed_and_expanded_full() {
        let many: Vec<_> = (0..10)
            .map(|i| snap(i, TaskStatusSnapshot::Pending))
            .collect();
        assert_eq!(sticky_height(false, &many), 1);
        // format_grouped_lines adds 1 header + N items = N+1 lines; sticky_height adds 2 (title + blank)
        assert_eq!(sticky_height(true, &many), 2 + (1 + many.len()));
    }

    #[test]
    fn format_duration_returns_none_for_no_start() {
        assert_eq!(format_duration(None, None), None);
        assert_eq!(format_duration(None, Some(1000)), None);
    }

    #[test]
    fn format_duration_produces_readable_strings() {
        // completed: 100s = 1m 40s
        let started = 1000;
        let completed = 101_000; // 100s later
        let d = format_duration(Some(started), Some(completed));
        assert_eq!(d, Some("1m 40s".into()));

        // 65 minutes
        let completed = 65 * 60 * 1000 + 1000;
        let d = format_duration(Some(1000), Some(completed));
        assert_eq!(d, Some("1h 05m".into()));

        // 30 seconds
        let completed = 31_000;
        let d = format_duration(Some(1000), Some(completed));
        assert_eq!(d, Some("30s".into()));
    }

    #[test]
    fn format_grouped_lines_produces_grouped_output() {
        let ip = TaskSnapshot {
            id: 1,
            subject: "work".into(),
            status: TaskStatusSnapshot::InProgress,
            owner: "alice".into(),
            ..Default::default()
        };
        let pd = TaskSnapshot {
            id: 2,
            subject: "todo".into(),
            status: TaskStatusSnapshot::Pending,
            ..Default::default()
        };
        let done = TaskSnapshot {
            id: 3,
            subject: "done".into(),
            status: TaskStatusSnapshot::Completed,
            owner: "bob".into(),
            ..Default::default()
        };

        let lines = format_grouped_lines(&[pd.clone(), done.clone(), ip.clone()], 0, 10);
        assert!(
            lines.len() >= 3,
            "should have at least 3 content lines, got {}:\n{:#?}",
            lines.len(),
            lines
        );

        // Groups: In Progress, Pending. Completed is hidden.
        let text = lines.join("\n");
        let ip_pos = text.find("In Progress").unwrap();
        let pd_pos = text.find("Pending").unwrap();
        assert!(ip_pos < pd_pos, "InProgress before Pending");
        assert!(
            !text.contains("Completed"),
            "completed group should be hidden"
        );

        // Only non-completed tasks should be present
        assert!(text.contains("#1 work"), "ip task");
        assert!(text.contains("#2 todo"), "pd task");
        assert!(!text.contains("#3 done"), "completed task should be hidden");

        // Owner should show (only alice — bob's task is completed and hidden)
        assert!(text.contains("alice"), "owner alice");
    }

    #[test]
    fn pending_tasks_sort_by_id_ascending() {
        let tasks = vec![
            TaskSnapshot {
                id: 12,
                subject: "twelfth".into(),
                status: TaskStatusSnapshot::Pending,
                created_at: Some(100),
                ..Default::default()
            },
            TaskSnapshot {
                id: 3,
                subject: "third".into(),
                status: TaskStatusSnapshot::Pending,
                created_at: Some(500),
                ..Default::default()
            },
            TaskSnapshot {
                id: 7,
                subject: "seventh".into(),
                status: TaskStatusSnapshot::Pending,
                created_at: Some(300),
                ..Default::default()
            },
        ];

        let text = format_grouped_lines(&tasks, 0, 10).join("\n");
        let third = text.find("#3 third").expect("task 3");
        let seventh = text.find("#7 seventh").expect("task 7");
        let twelfth = text.find("#12 twelfth").expect("task 12");
        assert!(
            third < seventh && seventh < twelfth,
            "pending rows must run by id ascending, regardless of created_at:\n{text}"
        );
    }

    #[test]
    fn focus_subject_picks_the_lowest_pending_id() {
        let tasks = vec![
            snap(9, TaskStatusSnapshot::Pending),
            snap(2, TaskStatusSnapshot::Pending),
        ];
        assert_eq!(focus_subject(&tasks), Some("task-2"));
    }

    #[test]
    fn format_grouped_lines_scroll_caps_at_max_visible() {
        let many: Vec<_> = (0..15)
            .map(|i| TaskSnapshot {
                id: i,
                subject: format!("t-{i}"),
                status: TaskStatusSnapshot::Pending,
                ..Default::default()
            })
            .collect();

        // max_visible = 10
        let lines = format_grouped_lines(&many, 0, 10);
        // 1 group header + 10 task rows + 1 "more" line
        assert!(
            lines.len() <= 12,
            "capped at ~12 lines, got {}",
            lines.len()
        );
        assert!(
            lines.last().unwrap().contains("more"),
            "should show remaining count"
        );
    }
}
