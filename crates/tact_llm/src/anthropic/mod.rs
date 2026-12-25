//! Anthropic LLM adapter.
//!
//! Uses the official `anthropic` SDK for request serialization, transport,
//! SSE decoding, and response accumulation. Tact keeps request-time
//! credential resolution, retry classification, and progress reporting.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anthropic::types::messages::{
    ContentBlock as SdkContentBlock, ContentBlockDelta as SdkContentBlockDelta,
    ContentBlockStartEventContentBlock, Message as SdkMessage, MessageCreateParams,
    MessageStreamEvent, StopReason as SdkStopReason, Usage as SdkUsage,
};
use anthropic::{CallError, StreamError};
use secrecy::ExposeSecret;

use crate::auth::{ApiKeyProvider, CredentialProvider, LegacyCredential};
use crate::client::{LlmClient, LlmRequestBody, LlmResponse};
use crate::error::{LlmError, MessageError};
use crate::provider_state::{ProviderConversationState, ProviderStateUpdate};
use crate::{
    ContentBlock, CreateMessageParams, ModelCallParams, ProviderProgress, ProviderProgressSink,
    StopReason, ThinkingChunk, TokenUsageInfo,
};

/// Events emitted when an Anthropic thinking content block starts.
fn thinking_start_events(initial_thinking: &str) -> Vec<ThinkingChunk> {
    let mut events = vec![ThinkingChunk::Started];
    if !initial_thinking.is_empty() {
        events.push(ThinkingChunk::Delta(initial_thinking.to_string()));
    }
    events
}

/// The SDK appends `/v1/messages` to its base URL. Tact previously appended
/// `/messages` directly, so configurations that included `/v1` to compensate
/// must keep hitting the same path.
fn sdk_base_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    trimmed.strip_suffix("/v1").unwrap_or(trimmed).to_owned()
}

/// Bridge Tact's Anthropic-shaped request into the SDK's typed request.
///
/// The JSON round-trip preserves fields the SDK 0.5 model does not declare
/// (such as `temperature`, `top_k`, and `top_p`) as unknown fields while still
/// validating the fields the SDK does know.
fn sdk_params(request: &CreateMessageParams) -> Result<MessageCreateParams, LlmError> {
    let value = serde_json::to_value(request).map_err(|error| {
        LlmError::Anthropic(MessageError::ApiError(format!(
            "could not serialize Anthropic request: {error}"
        )))
    })?;
    serde_json::from_value(value).map_err(|error| {
        LlmError::Anthropic(MessageError::ApiError(format!(
            "invalid Anthropic request: {error}"
        )))
    })
}

// ── Request capture ───────────────────────────────────────────────────────

/// Captures the exact JSON bytes the SDK sends for one call.
///
/// The SDK does not expose the serialized request body after a call, so a
/// per-call middleware buffers it. `Body::buffer` stores the bytes back into
/// the body, so the HTTP client still sends the same request.
#[derive(Clone, Default)]
struct RequestBodyCapture {
    body: Arc<Mutex<Option<Vec<u8>>>>,
}

impl RequestBodyCapture {
    fn set(&self, body: Vec<u8>) {
        if let Ok(mut slot) = self.body.lock() {
            *slot = Some(body);
        }
    }

    fn take(&self) -> Option<Vec<u8>> {
        self.body.lock().ok().and_then(|mut slot| slot.take())
    }

    fn middleware(self) -> impl anthropic::middleware::Middleware {
        anthropic::middleware::from_fn(move |mut request, next| {
            let capture = self.clone();
            async move {
                if let Ok(bytes) = request.body_mut().buffer().await {
                    capture.set(bytes.to_vec());
                }
                next.run(request).await
            }
        })
    }
}

// ── Stop reason / usage ──────────────────────────────────────────────────

fn parse_stop_reason(reason: Option<&str>) -> Option<StopReason> {
    StopReason::from_anthropic(reason)
}

fn short_kind(kind: &str) -> String {
    kind.chars().take(64).collect()
}

// ── Token usage extraction ───────────────────────────────────────────────
//
// Anthropic's `input_tokens`/`output_tokens` are `u32` on the wire, but the
// DeepSeek-compatible extras (`prompt_cache_hit_tokens`,
// `completion_tokens_details.reasoning_tokens`) live in the untyped part of
// the usage object. All of these are clamped to `u32::MAX` rather than
// truncated with `as u32`: a bogus counter must not wrap into a
// plausible-looking small number.

/// Clamps a wire token count into `u32`, saturating instead of wrapping.
fn clamp_token_count(value: u64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// Reads one optional numeric field of a raw usage object, defaulting to 0.
fn usage_field(raw: &serde_json::Value, field: &str) -> u32 {
    raw.get(field)
        .and_then(|v| v.as_u64())
        .map(clamp_token_count)
        .unwrap_or(0)
}

/// Reads `completion_tokens_details.reasoning_tokens`, defaulting to 0.
fn usage_reasoning_tokens(raw: &serde_json::Value) -> u32 {
    raw.get("completion_tokens_details")
        .and_then(|details| details.get("reasoning_tokens"))
        .and_then(|v| v.as_u64())
        .map(clamp_token_count)
        .unwrap_or(0)
}

/// Builds [`TokenUsageInfo`] from a raw usage object.
///
/// `None` when either required counter is missing or not a number — some
/// Anthropic-compatible endpoints omit `usage` fields entirely.
fn usage_from_json(raw: &serde_json::Value) -> Option<TokenUsageInfo> {
    let prompt = clamp_token_count(raw.get("input_tokens")?.as_u64()?);
    let completion = clamp_token_count(raw.get("output_tokens")?.as_u64()?);
    Some(TokenUsageInfo {
        prompt,
        completion,
        // Saturating: `prompt + completion` can exceed `u32::MAX` for a
        // hostile or buggy provider, which would panic in debug builds.
        total: prompt.saturating_add(completion),
        prompt_cache_hit_tokens: usage_field(raw, "prompt_cache_hit_tokens"),
        prompt_cache_miss_tokens: usage_field(raw, "prompt_cache_miss_tokens"),
        reasoning_tokens: usage_reasoning_tokens(raw),
    })
}

fn usage_from_sdk(usage: &SdkUsage) -> Option<TokenUsageInfo> {
    let raw = serde_json::to_value(usage).ok()?;
    usage_from_json(&raw)
}

// ── Response conversion ──────────────────────────────────────────────────

fn convert_content_block(block: SdkContentBlock) -> Result<ContentBlock, LlmError> {
    match block {
        SdkContentBlock::Text(block) => Ok(ContentBlock::Text { text: block.text }),
        SdkContentBlock::Thinking(block) => Ok(ContentBlock::Thinking {
            thinking: block.thinking,
            signature: block.signature,
        }),
        SdkContentBlock::RedactedThinking(block) => {
            Ok(ContentBlock::RedactedThinking { data: block.data })
        }
        SdkContentBlock::ToolUse(block) => Ok(ContentBlock::ToolUse {
            id: block.id,
            name: block.name,
            input: block.input,
        }),
        other => Err(LlmError::Anthropic(MessageError::ApiError(format!(
            "unsupported Anthropic content block: {:?}",
            short_kind(other.kind())
        )))),
    }
}

// ── Error mapping ────────────────────────────────────────────────────────

fn status_for_kind(kind: anthropic::ApiErrorKind) -> Option<u16> {
    use anthropic::ApiErrorKind as Kind;
    match kind {
        Kind::BadRequest => Some(400),
        Kind::Authentication => Some(401),
        Kind::PaymentRequired => Some(402),
        Kind::PermissionDenied => Some(403),
        Kind::NotFound => Some(404),
        Kind::RequestTimeout => Some(408),
        Kind::Conflict => Some(409),
        Kind::PreconditionFailed => Some(412),
        Kind::ContentTooLarge => Some(413),
        Kind::UnprocessableEntity => Some(422),
        Kind::RateLimit => Some(429),
        Kind::RequestHeaderFieldsTooLarge => Some(431),
        Kind::ClientClosedRequest => Some(499),
        Kind::InternalServerError => Some(500),
        Kind::NotImplemented => Some(501),
        Kind::ServiceUnavailable => Some(503),
        Kind::GatewayTimeout => Some(504),
        Kind::Overloaded => Some(529),
        _ => None,
    }
}

fn client_config_error(error: &anthropic::ConfigError) -> &'static str {
    match error {
        anthropic::ConfigError::InvalidUrl { .. } => "invalid Anthropic base_url",
        anthropic::ConfigError::Transport { .. } => {
            "failed to initialize the Anthropic HTTP transport"
        }
        _ => "invalid Anthropic client configuration",
    }
}

fn http_error(status: u16, body: &str, retry_after: Option<Duration>) -> LlmError {
    LlmError::HttpError {
        status,
        class: crate::transport::classify_http_error(status, body),
        retry_after,
    }
}

fn map_api_error(error: &anthropic::ApiError) -> LlmError {
    let status = if error.status().is_success() {
        status_for_kind(error.kind())
    } else {
        Some(error.status().as_u16())
    };
    if let Some(status) = status {
        return http_error(status, error.raw_body(), error.retry_after());
    }
    if error.is_retryable() {
        LlmError::Request("Anthropic returned a retryable error".to_string())
    } else {
        LlmError::Anthropic(MessageError::ApiError(
            "Anthropic returned an error response".to_string(),
        ))
    }
}

fn map_error_event(event: &anthropic::error::ErrorEvent) -> LlmError {
    if let Some(status) = status_for_kind(event.kind()) {
        return http_error(status, event.raw_body(), event.retry_after());
    }
    let kind = format!("{:?}", event.kind());
    if event.is_retryable() {
        LlmError::Request(format!("Anthropic stream error: {kind}"))
    } else {
        LlmError::Anthropic(MessageError::ApiError(format!(
            "Anthropic stream error: {kind}"
        )))
    }
}

fn map_accumulate_error(error: &anthropic::streaming::AccumulateError) -> LlmError {
    match error {
        anthropic::streaming::AccumulateError::Incomplete => {
            LlmError::Request("Anthropic stream ended before the message was complete".to_string())
        }
        _ => LlmError::StreamParse("Anthropic stream could not be accumulated".to_string()),
    }
}

fn map_call_error(error: CallError) -> LlmError {
    if let Some(api) = error.downcast_ref::<anthropic::ApiError>() {
        return map_api_error(api);
    }
    if let Some(event) = error.downcast_ref::<anthropic::error::ErrorEvent>() {
        return map_error_event(event);
    }
    if let Some(accumulate) = error.downcast_ref::<anthropic::streaming::AccumulateError>() {
        return map_accumulate_error(accumulate);
    }
    match error {
        CallError::Timeout(timeout) => LlmError::Request(timeout.to_string()),
        CallError::Connection(connection) => LlmError::Request(connection.to_string()),
        CallError::Request(request) => {
            LlmError::Anthropic(MessageError::ApiError(request.to_string()))
        }
        CallError::Decode(_) => LlmError::Anthropic(MessageError::ApiError(
            "Anthropic returned a response that could not be decoded".to_string(),
        )),
        _ => LlmError::Anthropic(MessageError::ApiError(
            "Anthropic request failed".to_string(),
        )),
    }
}

fn map_stream_error(error: StreamError) -> LlmError {
    if let Some(api) = error.downcast_ref::<anthropic::ApiError>() {
        return map_api_error(api);
    }
    if let Some(event) = error.downcast_ref::<anthropic::error::ErrorEvent>() {
        return map_error_event(event);
    }
    if let Some(accumulate) = error.downcast_ref::<anthropic::streaming::AccumulateError>() {
        return map_accumulate_error(accumulate);
    }
    match error {
        StreamError::Timeout(timeout) => LlmError::Request(timeout.to_string()),
        StreamError::Connection(connection) => LlmError::Request(connection.to_string()),
        StreamError::Decode(_) => {
            LlmError::StreamParse("Anthropic stream event could not be decoded".to_string())
        }
        _ => LlmError::Anthropic(MessageError::ApiError(
            "Anthropic stream failed".to_string(),
        )),
    }
}

// ── Adapter ──────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct AnthropicAdapter {
    credentials: Arc<dyn CredentialProvider>,
    client: Result<anthropic::Client, &'static str>,
}

impl AnthropicAdapter {
    pub fn new(api_key: impl Into<String>, base_url: impl Into<String>) -> Self {
        Self::new_with_auth(Arc::new(ApiKeyProvider::new(api_key)), base_url)
    }

    fn build_client(base_url: impl Into<String>) -> Result<anthropic::Client, &'static str> {
        anthropic::Client::builder()
            .base_url(sdk_base_url(&base_url.into()))
            .without_auth()
            .max_retries(0)
            .timeout(anthropic::Client::DEFAULT_TIMEOUT)
            .read_timeout(Some(Duration::from_secs(120)))
            .build()
            .map_err(|error| client_config_error(&error))
    }

    /// Build the adapter with request-time credential resolution.
    pub fn new_with_auth(
        credentials: Arc<dyn CredentialProvider>,
        base_url: impl Into<String>,
    ) -> Self {
        Self {
            credentials,
            client: Self::build_client(base_url),
        }
    }

    pub(crate) fn try_new_with_auth(
        credentials: Arc<dyn CredentialProvider>,
        base_url: impl Into<String>,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            credentials,
            client: Ok(Self::build_client(base_url)?),
        })
    }

    fn client(&self) -> Result<&anthropic::Client, LlmError> {
        self.client
            .as_ref()
            .map_err(|message| LlmError::Anthropic(MessageError::ApiError((*message).to_string())))
    }

    async fn auth_header(
        &self,
    ) -> Result<(&'static str, anthropic::header::HeaderValue), LlmError> {
        let credential = self.credentials.resolve_with_kind().await?;
        let (name, value) = match credential {
            LegacyCredential::ApiKey(key) => ("x-api-key", key.expose_secret().to_owned()),
            LegacyCredential::Bearer(token) => {
                ("authorization", format!("Bearer {}", token.expose_secret()))
            }
            LegacyCredential::None => {
                return Err(LlmError::Auth(
                    "Anthropic requires an API key or bearer token".to_string(),
                ));
            }
        };
        let value = anthropic::header::HeaderValue::from_bytes(value.as_bytes())
            .map_err(|_| LlmError::Auth("invalid Anthropic credential header value".to_string()))?;
        Ok((name, value))
    }

    fn response_from_message(
        message: SdkMessage,
        request_body: Option<LlmRequestBody>,
    ) -> Result<LlmResponse, LlmError> {
        let mut blocks = Vec::with_capacity(message.content.len());
        for block in message.content {
            blocks.push(convert_content_block(block)?);
        }
        let stop_reason =
            parse_stop_reason(message.stop_reason.as_ref().map(SdkStopReason::as_str));
        let usage = usage_from_sdk(&message.usage);
        Ok(LlmResponse {
            blocks,
            phase: None,
            stop_reason,
            usage,
            request_body,
            state_update: ProviderStateUpdate::Unchanged,
        })
    }
}

impl LlmClient for AnthropicAdapter {
    async fn stream_message(
        &self,
        request: &CreateMessageParams,
        _provider_state: Option<&ProviderConversationState>,
        events: &dyn ProviderProgressSink,
    ) -> Result<LlmResponse, LlmError> {
        let params = sdk_params(request)?;
        let client = self.client()?;
        let (header_name, header_value) = self.auth_header().await?;
        let capture = RequestBodyCapture::default();

        let mut stream = client
            .messages()
            .create_stream(&params)
            .header(header_name, header_value)
            .middleware(capture.clone().middleware())
            .accumulate()
            .await
            .map_err(map_call_error)?;

        while let Some(event) = stream.try_next().await.map_err(map_stream_error)? {
            match event {
                MessageStreamEvent::MessageStart(start) => {
                    events.send(ProviderProgress::ModelInfo(ModelCallParams {
                        model: start.message.model.to_string(),
                        max_tokens: request.max_tokens,
                        thinking_budget: request
                            .thinking
                            .as_ref()
                            .map(|thinking| clamp_token_count(thinking.budget_tokens as u64)),
                        reasoning_effort: request.reasoning_effort.map(Into::into),
                        extra_body: request
                            .thinking
                            .as_ref()
                            .map(|thinking| serde_json::json!({"thinking": thinking}).to_string()),
                    }));
                }
                MessageStreamEvent::ContentBlockStart(start) => match start.content_block {
                    ContentBlockStartEventContentBlock::Text(block) => {
                        if !block.text.is_empty() {
                            events.send(ProviderProgress::TextDelta(block.text));
                        }
                    }
                    ContentBlockStartEventContentBlock::Thinking(block) => {
                        for chunk in thinking_start_events(&block.thinking) {
                            events.send(ProviderProgress::Thinking(chunk));
                        }
                    }
                    ContentBlockStartEventContentBlock::RedactedThinking(_)
                    | ContentBlockStartEventContentBlock::ToolUse(_) => {}
                    other => {
                        return Err(LlmError::Anthropic(MessageError::ApiError(format!(
                            "unsupported Anthropic content block: {:?}",
                            short_kind(other.kind())
                        ))));
                    }
                },
                MessageStreamEvent::ContentBlockDelta(delta) => match delta.delta {
                    SdkContentBlockDelta::Text(delta) => {
                        if !delta.text.is_empty() {
                            events.send(ProviderProgress::TextDelta(delta.text));
                        }
                    }
                    SdkContentBlockDelta::Thinking(delta) => {
                        events.send(ProviderProgress::Thinking(ThinkingChunk::Delta(
                            delta.thinking,
                        )));
                    }
                    _ => {}
                },
                MessageStreamEvent::ContentBlockStop(stop) => {
                    let is_thinking = stream
                        .message_so_far()
                        .and_then(|message| {
                            let index = usize::try_from(stop.index).ok()?;
                            message.content.get(index)
                        })
                        .is_some_and(|block| matches!(block, SdkContentBlock::Thinking(_)));
                    if is_thinking {
                        events.send(ProviderProgress::Thinking(ThinkingChunk::Finished));
                    }
                }
                MessageStreamEvent::MessageDelta(delta) => {
                    if delta.usage.is_some()
                        && let Some(message) = stream.message_so_far()
                        && let Some(usage) = usage_from_sdk(&message.usage)
                    {
                        events.send(ProviderProgress::Usage(usage));
                    }
                }
                MessageStreamEvent::MessageStop(_) => {}
                other => {
                    #[cfg(feature = "telemetry")]
                    tracing::warn!(
                        "Unknown Anthropic SSE event type: {:?}",
                        short_kind(other.kind())
                    );
                    #[cfg(not(feature = "telemetry"))]
                    let _ = other;
                }
            }
        }

        let message = stream.final_message().await.map_err(map_stream_error)?;
        Self::response_from_message(message, capture.take())
    }

    async fn create_message(
        &self,
        request: &CreateMessageParams,
        _provider_state: Option<&ProviderConversationState>,
    ) -> Result<LlmResponse, LlmError> {
        let params = sdk_params(request)?;
        let client = self.client()?;
        let (header_name, header_value) = self.auth_header().await?;
        let capture = RequestBodyCapture::default();

        let message = client
            .messages()
            .create(&params)
            .header(header_name, header_value)
            .middleware(capture.clone().middleware())
            .await
            .map_err(map_call_error)?;

        Self::response_from_message(message, capture.take())
    }
}

#[cfg(test)]
mod tests;
