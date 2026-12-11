//! Typed accessors into [`App::session`].
//!
//! The session log owns every state an agent update writes; the shell reads
//! and mutates it through these accessors. They are plain field borrows, not
//! registry downcasts, so two different panels can be borrowed at once
//! (`let (tools, thinking) = (app.tools(), app.thinking())`) and the compiler
//! checks it.

use agent_tui_kit::state::{
    BackgroundPanelState, GoalPanelState, PlanPanel, StatusBarState, StreamState,
    SubagentPanelState, TaskPanelState, ThinkingState, ToolState,
};

use crate::widgets::state::App;

impl App {
    pub(crate) fn plan(&self) -> &PlanPanel {
        self.session.plan()
    }

    pub(crate) fn plan_mut(&mut self) -> &mut PlanPanel {
        self.session.plan_mut()
    }

    pub(crate) fn thinking(&self) -> &ThinkingState {
        self.session.thinking()
    }

    pub(crate) fn thinking_mut(&mut self) -> &mut ThinkingState {
        self.session.thinking_mut()
    }

    pub(crate) fn stream(&self) -> &StreamState {
        self.session.stream()
    }

    pub(crate) fn stream_mut(&mut self) -> &mut StreamState {
        self.session.stream_mut()
    }

    pub(crate) fn tools(&self) -> &ToolState {
        self.session.tools()
    }

    pub(crate) fn tools_mut(&mut self) -> &mut ToolState {
        self.session.tools_mut()
    }

    pub(crate) fn status_bar(&self) -> &StatusBarState {
        self.session.status_bar()
    }

    pub(crate) fn status_bar_mut(&mut self) -> &mut StatusBarState {
        self.session.status_bar_mut()
    }

    pub(crate) fn goal_panel(&self) -> &GoalPanelState {
        self.session.goal_panel()
    }

    pub(crate) fn goal_panel_mut(&mut self) -> &mut GoalPanelState {
        self.session.goal_panel_mut()
    }

    pub(crate) fn task_panel(&self) -> &TaskPanelState {
        self.session.task_panel()
    }

    pub(crate) fn task_panel_mut(&mut self) -> &mut TaskPanelState {
        self.session.task_panel_mut()
    }

    pub(crate) fn subagent_panel(&self) -> &SubagentPanelState {
        self.session.subagent_panel()
    }

    pub(crate) fn subagent_panel_mut(&mut self) -> &mut SubagentPanelState {
        self.session.subagent_panel_mut()
    }

    pub(crate) fn background_panel(&self) -> &BackgroundPanelState {
        self.session.background_panel()
    }

    pub(crate) fn background_panel_mut(&mut self) -> &mut BackgroundPanelState {
        self.session.background_panel_mut()
    }
}
