//! Tact — the agent runtime crate.
//!
//! This crate implements the core agent loop: it manages conversation context,
//! dispatches tool calls (native and MCP), enforces permission policies,
//! handles context compaction, and integrates with the TUI frontend for
//! streaming output and user interaction.
//!
//! # Key concepts
//!
//! - [`Agent`] owns the message history, tool router, MCP router, and hooks.
//! - [`AgentRuntime`] carries the Anthropic client, context window state, and
//!   recovery/permission state.
//! - [`Agent::agent_loop`] is the main conversation loop: it sends messages to the LLM,
//!   processes tool-use blocks, applies permissions, and writes results back.
//! - Module [`tool`] defines the [`Tool`] trait, the [`ToolRouter`], and
//!   registers all built-in tools.
//! - Module [`hook`] provides pre/post tool-use and session-start hooks.
//! - Module [`compact`] handles context compaction and transcript persistence.
//! - Module [`permission`] classifies tool risk and enforces approval policies.
//! - Module [`notifications`] sends macOS desktop notifications for task lifecycle events.

pub mod agent;
pub mod background;
pub mod cancel;
pub mod compact;
pub mod config;
pub mod consts;
pub mod goal;
pub mod hook;
pub mod mcp;
pub mod memory;
pub mod notifications;
pub mod permission;
pub(crate) mod pipe_stream;
pub mod plugin;
pub mod prompt;
pub mod recovery;
pub mod runtime;
pub mod sandbox;
pub(crate) mod security;
pub(crate) mod shell;
pub mod skill;
pub mod stats;
pub mod store;
pub mod subagent;
pub mod suggest;
pub mod task;
pub mod team;
pub mod thought;
pub mod tool;
pub mod ui_responder;
pub mod upgrade;
pub mod utils;
pub mod voice;
pub mod worktree;

pub use agent::{Agent, AgentLoopOutcome, AgentLoopStop, AgentRuntime, AgentSystemPrompt};
pub use cancel::{ActivationCancel, CancelController};
/// The neutral transcript vocabulary, re-exported for hosts that read a stored
/// session.
///
/// A resumed transcript carries facts the legacy `Message` shape cannot — most
/// relevantly each tool result's terminal status — so a consumer that restores
/// state from the store needs these types without taking its own dependency on
/// the agent API crate.
pub use tact_agent_api::{
    AgentContentBlock, AgentMessage, AgentRole, MessageOrigin, ToolResultStatus,
};
pub use tact_llm::Tool as ToolSpec;
use tact_llm::{ContentBlock, LlmProvider, MessageContent};

/// Constructs the active LLM client from the installed configuration.
pub async fn get_llm_client() -> anyhow::Result<LlmProvider> {
    tact_llm::get_llm_client().await
}

pub use runtime::activation_view::TactActivationView;

/// Read-only hook projection for one activation.
pub type LoopState<'a> = TactActivationView<'a>;

/// Extracts plain text from a [`MessageContent`] block.
///
/// For `Text` content returns the string directly; for `Blocks` content
/// joins all text blocks with newlines.
pub fn extract_text(content: &MessageContent) -> String {
    match content {
        MessageContent::Text { content } => content.clone(),
        MessageContent::Blocks { content } => content
            .iter()
            .filter_map(|block| {
                if let ContentBlock::Text { text } = block {
                    Some(text.as_str())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}
