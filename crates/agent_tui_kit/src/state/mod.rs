//! Component state types shared by the kit (thinking, tool, stream, …).
//!
//! Phase 3 moves these out of `crates/tui/src/widgets/state` in cluster order.
//! Each type is pure state + methods — no `App` dependency.

pub mod account;
pub mod activity_region;
pub mod background_panel;
pub mod chrome_hits;
pub mod filtered_list;
pub mod goal_panel;
pub mod log;
pub mod log_scroll;
pub mod mouse_state;
pub mod plan_panel;
pub mod select_popup;
pub mod selection;
pub mod session_log;
pub mod status_bar_state;
pub mod sticky_panel;
pub mod stream_parser;
pub mod stream_state;
pub mod subagent_panel;
pub mod task_dag;
pub mod task_panel;
pub mod thinking;
pub mod tool_group;
pub mod tool_state;
pub mod trajectory;
pub mod ui_types;

pub use account::AccountState;
pub use activity_region::ActivityRegion;
pub use background_panel::BackgroundPanelState;
pub use chrome_hits::{ChromeAction, ChromeHits, SubagentChromeAction};
pub use filtered_list::{FilteredList, clamp_step, contains_ignore_case};
pub use goal_panel::GoalPanelState;
pub use log::{LogCoordinator, LogItem, LogItemKind, SystemMsgStyle, log_indent_at};
pub use log_scroll::{LogGeneration, LogScroll, VisualCacheKey};
pub use mouse_state::{
    FrameHitRegistry, LogHitMap, LogSelection, LogTarget, MouseState, PopupHitRow, PopupTextHit,
    TextPosition,
};
pub use plan_panel::PlanPanel;
pub use select_popup::SelectPopup;
pub use selection::PopupTextSelection;
pub use session_log::{RowShift, SessionEffects, TuiSessionLog};
pub use status_bar_state::StatusBarState;
pub use stream_parser::StreamEvent;
pub use stream_state::StreamState;
pub use subagent_panel::SubagentPanelState;
pub use task_dag::{DEFAULT_DAG_RENDER_WIDTH, TaskDagPopup, render_task_dag_lines};
pub use task_panel::TaskPanelState;
pub use thinking::{
    ActiveThinkingBlock, ThinkingBlock, ThinkingPopup, ThinkingState, find_thinking_at_logical,
};
pub use tool_group::{ToolRun, is_foldable as run_is_foldable, runs as tool_runs};
pub use tool_state::{
    ActiveToolBlock, DiffPopup, SubagentPopup, SubagentTranscript, ToolBlock, ToolSpan, ToolState,
};
pub use trajectory::{
    BucketDensity, TrajectoryKind, TrajectoryLane, TrajectoryLog, TrajectoryRecord,
    TrajectoryRecordId, TrajectoryStatus, TrajectorySummary, bucket_densities, density_glyph,
    format_duration_ms, overview_default_collapsed, turn_marks,
};
pub use ui_types::{
    CodeBlock, CodePopup, FocusedPanel, HistoryEntry, InputMode, MermaidBlock, MermaidPopup,
    MermaidPopupView, SkillEntry, Status, StickyTab, SystemPromptPopup,
};
