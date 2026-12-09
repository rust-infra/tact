use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::{AgentContentBlock, CancelToken, HostYieldReason, RunContext, SessionRef};

/// Tool specification exposed to the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

/// Output stream classification for live tool progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutputStream {
    Stdout,
    Stderr,
    Other,
}

/// One ordered chunk of live tool output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutputChunk {
    pub stream: ToolOutputStream,
    pub text: String,
}

/// Raw tool call exactly as produced by the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: serde_json::Value,
}

/// Host-visible description of a resolved tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDescriptor {
    pub name: String,
    pub description: String,
    /// Typed policy the host uses for permission, redaction, and presentation.
    ///
    /// `metadata` stays as the SDK's opaque extension bag; this field is the
    /// closed contract every built-in adapter can read without re-parsing it.
    #[serde(default)]
    pub policy: ToolPolicy,
    pub metadata: serde_json::Value,
}

/// Risk class assigned to one resolved tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolRisk {
    Read,
    Write,
    High,
}

/// How an "always allow" prompt derives its rule.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ToolPermissionPrompt {
    #[default]
    Json,
    Question {
        field: String,
    },
    Command {
        field: String,
    },
    Path {
        field: String,
    },
    PatchTarget {
        patch_field: String,
    },
}

/// Sensitivity tier attached to a resolved call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSensitiveTier {
    Credential,
    Secret,
}

/// Why a target was classified as sensitive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolSensitiveKind {
    PrivateKey,
    CredentialStore,
    AgentConfig,
    EnvFile,
    ShellHistory,
    KeyMaterial,
}

impl ToolSensitiveKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PrivateKey => "private-key",
            Self::CredentialStore => "credential-store",
            Self::AgentConfig => "agent-config",
            Self::EnvFile => "env-file",
            Self::ShellHistory => "shell-history",
            Self::KeyMaterial => "key-material",
        }
    }
}

/// One sensitive-target match carried with the resolved policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSensitive {
    pub tier: ToolSensitiveTier,
    pub kind: ToolSensitiveKind,
    pub matched: String,
}

/// Closed presentation vocabulary the host can render without string tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolVisualKind {
    #[default]
    Generic,
    FileWrite,
    FileRead,
    FileEdit,
    Command,
    Task,
    Subagent,
    Sleep,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ToolDetail {
    #[default]
    None,
    Result,
    InputField {
        field: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolPopup {
    #[default]
    None,
    SubagentTranscript,
}

/// Presentation policy for one resolved tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPresentation {
    pub visual_kind: ToolVisualKind,
    pub display_name: String,
    pub keep_full_live_output: bool,
    pub detail: ToolDetail,
    pub popup: ToolPopup,
    pub compact_result_to_meta: bool,
    pub keep_live: bool,
}

impl ToolPresentation {
    pub fn generic(name: impl Into<String>) -> Self {
        Self {
            visual_kind: ToolVisualKind::Generic,
            display_name: name.into(),
            keep_full_live_output: false,
            detail: ToolDetail::Result,
            popup: ToolPopup::None,
            compact_result_to_meta: false,
            keep_live: false,
        }
    }
}

impl Default for ToolPresentation {
    fn default() -> Self {
        Self::generic("")
    }
}

/// One resolved tool call's policy, built once by the host adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPolicy {
    /// Name rules and prompts are keyed on. Empty means the descriptor name.
    pub stable_name: String,
    pub risk: ToolRisk,
    pub permission_prompt: ToolPermissionPrompt,
    pub sensitive: Option<ToolSensitive>,
    pub redaction_target: Option<String>,
    pub auto_approved: bool,
    pub arg_full: String,
    pub arg_summary: String,
    pub presentation: ToolPresentation,
}

impl ToolPolicy {
    /// Generic policy for a tool the host has no product metadata for.
    pub fn generic(name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            stable_name: name.clone(),
            risk: ToolRisk::Write,
            permission_prompt: ToolPermissionPrompt::Json,
            sensitive: None,
            redaction_target: None,
            auto_approved: false,
            arg_full: String::new(),
            arg_summary: String::new(),
            presentation: ToolPresentation::generic(name),
        }
    }
}

impl Default for ToolPolicy {
    fn default() -> Self {
        Self::generic("")
    }
}

/// Opaque resource namespace used for scheduling.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ResourceKey {
    pub namespace: String,
    pub components: Vec<String>,
}

impl ResourceKey {
    pub fn new(namespace: impl Into<String>, components: Vec<String>) -> Self {
        Self {
            namespace: namespace.into(),
            components,
        }
    }
}

/// One resource scope owned by a tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceScope {
    pub key: ResourceKey,
    pub covers_descendants: bool,
}

impl ResourceScope {
    pub fn exact(key: ResourceKey) -> Self {
        Self {
            key,
            covers_descendants: false,
        }
    }

    pub fn descendants(key: ResourceKey) -> Self {
        Self {
            key,
            covers_descendants: true,
        }
    }
}

/// Resources read, written, or otherwise touched by a resolved call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceAccess {
    pub reads: Vec<ResourceScope>,
    pub writes: Vec<ResourceScope>,
    pub barrier: bool,
}

impl ResourceAccess {
    pub fn independent() -> Self {
        Self::default()
    }

    pub fn barrier() -> Self {
        Self {
            barrier: true,
            ..Self::default()
        }
    }
}

/// Tool call after adapter validation, resource resolution, and optional hook
/// mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedToolCall {
    pub call_id: String,
    pub name: String,
    pub input: serde_json::Value,
    pub access: ResourceAccess,
    pub descriptor: ToolDescriptor,
}

/// Snapshot returned before each request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSnapshot {
    pub specs: Vec<ToolSpec>,
    pub generation: u64,
}

/// Ordered live-output sink supplied by the kernel.
pub trait ToolProgressSink: Send + Sync {
    fn emit(&self, chunks: Vec<ToolOutputChunk>);
}

/// Context passed to a tool execution adapter.
#[derive(Clone)]
pub struct ToolExecutionContext {
    pub call_id: String,
    pub run: RunContext,
    pub progress: Arc<dyn ToolProgressSink>,
    pub cancel: CancelToken,
    /// Model calls permitted from the current turn onward, inclusive.
    pub remaining_turns: Option<u32>,
}

/// Typed tool result status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionStatus {
    Succeeded,
    Failed,
    Cancelled,
}

/// Stable source of an operational tool failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionErrorKind {
    Tool,
    OutputPersistence,
    Mcp,
    HostInteraction,
    Adapter,
}

/// Original operational error retained even when visible output is rewritten.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExecutionError {
    pub kind: ToolExecutionErrorKind,
    pub message: String,
}

/// Product-neutral tool directives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolDirective {
    RequestCompaction { focus: Option<String> },
    YieldToHost { reason: HostYieldReason },
    CompleteRun,
}

/// Logical result of a successful adapter call, including ordinary tool
/// failures.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutcome {
    pub content: Vec<AgentContentBlock>,
    pub directives: Vec<ToolDirective>,
    pub metadata: Option<serde_json::Value>,
}

impl ToolOutcome {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![AgentContentBlock::Text { text: text.into() }],
            ..Self::default()
        }
    }
}

/// A tool result. `Ok(ToolExecutionResult)` may represent an ordinary failed or
/// cancelled tool; `Err(ToolError)` is an adapter/contract failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExecutionResult {
    pub status: ToolExecutionStatus,
    pub outcome: ToolOutcome,
    pub error: Option<ToolExecutionError>,
}

impl ToolExecutionResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self::success(ToolOutcome::text(text))
    }

    pub fn success(outcome: ToolOutcome) -> Self {
        Self {
            status: ToolExecutionStatus::Succeeded,
            outcome,
            error: None,
        }
    }

    pub fn failure(error: ToolExecutionError) -> Self {
        Self {
            status: ToolExecutionStatus::Failed,
            outcome: ToolOutcome::text(error.message.clone()),
            error: Some(error),
        }
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        Self {
            status: ToolExecutionStatus::Cancelled,
            outcome: ToolOutcome::text(message),
            error: None,
        }
    }
}

/// Closed tool adapter error classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolErrorKind {
    UnknownTool,
    InvalidInput,
    Refresh,
    Adapter,
}

/// Contract or adapter failure returned by `ToolPort`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct ToolError {
    pub kind: ToolErrorKind,
    pub message: String,
}

impl ToolError {
    pub fn new(kind: ToolErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

/// Read-only tool resolution capability used by policy and hook adapters.
pub trait ToolResolver: Send + Sync {
    fn resolve(&self, call: &ToolCall) -> Result<ResolvedToolCall, ToolError>;
}

/// Required tool capability.
#[async_trait]
pub trait ToolPort: ToolResolver {
    async fn refresh(&self, cancel: CancelToken) -> Result<ToolSnapshot, ToolError>;

    async fn execute(
        &self,
        call: ResolvedToolCall,
        context: ToolExecutionContext,
    ) -> Result<ToolExecutionResult, ToolError>;
}

/// Context available to permission and hook policy.
#[derive(Debug, Clone)]
pub struct ToolGateContext {
    pub session: SessionRef,
    pub run: RunContext,
    /// Cumulative main-loop request attempts dispatched by this logical agent.
    pub total_turns: u32,
    pub remaining_turns: Option<u32>,
    pub metadata: serde_json::Value,
}

/// Final pre-execution decision after all hook and permission rewrites.
#[derive(Debug, Clone)]
pub enum GateDecision {
    Allow {
        call: Box<ResolvedToolCall>,
        label: Option<String>,
    },
    Deny {
        reason: String,
    },
}

/// Permission/hook adapter failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum ToolGateError {
    #[error("tool gate failed: {0}")]
    Failed(String),
    #[error("tool gate cancelled")]
    Cancelled,
}

/// Required permission and hook capability.
#[async_trait]
pub trait ToolGate: Send + Sync {
    async fn before(
        &self,
        call: ToolCall,
        resolver: &dyn ToolResolver,
        context: &ToolGateContext,
        cancel: CancelToken,
    ) -> Result<GateDecision, ToolGateError>;

    async fn after(
        &self,
        call: &ResolvedToolCall,
        result: ToolExecutionResult,
        context: &ToolGateContext,
        cancel: CancelToken,
    ) -> Result<ToolExecutionResult, ToolGateError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_directive_round_trips() {
        let values = [
            ToolDirective::RequestCompaction {
                focus: Some("tests".into()),
            },
            ToolDirective::YieldToHost {
                reason: HostYieldReason::NeedsUser,
            },
            ToolDirective::CompleteRun,
        ];
        for value in values {
            let json = serde_json::to_string(&value).unwrap();
            assert_eq!(serde_json::from_str::<ToolDirective>(&json).unwrap(), value);
        }
    }

    #[test]
    fn output_chunk_uses_the_neutral_stream_enum() {
        let chunk = ToolOutputChunk {
            stream: ToolOutputStream::Stderr,
            text: "warning".into(),
        };
        let json = serde_json::to_string(&chunk).unwrap();
        assert_eq!(
            serde_json::from_str::<ToolOutputChunk>(&json).unwrap(),
            chunk
        );
    }

    #[test]
    fn tool_policy_round_trips_with_stable_tags() {
        let policy = ToolPolicy {
            stable_name: "read_file".into(),
            risk: ToolRisk::Read,
            permission_prompt: ToolPermissionPrompt::Path {
                field: "path".into(),
            },
            sensitive: Some(ToolSensitive {
                tier: ToolSensitiveTier::Credential,
                kind: ToolSensitiveKind::PrivateKey,
                matched: "~/.ssh/id_ed25519".into(),
            }),
            redaction_target: Some("README.md".into()),
            auto_approved: false,
            arg_full: "README.md".into(),
            arg_summary: "README.md".into(),
            presentation: ToolPresentation {
                visual_kind: ToolVisualKind::FileRead,
                display_name: "Read".into(),
                keep_full_live_output: false,
                detail: ToolDetail::InputField {
                    field: "path".into(),
                },
                popup: ToolPopup::None,
                compact_result_to_meta: false,
                keep_live: false,
            },
        };

        let value = serde_json::to_value(&policy).unwrap();
        assert_eq!(value["risk"], "read");
        assert_eq!(value["permission_prompt"]["kind"], "path");
        assert_eq!(value["presentation"]["visual_kind"], "file_read");
        assert_eq!(value["presentation"]["detail"]["kind"], "input_field");
        assert_eq!(value["sensitive"]["kind"], "private-key");

        assert_eq!(serde_json::from_value::<ToolPolicy>(value).unwrap(), policy);
    }

    #[test]
    fn a_descriptor_without_policy_uses_the_generic_default() {
        let descriptor: ToolDescriptor = serde_json::from_value(serde_json::json!({
            "name": "sdk_tool",
            "description": "SDK-provided",
            "metadata": null
        }))
        .unwrap();

        assert_eq!(descriptor.policy, ToolPolicy::default());
    }
}
