//! Product implementation of the kernel tool port.

use std::{
    path::{Component, Path},
    sync::{
        RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

use async_trait::async_trait;
use serde_json::Value;
use tact_agent_api::{
    AgentContentBlock, CancelToken, ResolvedToolCall, ResourceAccess, ResourceKey, ResourceScope,
    ToolCall, ToolDescriptor, ToolDetail, ToolDirective, ToolError, ToolErrorKind,
    ToolExecutionContext, ToolExecutionError, ToolExecutionErrorKind, ToolExecutionResult,
    ToolOutcome, ToolPermissionPrompt, ToolPolicy, ToolPopup, ToolPort, ToolPresentation,
    ToolResolver, ToolRisk, ToolSensitive, ToolSensitiveKind, ToolSensitiveTier, ToolSnapshot,
    ToolSpec, ToolVisualKind,
};

use crate::runtime::tool_presentation::{argument_pair, presentation_for};
use crate::{
    agent::tool_schedule::ToolResources,
    compact::{persist_large_output, persist_large_output_over_tokens},
    consts::TactPath,
    mcp::{McpCatalogHandle, McpPromptTool, McpResourceTool},
    permission::CapabilityRisk,
    security::{
        RedactionConfig, SecurityConfig,
        redact::level_for_call,
        sensitive::{Scanner, SensitiveKind, Tier},
    },
    tool::{ToolContext, ToolEffect, ToolMetadata, ToolRouter},
};

enum ResolvedKind {
    Native {
        metadata: &'static ToolMetadata,
    },
    Mcp {
        full_name: String,
        server: String,
        tool: String,
    },
    Resource(McpResourceTool),
    Prompt(McpPromptTool),
}

/// Tact's native and MCP tools behind one kernel-facing capability.
pub(crate) struct TactToolPort {
    tools: ToolRouter,
    mcp: McpCatalogHandle,
    context: ToolContext,
    scanner: Scanner,
    redaction: RedactionConfig,
    hide_compact: bool,
    snapshot: RwLock<ToolSnapshot>,
    next_generation: AtomicU64,
}

impl TactToolPort {
    pub(crate) fn new(
        tools: ToolRouter,
        mcp: McpCatalogHandle,
        context: ToolContext,
        security: SecurityConfig,
        scanner: Scanner,
        hide_compact: bool,
    ) -> Self {
        Self {
            tools,
            mcp,
            context,
            scanner,
            redaction: security.redaction,
            hide_compact,
            snapshot: RwLock::new(ToolSnapshot {
                specs: Vec::new(),
                generation: 0,
            }),
            next_generation: AtomicU64::new(1),
        }
    }

    fn resolve_kind(&self, call: &ToolCall) -> Result<ResolvedKind, ToolError> {
        if let Ok(native) = self.tools.resolve(&call.name) {
            return Ok(ResolvedKind::Native {
                metadata: native.metadata(),
            });
        }
        if let Ok(Some(mcp)) = self.mcp.resolve_tool(&call.name) {
            return Ok(ResolvedKind::Mcp {
                full_name: mcp.full_name,
                server: mcp.server,
                tool: mcp.tool,
            });
        }
        if let Some(tool) = McpResourceTool::from_name(&call.name) {
            return Ok(ResolvedKind::Resource(tool));
        }
        if let Some(tool) = McpPromptTool::from_name(&call.name) {
            return Ok(ResolvedKind::Prompt(tool));
        }
        Err(ToolError::new(
            ToolErrorKind::UnknownTool,
            format!("unknown tool: {}", call.name),
        ))
    }

    fn descriptor(&self, call: &ToolCall, kind: &ResolvedKind) -> ToolDescriptor {
        let (description, policy) = match kind {
            ResolvedKind::Native { metadata } => {
                let (arg_full, arg_summary) = argument_pair(metadata, &call.input, None, None);
                let presentation = presentation_for(metadata, &call.input);
                let policy = ToolPolicy {
                    stable_name: metadata.name.to_string(),
                    risk: policy_risk(native_risk(metadata, &call.input, &self.scanner)),
                    permission_prompt: policy_prompt(metadata),
                    sensitive: policy_sensitive(metadata, &call.input, &self.scanner),
                    redaction_target: metadata.permission.target(&call.input),
                    auto_approved: false,
                    arg_full,
                    arg_summary,
                    presentation: policy_presentation(&presentation),
                };
                (metadata.description.to_string(), policy)
            }
            ResolvedKind::Mcp {
                full_name,
                server,
                tool,
            } => (
                self.mcp_description(full_name),
                ToolPolicy {
                    stable_name: full_name.clone(),
                    risk: policy_risk(self.mcp.risk_for(server, tool)),
                    permission_prompt: ToolPermissionPrompt::Json,
                    sensitive: None,
                    redaction_target: None,
                    auto_approved: self.mcp.is_auto_approved(server, tool),
                    arg_full: call.input.to_string(),
                    arg_summary: generic_arg_summary(&call.input),
                    presentation: ToolPresentation::generic(full_name),
                },
            ),
            ResolvedKind::Resource(tool) => (
                self.mcp_description(tool.name()),
                ToolPolicy {
                    stable_name: tool.name().to_string(),
                    risk: policy_risk(self.mcp.resource_risk(*tool)),
                    permission_prompt: ToolPermissionPrompt::Json,
                    sensitive: None,
                    redaction_target: None,
                    auto_approved: false,
                    arg_full: call.input.to_string(),
                    arg_summary: generic_arg_summary(&call.input),
                    presentation: ToolPresentation::generic(tool.name()),
                },
            ),
            ResolvedKind::Prompt(tool) => (
                self.mcp_description(tool.name()),
                ToolPolicy {
                    stable_name: tool.name().to_string(),
                    risk: policy_risk(self.mcp.prompt_risk(*tool)),
                    permission_prompt: ToolPermissionPrompt::Json,
                    sensitive: None,
                    redaction_target: None,
                    auto_approved: false,
                    arg_full: call.input.to_string(),
                    arg_summary: generic_arg_summary(&call.input),
                    presentation: ToolPresentation::generic(tool.name()),
                },
            ),
        };
        ToolDescriptor {
            name: call.name.clone(),
            description,
            policy,
            metadata: Value::Null,
        }
    }

    fn mcp_description(&self, name: &str) -> String {
        self.mcp
            .all_tools()
            .into_iter()
            .chain(self.mcp.resource_tool_specs())
            .chain(self.mcp.prompt_tool_specs())
            .find(|spec| spec.name == name)
            .and_then(|spec| spec.description)
            .unwrap_or_default()
    }

    fn access(&self, kind: &ResolvedKind, input: &Value) -> ResourceAccess {
        let resources = match kind {
            // The one input-aware exception: a worktree-isolated spawn scopes
            // its file effects to its own lane, so it may share a wave with
            // other tools. A plain spawn shares the workspace and stays the
            // static `Barrier` its metadata declares.
            ResolvedKind::Native { metadata } => {
                if metadata.name == crate::tool::SPAWN_SUBAGENT_METADATA.name
                    && input.get("worktree").and_then(Value::as_bool) == Some(true)
                {
                    ToolResources::independent()
                } else {
                    metadata.resources.resolve(input, &self.context.work_dir)
                }
            }
            ResolvedKind::Mcp { server, .. } => {
                crate::agent::tool_schedule::mcp_server_resources(server)
            }
            ResolvedKind::Resource(McpResourceTool::Read) => named_server(input)
                .map(crate::agent::tool_schedule::mcp_server_resources)
                .unwrap_or_else(ToolResources::barrier),
            ResolvedKind::Prompt(McpPromptTool::Get) => named_server(input)
                .map(crate::agent::tool_schedule::mcp_server_resources)
                .unwrap_or_else(ToolResources::barrier),
            ResolvedKind::Resource(_) | ResolvedKind::Prompt(_) => ToolResources::barrier(),
        };
        resources_to_access(resources)
    }

    fn redact_result(&self, kind: &ResolvedKind, input: &Value, text: String) -> String {
        let (sensitive, target) = match kind {
            ResolvedKind::Native { metadata } => (
                metadata
                    .permission
                    .sensitive(input, &self.scanner)
                    .is_some(),
                metadata.permission.target(input),
            ),
            _ => (false, None),
        };
        let level = level_for_call(&self.redaction, sensitive, target.as_deref());
        if level == crate::security::RedactionLevel::Off {
            text
        } else {
            crate::security::redact::redact(&text, level, &self.redaction.extra_patterns)
                .into_owned()
        }
    }

    fn execution_context(
        &self,
        kind: &ResolvedKind,
        call: &ResolvedToolCall,
        context: &ToolExecutionContext,
    ) -> ToolContext {
        let (sensitive, target) = match kind {
            ResolvedKind::Native { metadata } => (
                metadata
                    .permission
                    .sensitive(&call.input, &self.scanner)
                    .is_some(),
                metadata.permission.target(&call.input),
            ),
            _ => (false, None),
        };
        let level = level_for_call(&self.redaction, sensitive, target.as_deref());
        let mut invocation = self
            .context
            .for_invocation_with_redaction(&call.call_id, level);
        invocation.progress_reporter = invocation
            .progress_reporter
            .forwarding(context.progress.clone());
        // Tool implementations still observe the product's shared cancel flag.
        // Wiring a detached flag here only recorded cancellation that happened
        // before the call and left long-running tools (notably bash) running.
        invocation.cancel_flag = self.context.cancel_flag.clone();
        invocation
    }

    async fn execute_native(
        &self,
        metadata: &'static ToolMetadata,
        call: &ResolvedToolCall,
        context: &ToolExecutionContext,
    ) -> ToolExecutionResult {
        let invocation = self.execution_context(&ResolvedKind::Native { metadata }, call, context);
        let result = self
            .tools
            .call_result(&invocation, &call.name, call.input.clone())
            .await;
        invocation.progress_reporter.flush();
        match result {
            Ok(result) => {
                let mut text = self.redact_result(
                    &ResolvedKind::Native { metadata },
                    &call.input,
                    result.content,
                );
                let mut status = tact_agent_api::ToolExecutionStatus::Succeeded;
                let mut error = None;
                if matches!(
                    metadata.output,
                    crate::tool::OutputPolicy::PersistLargeOutput
                ) {
                    match persist_large_output(
                        &TactPath::new(&self.context.work_dir),
                        &call.call_id,
                        &text,
                    )
                    .await
                    {
                        Ok(persisted) => text = persisted,
                        Err(persist_error) => {
                            let message = format!("Error persisting large output: {persist_error}");
                            status = tact_agent_api::ToolExecutionStatus::Failed;
                            error = Some(ToolExecutionError {
                                kind: ToolExecutionErrorKind::OutputPersistence,
                                message: message.clone(),
                            });
                            text = message;
                        }
                    }
                }
                let mut outcome = ToolOutcome {
                    content: vec![AgentContentBlock::Text { text }],
                    directives: directives(result.effects),
                    metadata: None,
                };
                if metadata.name == "compact"
                    && status == tact_agent_api::ToolExecutionStatus::Succeeded
                {
                    outcome.directives.push(ToolDirective::RequestCompaction {
                        focus: call
                            .input
                            .get("focus")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    });
                }
                if metadata.name == crate::tool::goal::GOAL_PROPOSE_COMPLETION_METADATA.name
                    && context.remaining_turns == Some(1)
                    && status == tact_agent_api::ToolExecutionStatus::Succeeded
                {
                    outcome.directives.push(ToolDirective::CompleteRun);
                }
                if let Some(image) = result.image {
                    outcome.content.push(tact_llm::neutral::agent_content_block(
                        &tact_llm::ContentBlock::Image { source: image },
                    ));
                }
                ToolExecutionResult {
                    status,
                    outcome,
                    error,
                }
            }
            Err(call_error) => ToolExecutionResult::failure(ToolExecutionError {
                kind: ToolExecutionErrorKind::Tool,
                message: format!("Error invoking tool {}: {call_error}", call.name),
            }),
        }
    }

    async fn execute_mcp(
        &self,
        full_name: &str,
        server: &str,
        tool: &str,
        call: &ResolvedToolCall,
        context: &ToolExecutionContext,
    ) -> ToolExecutionResult {
        let invocation = self.execution_context(
            &ResolvedKind::Mcp {
                full_name: full_name.to_string(),
                server: server.to_string(),
                tool: tool.to_string(),
            },
            call,
            context,
        );
        let result = self.mcp.call(full_name, call.input.clone()).await;
        invocation.progress_reporter.flush();
        match result {
            Ok(output) => {
                let output = self.redact_result(
                    &ResolvedKind::Mcp {
                        full_name: full_name.to_string(),
                        server: server.to_string(),
                        tool: tool.to_string(),
                    },
                    &call.input,
                    output,
                );
                let persisted = match self.mcp.output_token_limit(full_name) {
                    Some(limit) => {
                        persist_large_output_over_tokens(
                            &TactPath::new(&self.context.work_dir),
                            &call.call_id,
                            &output,
                            limit,
                        )
                        .await
                    }
                    None => {
                        persist_large_output(
                            &TactPath::new(&self.context.work_dir),
                            &call.call_id,
                            &output,
                        )
                        .await
                    }
                };
                match persisted {
                    Ok(content) => ToolExecutionResult::success(ToolOutcome::text(content)),
                    Err(persist_error) => ToolExecutionResult::failure(ToolExecutionError {
                        kind: ToolExecutionErrorKind::OutputPersistence,
                        message: format!("Error persisting large MCP output: {persist_error}"),
                    }),
                }
            }
            Err(error) => ToolExecutionResult::failure(ToolExecutionError {
                kind: ToolExecutionErrorKind::Mcp,
                message: format!("Error invoking MCP tool {full_name}: {error}"),
            }),
        }
    }

    async fn execute_resource(
        &self,
        tool: McpResourceTool,
        call: &ResolvedToolCall,
        context: &ToolExecutionContext,
    ) -> ToolExecutionResult {
        let invocation = self.execution_context(&ResolvedKind::Resource(tool), call, context);
        let server = call.input.get("server").and_then(Value::as_str);
        let result = match tool {
            McpResourceTool::List => self.mcp.list_resources(server).await,
            McpResourceTool::Templates => self.mcp.list_resource_templates(server).await,
            McpResourceTool::Read => {
                let Some(server) = server else {
                    return ToolExecutionResult::failure(ToolExecutionError {
                        kind: ToolExecutionErrorKind::Mcp,
                        message: "Error invoking read_mcp_resource: `server` is required".into(),
                    });
                };
                let Some(uri) = call.input.get("uri").and_then(Value::as_str) else {
                    return ToolExecutionResult::failure(ToolExecutionError {
                        kind: ToolExecutionErrorKind::Mcp,
                        message: "Error invoking read_mcp_resource: `uri` is required".into(),
                    });
                };
                self.mcp.read_resource(server, uri).await
            }
        };
        invocation.progress_reporter.flush();
        match result {
            Ok(text) => ToolExecutionResult::success(ToolOutcome::text(self.redact_result(
                &ResolvedKind::Resource(tool),
                &call.input,
                text,
            ))),
            Err(error) => ToolExecutionResult::failure(ToolExecutionError {
                kind: ToolExecutionErrorKind::Mcp,
                message: format!("Error invoking {}: {error}", tool.name()),
            }),
        }
    }

    async fn execute_prompt(
        &self,
        tool: McpPromptTool,
        call: &ResolvedToolCall,
        context: &ToolExecutionContext,
    ) -> ToolExecutionResult {
        let invocation = self.execution_context(&ResolvedKind::Prompt(tool), call, context);
        let server = call.input.get("server").and_then(Value::as_str);
        let result = match tool {
            McpPromptTool::List => self.mcp.list_prompts(server).await,
            McpPromptTool::Get => {
                let Some(server) = server else {
                    return ToolExecutionResult::failure(ToolExecutionError {
                        kind: ToolExecutionErrorKind::Mcp,
                        message: "Error invoking get_mcp_prompt: `server` is required".into(),
                    });
                };
                let Some(name) = call.input.get("name").and_then(Value::as_str) else {
                    return ToolExecutionResult::failure(ToolExecutionError {
                        kind: ToolExecutionErrorKind::Mcp,
                        message: "Error invoking get_mcp_prompt: `name` is required".into(),
                    });
                };
                match prompt_arguments(&call.input) {
                    Ok(arguments) => self.mcp.get_prompt(server, name, arguments).await,
                    Err(message) => Err(anyhow::anyhow!(message)),
                }
            }
        };
        invocation.progress_reporter.flush();
        match result {
            Ok(text) => ToolExecutionResult::success(ToolOutcome::text(self.redact_result(
                &ResolvedKind::Prompt(tool),
                &call.input,
                text,
            ))),
            Err(error) => ToolExecutionResult::failure(ToolExecutionError {
                kind: ToolExecutionErrorKind::Mcp,
                message: format!("Error invoking {}: {error}", tool.name()),
            }),
        }
    }
}

#[async_trait]
impl ToolResolver for TactToolPort {
    fn resolve(&self, call: &ToolCall) -> Result<ResolvedToolCall, ToolError> {
        let kind = self.resolve_kind(call)?;
        Ok(ResolvedToolCall {
            call_id: call.id.clone(),
            name: call.name.clone(),
            input: call.input.clone(),
            access: self.access(&kind, &call.input),
            descriptor: self.descriptor(call, &kind),
        })
    }
}

#[async_trait]
impl ToolPort for TactToolPort {
    async fn refresh(&self, cancel: CancelToken) -> Result<ToolSnapshot, ToolError> {
        if cancel.is_cancelled() {
            return Err(ToolError::new(
                ToolErrorKind::Adapter,
                "tool refresh cancelled",
            ));
        }
        let report = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                return Err(ToolError::new(
                    ToolErrorKind::Adapter,
                    "tool refresh cancelled",
                ));
            }
            report = self.mcp.refresh_changed() => report,
        };
        for (server, refresh) in &report.changed {
            self.context
                .events
                .send(tact_protocol::AgentUpdate::Info(format!(
                    "[mcp] {server} changed its tool list: {}",
                    refresh.describe()
                )));
        }
        for (server, reason) in &report.failed {
            self.context
                .events
                .send(tact_protocol::AgentUpdate::Info(format!(
                    "[mcp] {server} tool-list refresh failed: {reason}"
                )));
        }

        let mut specs = self
            .tools
            .tool_specs()
            .iter()
            .map(tact_llm::neutral::neutral_tool)
            .collect::<Vec<_>>();
        if self.hide_compact {
            specs.retain(|spec| spec.name != "compact");
        }
        specs.extend(
            self.mcp
                .all_tools()
                .iter()
                .map(tact_llm::neutral::neutral_tool),
        );
        specs.extend(
            self.mcp
                .resource_tool_specs()
                .iter()
                .map(tact_llm::neutral::neutral_tool),
        );
        specs.extend(
            self.mcp
                .prompt_tool_specs()
                .iter()
                .map(tact_llm::neutral::neutral_tool),
        );

        let mut current = self
            .snapshot
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if same_specs(&current.specs, &specs) {
            return Ok(current.clone());
        }
        let generation = self.next_generation.fetch_add(1, Ordering::AcqRel);
        *current = ToolSnapshot { specs, generation };
        Ok(current.clone())
    }

    async fn execute(
        &self,
        call: ResolvedToolCall,
        context: ToolExecutionContext,
    ) -> Result<ToolExecutionResult, ToolError> {
        if context.cancel.is_cancelled() {
            return Ok(ToolExecutionResult::failure(ToolExecutionError {
                kind: ToolExecutionErrorKind::Tool,
                message: "Cancelled by user".into(),
            }));
        }
        let raw = ToolCall {
            id: call.call_id.clone(),
            name: call.name.clone(),
            input: call.input.clone(),
        };
        let result = match self.resolve_kind(&raw)? {
            ResolvedKind::Native { metadata } => {
                self.execute_native(metadata, &call, &context).await
            }
            ResolvedKind::Mcp {
                full_name,
                server,
                tool,
            } => {
                self.execute_mcp(&full_name, &server, &tool, &call, &context)
                    .await
            }
            ResolvedKind::Resource(tool) => self.execute_resource(tool, &call, &context).await,
            ResolvedKind::Prompt(tool) => self.execute_prompt(tool, &call, &context).await,
        };
        Ok(result)
    }
}

fn generic_arg_summary(input: &Value) -> String {
    let full = input.to_string();
    if full.chars().count() <= 120 {
        return full;
    }
    format!("{}...", full.chars().take(117).collect::<String>())
}

fn native_risk(metadata: &ToolMetadata, input: &Value, scanner: &Scanner) -> CapabilityRisk {
    if metadata.permission.sensitive(input, scanner).is_some() {
        CapabilityRisk::High
    } else {
        metadata.permission.resolve(input)
    }
}

fn policy_prompt(metadata: &ToolMetadata) -> ToolPermissionPrompt {
    match metadata.permission_prompt {
        crate::tool::PermissionPromptPolicy::Json => ToolPermissionPrompt::Json,
        crate::tool::PermissionPromptPolicy::Command { field } => ToolPermissionPrompt::Command {
            field: field.to_string(),
        },
        crate::tool::PermissionPromptPolicy::Question { field } => ToolPermissionPrompt::Question {
            field: field.to_string(),
        },
        crate::tool::PermissionPromptPolicy::Path { field } => ToolPermissionPrompt::Path {
            field: field.to_string(),
        },
        crate::tool::PermissionPromptPolicy::PatchTarget { patch_field } => {
            ToolPermissionPrompt::PatchTarget {
                patch_field: patch_field.to_string(),
            }
        }
    }
}

fn policy_risk(risk: CapabilityRisk) -> ToolRisk {
    match risk {
        CapabilityRisk::Read => ToolRisk::Read,
        CapabilityRisk::Write => ToolRisk::Write,
        CapabilityRisk::High => ToolRisk::High,
    }
}

fn policy_sensitive(
    metadata: &ToolMetadata,
    input: &Value,
    scanner: &Scanner,
) -> Option<ToolSensitive> {
    let hit = metadata.permission.sensitive(input, scanner)?;
    Some(ToolSensitive {
        tier: match hit.tier {
            Tier::Credential => ToolSensitiveTier::Credential,
            Tier::Secret => ToolSensitiveTier::Secret,
        },
        kind: match hit.kind {
            SensitiveKind::PrivateKey => ToolSensitiveKind::PrivateKey,
            SensitiveKind::CredentialStore => ToolSensitiveKind::CredentialStore,
            SensitiveKind::AgentConfig => ToolSensitiveKind::AgentConfig,
            SensitiveKind::EnvFile => ToolSensitiveKind::EnvFile,
            SensitiveKind::ShellHistory => ToolSensitiveKind::ShellHistory,
            SensitiveKind::KeyMaterial => ToolSensitiveKind::KeyMaterial,
        },
        matched: hit.matched,
    })
}

fn policy_presentation(presentation: &tact_protocol::ToolPresentationInfo) -> ToolPresentation {
    ToolPresentation {
        visual_kind: match presentation.visual_kind {
            tact_protocol::ToolVisualKind::Generic => ToolVisualKind::Generic,
            tact_protocol::ToolVisualKind::FileWrite => ToolVisualKind::FileWrite,
            tact_protocol::ToolVisualKind::FileRead => ToolVisualKind::FileRead,
            tact_protocol::ToolVisualKind::FileEdit => ToolVisualKind::FileEdit,
            tact_protocol::ToolVisualKind::Command => ToolVisualKind::Command,
            tact_protocol::ToolVisualKind::Task => ToolVisualKind::Task,
            tact_protocol::ToolVisualKind::Subagent => ToolVisualKind::Subagent,
            tact_protocol::ToolVisualKind::Sleep => ToolVisualKind::Sleep,
        },
        display_name: presentation.display_name.clone(),
        keep_full_live_output: presentation.keep_full_live_output,
        detail: match &presentation.detail {
            tact_protocol::ToolDetailKind::None => ToolDetail::None,
            tact_protocol::ToolDetailKind::Result => ToolDetail::Result,
            tact_protocol::ToolDetailKind::InputField(field) => ToolDetail::InputField {
                field: field.clone(),
            },
        },
        popup: match presentation.popup {
            tact_protocol::ToolPopupKind::None => ToolPopup::None,
            tact_protocol::ToolPopupKind::SubagentTranscript => ToolPopup::SubagentTranscript,
        },
        compact_result_to_meta: presentation.compact_result_to_meta,
        keep_live: presentation.keep_live,
    }
}

fn directives(effects: Vec<ToolEffect>) -> Vec<ToolDirective> {
    effects
        .into_iter()
        .map(|effect| match effect {
            ToolEffect::CompactHistory { focus } => ToolDirective::RequestCompaction { focus },
            ToolEffect::GoalYield { reason } => ToolDirective::YieldToHost {
                reason: match reason {
                    crate::tool::GoalYieldReason::NeedsUser => {
                        tact_agent_api::HostYieldReason::NeedsUser
                    }
                },
            },
        })
        .collect()
}

fn named_server(input: &Value) -> Option<&str> {
    input.get("server").and_then(Value::as_str)
}

fn resources_to_access(resources: ToolResources) -> ResourceAccess {
    ResourceAccess {
        reads: resources
            .reads
            .iter()
            .map(|path| ResourceScope::descendants(resource_key(path)))
            .collect(),
        writes: resources
            .writes
            .iter()
            .map(|path| ResourceScope::exact(resource_key(path)))
            .collect(),
        barrier: resources.barrier,
    }
}

fn resource_key(path: &Path) -> ResourceKey {
    let text = path.to_string_lossy();
    if let Some(server) = text.strip_prefix("__mcp__") {
        return ResourceKey::new("mcp_server", vec![server.to_string()]);
    }
    if let Some(scope) = text
        .strip_prefix("__tact_")
        .and_then(|value| value.strip_suffix("__"))
    {
        return ResourceKey::new("shared_state", vec![scope.to_string()]);
    }
    ResourceKey::new(
        "path",
        path.components()
            .filter_map(|component| match component {
                Component::RootDir => None,
                Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
                Component::Prefix(prefix) => {
                    Some(prefix.as_os_str().to_string_lossy().into_owned())
                }
                Component::CurDir | Component::ParentDir => {
                    Some(component.as_os_str().to_string_lossy().into_owned())
                }
            })
            .collect(),
    )
}

fn same_specs(left: &[ToolSpec], right: &[ToolSpec]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            left.name == right.name
                && left.description == right.description
                && left.input_schema == right.input_schema
        })
}

fn prompt_arguments(input: &Value) -> Result<Option<serde_json::Map<String, Value>>, String> {
    let Some(map) = input.get("arguments").and_then(Value::as_object) else {
        return Ok(None);
    };
    let mut arguments = serde_json::Map::new();
    for (key, value) in map {
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Number(_) | Value::Bool(_) => value.to_string(),
            _ => {
                return Err(format!("argument `{key}` must be a string (got {value})"));
            }
        };
        arguments.insert(key.clone(), Value::String(text));
    }
    Ok((!arguments.is_empty()).then_some(arguments))
}

#[cfg(test)]
mod tests;
