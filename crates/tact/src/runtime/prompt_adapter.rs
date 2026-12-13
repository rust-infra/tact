//! Product-owned system-prompt assembly for kernel activations.
//!
//! This adapter owns prompt-only state (skills, memory, instruction files, the
//! directory snapshot, and MCP instructions). It has no transcript, cursor,
//! persistence, usage, or event authority.

use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use anyhow::{Context as _, Result};
use tact_agent_api::{AgentContentBlock, AgentMessage, ContextView};

use crate::{
    ToolSpec,
    agent::{assemble_agents_md_prompt, cached_md_section, load_dynamic_context},
    compact::{
        BLOCK_OVERHEAD_TOKENS, IMAGE_TOKEN_ESTIMATE, MESSAGE_OVERHEAD_TOKENS, approx_text_tokens,
        context_pressure_advisory,
    },
    config::AgentSettings,
    mcp::McpCatalogHandle,
    memory::MEMORY_GUIDANCE,
    memory::MemoryManager,
    prompt::{SystemPrompt, responses_prompt_template},
    skill::{SharedSkillRegistry, catalog_budget_chars, lock_skills},
    task::TASK_PLANNING_GUIDANCE,
};

/// Prompt sections cached for the lifetime of one logical agent.
#[derive(Debug, Default, Clone)]
pub(crate) struct PromptCaches {
    pub(crate) directory_snapshot: Option<String>,
    pub(crate) agents_md: Option<String>,
}

struct PromptState {
    caches: PromptCaches,
}

/// Product prompt assembler injected into `TactContextPolicy`.
pub(crate) struct SystemPromptAssembler {
    static_prompt: Option<String>,
    responses_prompt: bool,
    workdir: PathBuf,
    settings: AgentSettings,
    skill_registry: SharedSkillRegistry,
    memory_manager: Arc<Mutex<MemoryManager>>,
    mcp: McpCatalogHandle,
    tool_names: HashSet<String>,
    state: Mutex<PromptState>,
}

impl SystemPromptAssembler {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        static_prompt: Option<String>,
        responses_prompt: bool,
        workdir: PathBuf,
        settings: AgentSettings,
        skill_registry: SharedSkillRegistry,
        memory_manager: Arc<Mutex<MemoryManager>>,
        mcp: McpCatalogHandle,
        tools: &[ToolSpec],
        caches: PromptCaches,
    ) -> Self {
        Self {
            static_prompt,
            responses_prompt,
            workdir,
            settings,
            skill_registry,
            memory_manager,
            mcp,
            tool_names: tools.iter().map(|tool| tool.name.clone()).collect(),
            state: Mutex::new(PromptState { caches }),
        }
    }

    #[cfg(test)]
    pub(crate) fn static_text(prompt: impl Into<String>) -> Self {
        Self {
            static_prompt: Some(prompt.into()),
            responses_prompt: false,
            workdir: PathBuf::new(),
            settings: crate::config::test_support::resolved_config().agent,
            skill_registry: Arc::new(Mutex::new(crate::skill::SkillRegistry::new(
                Vec::<PathBuf>::new(),
            ))),
            memory_manager: Arc::new(Mutex::new(MemoryManager::new(PathBuf::new()))),
            mcp: McpCatalogHandle::new(crate::mcp::MCPToolRouter::new()),
            tool_names: HashSet::new(),
            state: Mutex::new(PromptState {
                caches: PromptCaches::default(),
            }),
        }
    }

    pub(crate) fn build(&self, state: &ContextView<'_>) -> Result<String> {
        self.build_with_mode(state, true)
    }

    pub(crate) fn build_with_mode(
        &self,
        state: &ContextView<'_>,
        assembled: bool,
    ) -> Result<String> {
        if let Some(prompt) = &self.static_prompt {
            return Ok(prompt.clone());
        }

        let mut prompt_builder = SystemPrompt::builder();
        if self.responses_prompt {
            prompt_builder.template(responses_prompt_template());
        }
        prompt_builder
            .role(format!(
                "You are a coding agent operating in {}.",
                self.workdir.display()
            ))
            .guidelines([
                "Try to understand how to complete the task well before completing it.",
            ])
            .constraints([
                "Think step by step",
                "Think before you act; respond with your thoughts before calling tools",
                "Do not make up any assumptions, use tools to get the information you need",
                "Use the provided tools to interact with the system and accomplish the task",
                "If you are stuck, or otherwise cannot complete the task, respond with your thoughts and stop",
                "If the task is completed, or otherwise cannot continue, like requiring user feedback, stop.",
                "Always end your response with a visible text conclusion; never exit after thinking alone without a text block — even a single-sentence summary of your reasoning result is enough.",
                "When editing files, always re-read the file first if its content may have changed since you last read it",
                "If a tool result was truncated and you need the details, re-run the relevant tool (e.g., read_file)",
                "For small edits to existing files, prefer edit_file over write_file; use write_file only for new files or complete rewrites",
            ]);
        if let Some(guidance) = self.task_planning_guidance() {
            prompt_builder.task_planning(guidance);
        }
        if !assembled {
            return prompt_builder
                .build()?
                .to_prompt()
                .render()
                .context("failed to render system prompt");
        }
        let memory = if self.settings.memory_enabled {
            self.load_memory_prompt()?
        } else {
            String::new()
        };
        let memory_guidance = if self.settings.memory_enabled {
            MEMORY_GUIDANCE.trim()
        } else {
            ""
        };
        let advisory = self.context_advisory(state);
        let mut prompt_state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let agents_md = cached_md_section(&mut prompt_state.caches.agents_md, || {
            assemble_agents_md_prompt(&self.workdir, &self.settings.instruction_sources)
        });
        let dynamic_context = load_dynamic_context(
            &self.workdir,
            &mut prompt_state.caches.directory_snapshot,
            self.settings.snapshot_max_items,
            &self.settings.model,
            advisory,
        );

        let prompt = prompt_builder
            .skills_available({
                let registry = lock_skills(&self.skill_registry);
                if self.settings.skill_body_auto_inject {
                    registry.describe_available_with_body()
                } else {
                    registry.describe_available_bounded(
                        catalog_budget_chars(self.settings.model_context_window),
                        self.settings.skill_description_cap,
                    )
                }
            })
            .memory(memory)
            .additional(agents_md)
            .mcp_instructions(self.mcp.instructions_block())
            .dynamic_context(dynamic_context)
            .memory_guidance(memory_guidance)
            .build()?;

        prompt
            .to_prompt()
            .render()
            .context("failed to render system prompt")
    }

    pub(crate) fn caches(&self) -> PromptCaches {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .caches
            .clone()
    }

    /// Task-planning guidance is only useful when the model can actually call
    /// the task tools; subagents and custom toolsets must not pay for it.
    fn task_planning_guidance(&self) -> Option<&'static str> {
        self.tool_names
            .contains("task_create")
            .then_some(TASK_PLANNING_GUIDANCE)
    }

    fn context_advisory(&self, state: &ContextView<'_>) -> Option<String> {
        if !self.tool_names.contains("spawn_subagent") {
            return None;
        }
        let context_tokens = state
            .last_token_total
            .map(usize::try_from)
            .transpose()
            .ok()
            .flatten()
            .filter(|tokens| *tokens > 0)
            .unwrap_or_else(|| estimate_agent_context_tokens(state.transcript));
        context_pressure_advisory(
            context_tokens,
            state.capabilities.known_context_window().unwrap_or(0),
        )
        .then(crate::compact::subagent_advisory)
    }

    fn load_memory_prompt(&self) -> Result<String> {
        self.memory_manager
            .lock()
            .map_err(|_| anyhow::anyhow!("memory manager lock poisoned"))
            .map(|manager| manager.load_memory_index_prompt())
    }
}

pub(crate) fn estimate_agent_context_tokens(messages: &[AgentMessage]) -> usize {
    messages
        .iter()
        .map(estimate_agent_message_tokens)
        .fold(0usize, usize::saturating_add)
}

fn estimate_agent_message_tokens(message: &AgentMessage) -> usize {
    MESSAGE_OVERHEAD_TOKENS.saturating_add(
        message
            .content
            .iter()
            .map(estimate_agent_block_tokens)
            .fold(0usize, usize::saturating_add),
    )
}

fn estimate_agent_block_tokens(block: &AgentContentBlock) -> usize {
    let tokens = match block {
        AgentContentBlock::Text { text } => approx_text_tokens(text),
        AgentContentBlock::Image { .. } => IMAGE_TOKEN_ESTIMATE,
        AgentContentBlock::ToolUse { id, name, input } => approx_text_tokens(id)
            .saturating_add(approx_text_tokens(name))
            .saturating_add(
                serde_json::to_string(input)
                    .map(|serialized| approx_text_tokens(&serialized))
                    .unwrap_or(usize::MAX / 2),
            ),
        AgentContentBlock::ToolResult {
            tool_use_id,
            content,
            ..
        } => approx_text_tokens(tool_use_id).saturating_add(approx_text_tokens(content)),
        AgentContentBlock::Thinking {
            thinking,
            signature,
        } => approx_text_tokens(thinking).saturating_add(approx_text_tokens(signature)),
        AgentContentBlock::RedactedThinking { data } => approx_text_tokens(data),
    };
    BLOCK_OVERHEAD_TOKENS.saturating_add(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tact_agent_api::{AgentImageSource, AgentRole, MessageOrigin};

    #[test]
    fn agent_images_use_a_vision_budget_not_base64_length() {
        let message = AgentMessage::new(
            AgentRole::User,
            MessageOrigin::User,
            vec![AgentContentBlock::Image {
                source: AgentImageSource {
                    type_: "base64".into(),
                    media_type: "image/png".into(),
                    data: "A".repeat(400_000),
                },
            }],
        );
        assert!(
            estimate_agent_context_tokens(&[message])
                <= MESSAGE_OVERHEAD_TOKENS + BLOCK_OVERHEAD_TOKENS + IMAGE_TOKEN_ESTIMATE
        );
    }

    fn assembler_with_tools(names: &[&str]) -> SystemPromptAssembler {
        let specs = names
            .iter()
            .map(|name| ToolSpec {
                name: (*name).to_string(),
                description: Some(String::new()),
                input_schema: serde_json::json!({"type": "object"}),
            })
            .collect::<Vec<_>>();
        assembler_with_specs(&specs)
    }

    fn assembler_with_specs(specs: &[ToolSpec]) -> SystemPromptAssembler {
        SystemPromptAssembler::new(
            None,
            false,
            PathBuf::new(),
            crate::config::test_support::resolved_config().agent,
            Arc::new(Mutex::new(crate::skill::SkillRegistry::new(
                Vec::<PathBuf>::new(),
            ))),
            Arc::new(Mutex::new(MemoryManager::new(PathBuf::new()))),
            McpCatalogHandle::new(crate::mcp::MCPToolRouter::new()),
            specs,
            PromptCaches::default(),
        )
    }

    #[test]
    fn task_planning_guidance_follows_the_tool_set() {
        assert!(
            assembler_with_tools(&["read_file"])
                .task_planning_guidance()
                .is_none()
        );

        assert_eq!(
            assembler_with_tools(&["task_create"]).task_planning_guidance(),
            Some(TASK_PLANNING_GUIDANCE)
        );

        let subagent = crate::tool::subagent_toolset().tool_specs();
        assert!(
            assembler_with_specs(&subagent)
                .task_planning_guidance()
                .is_none(),
            "subagents have no task tools, so the prompt must stay lean"
        );
    }
}
