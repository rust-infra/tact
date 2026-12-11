//! `agent_tui_kit` — a reusable agent-TUI component kit.
//!
//! This crate is the library extracted from Tact's TUI: thinking cards, tool
//! cards, the streaming markdown log, the popup family, task/plan panels, the
//! input box, and the status/bottom bars, wired together by one contract:
//!
//! - **In:** a stream of [`protocol::AgentUpdate`] events from the host's agent.
//! - **Out:** [`bridge::Command`] values sent through the host's
//!   [`bridge::AgentBridge`] implementation.
//!
//! The kit depends only on `tact_protocol` (the types-only wire contract) and
//! the ratatui family. It never depends on a concrete agent.
//!
//! Rendering architecture: `docs/tui_rendering.md`.
//!
//! # Shape
//!
//! [`state::TuiSessionLog`] owns everything an agent update writes — plan,
//! tool cards, stream parse state, status-bar stats, sticky panels — and takes
//! the shared log so a card owns its rows from the moment it exists. Hosts
//! keep the log and paint from the session's typed sub-states; there is no
//! registry, no type erasure, and no event outbox between the two.

pub mod bridge;
pub mod i18n;
pub mod protocol;
pub mod render;
pub mod state;
pub mod theme;
pub mod widgets;

/// Shared-log ownership + model, re-exported at the crate root because hosts
/// build a session over them.
pub use state::{InputMode, LogCoordinator, LogItem, LogItemKind, SystemMsgStyle};

/// A message queued while the agent is busy (Codex-style submit-on-idle).
///
/// Carries both the text shown in the pending block (`display`) and the text
/// dispatched to the agent (`agent_task`) so the host can distinguish
/// display-only decorations from the real prompt.
#[derive(Debug, Clone)]
pub struct PendingMessage {
    /// Text shown in the pending block and later in the user bubble.
    pub display: String,
    /// Text dispatched to the agent as the `SubmitTask` payload.
    pub agent_task: String,
}
