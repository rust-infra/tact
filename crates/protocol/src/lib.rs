//! Shared protocol types between the agent runtime and the TUI.
//!
//! [`agent`] defines the runtime messages ([`AgentUpdate`] / [`UserCommand`])
//! exchanged over channels; [`biz`] defines account / quota structures carried
//! inside those messages.
//!
//! State machine transitions: [book/25_chapter_protocol_zh.html](../book/25_chapter_protocol_zh.html).

pub mod agent;
pub mod biz;
pub mod events;
pub mod prompt;
pub mod subagent_transcript;
pub mod tool_output;

pub use agent::{
    AgentErrorKind, AgentUpdate, BackgroundTaskSnapshot, BackgroundTaskStatusSnapshot,
    GoalAcceptanceSnapshot, GoalCriterionSnapshot, GoalCriterionStatusSnapshot, GoalPhaseSnapshot,
    GoalRunBudgetSnapshot, GoalSnapshot, GoalStatusSnapshot, HistoryEntrySnapshot,
    HookItemSnapshot, HookSnapshot, McpPromptArgumentSnapshot, McpPromptSnapshot,
    McpServerSnapshot, McpServerStatusSnapshot, ModelCallParams, PermissionMode, PlanStep,
    StatsSnapshot, StepResult, StepStatus, SubagentRunSnapshot, SubagentStatusSnapshot,
    SurfaceQuery, SurfaceSnapshot, TaskSnapshot, TaskStatusSnapshot, TasksChangeReason,
    ThinkingChunk, TokenUsageInfo, ToolDetailKind, ToolPopupKind, ToolPresentationInfo,
    ToolVisualKind, UiAgentRef, UiRequestOrigin, UiRequestPurpose, UiResponse, UserCommand,
    folded_tool_family_label, mcp_server_name,
};
pub use biz::{
    AccountError, AccountUpdate, BalanceEntry, BalanceInfo, UsageQuotaInfo, UsageQuotaWindow,
};
pub use events::{
    UpdateDispatch, UpdateReceiver, UpdateSendError, UpdateSender, UpdateSink, update_channel,
};
pub use prompt::TRY_AGAIN_PROMPT;
pub use subagent_transcript::{SubagentStep, SubagentStepStatus, SubagentTranscriptEntry};
// `AgentUpdate::Compaction` carries these, so a host that renders the
// lifecycle should not have to depend on the kernel crate to name its states.
pub use tact_agent_api::{CompactionEvent, CompactionKind, CompactionOutcome, CompactionState};
pub use tact_agent_api::{MessagePhase, ReasoningEffort};
pub use tool_output::{
    ToolOutputBuffer, ToolOutputChunk, ToolOutputLine, ToolOutputSpan, ToolOutputStream,
};

/// Format a byte count using human-readable units: B, KB, MB, GB.
///
/// Uses 1024 as the unit base. Values below 1024 are shown as
/// `"<n> B"`; larger values are scaled to the largest fitting unit
/// with one decimal place and trailing ".0" removed.
pub fn format_bytes(bytes: usize) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB"];

    if bytes < 1024 {
        return format!("{} B", bytes);
    }

    let mut size = bytes as f64;
    let mut unit_index = 0;
    while size >= 1024.0 && unit_index < UNITS.len() - 1 {
        size /= 1024.0;
        unit_index += 1;
    }

    let formatted = format!("{:.1}", size);
    if formatted.ends_with(".0") {
        format!(
            "{} {}",
            &formatted[..formatted.len() - 2],
            UNITS[unit_index]
        )
    } else {
        format!("{} {}", formatted, UNITS[unit_index])
    }
}

#[cfg(test)]
mod tests {
    use super::{UsageQuotaWindow, format_bytes};

    #[test]
    fn format_bytes_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(1024 * 1024), "1 MB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1 GB");
        assert_eq!(format_bytes(1024 * 1024 * 1024 * 3), "3 GB");
    }

    #[test]
    fn usage_pct_basic() {
        let w = UsageQuotaWindow {
            label: "week".to_string(),
            limit: Some(100.0),
            remaining: Some(42.0),
            reset_time: None,
        };
        assert!((w.usage_pct().unwrap() - 58.0).abs() < 1e-9);
    }

    #[test]
    fn usage_pct_zero_limit() {
        let w = UsageQuotaWindow {
            label: "week".to_string(),
            limit: Some(0.0),
            remaining: Some(0.0),
            reset_time: None,
        };
        assert_eq!(w.usage_pct(), None);
    }

    #[test]
    fn usage_pct_unlimited_window() {
        let w = UsageQuotaWindow {
            label: "week".to_string(),
            limit: None,
            remaining: Some(42.0),
            reset_time: None,
        };
        assert_eq!(w.usage_pct(), None);
        assert!(w.has_remaining());
    }

    #[test]
    fn usage_pct_caps_at_100() {
        let w = UsageQuotaWindow {
            label: "week".to_string(),
            limit: Some(100.0),
            remaining: Some(-10.0),
            reset_time: None,
        };
        assert!((w.usage_pct().unwrap() - 100.0).abs() < f64::EPSILON);
        assert!(!w.has_remaining());
    }
}
