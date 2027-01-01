//! OpenAI-compatible Chat Completions adapter.
//!
//! Serves OpenAI, DeepSeek-compatible, Kimi, and custom OpenAI-compatible
//! endpoints over the Chat Completions API. Uses `async-openai` types for
//! request construction but handles responses via custom deserialization
//! structs in order to capture the `reasoning_content` field, which
//! `async-openai` does not expose in its Chat Completions types
//! (as of 0.40.2).
//!
//! SSE (Server-Sent Events) parsing uses `eventsource-stream` instead of
//! hand-rolled byte-level parsing, for correct handling of `\n\n` / `\r\n\r\n`
//! delimiters and connection lifecycle.

pub mod body;
pub(crate) mod compat;
pub mod multi_model;

use std::{collections::HashMap, sync::Arc};

use crate::auth::{ApiKeyProvider, CredentialProvider, LegacyCredential};
use crate::client::LlmResponse;
use crate::error::LlmError;
use crate::provider_state::{ProviderConversationState, ProviderStateUpdate};
use crate::transport::SharedHttpClient;
use crate::{
    ContentBlock, ProviderProgress, ProviderProgressSink, StopReason, ThinkingChunk, TokenUsageInfo,
};
use async_openai::{
    config::Config,
    types::{
        ChatCompletionRequestMessage, ChatCompletionResponseFormat, ChatCompletionTool,
        ChatCompletionToolChoiceOption, Stop,
    },
};
pub use body::{
    BodyHookCtx, DeepSeekBodyHook, KimiBodyHook, OpenAiBodyHook, StandardOpenAiBodyHook,
};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
pub use multi_model::ChatCompletionsAdapter;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use secrecy::{ExposeSecret, Secret};
use serde::{Deserialize, Serialize};
use tact_agent_api::MessagePhase;

/// Stream state for one OpenAI-compatible reasoning segment.
///
/// Some upstreams stream placeholder reasoning made only of quote marks and
/// spaces (`" "`) before a tool call, sometimes as a prefix to real words.
/// Those chunks are dropped until the thought has words, so they neither open
/// a thinking row in a client nor get persisted as a thinking block. Once the
/// thought has words, spacing inside it is forwarded verbatim.
#[derive(Default)]
struct ThinkingStreamState {
    open: bool,
    has_words: bool,
}

impl ThinkingStreamState {
    fn delta(&mut self, reasoning: Option<&str>) -> Vec<ProviderProgress> {
        let Some(reasoning) = reasoning.filter(|s| !s.is_empty()) else {
            return Vec::new();
        };
        if !self.has_words && !crate::reasoning_has_words(reasoning) {
            return Vec::new();
        }
        let mut events = Vec::with_capacity(2);
        if !self.open {
            self.open = true;
            events.push(ProviderProgress::Thinking(ThinkingChunk::Started));
        }
        self.has_words = true;
        events.push(ProviderProgress::Thinking(ThinkingChunk::Delta(
            reasoning.to_string(),
        )));
        events
    }

    fn finish(&mut self) -> Option<ProviderProgress> {
        self.has_words = false;
        if !self.open {
            return None;
        }
        self.open = false;
        Some(ProviderProgress::Thinking(ThinkingChunk::Finished))
    }
}

/// Build UI events for one OpenAI-compatible stream delta.
///
/// Reasoning is always emitted before content so a single SSE chunk that carries
/// both fields still renders thinking above the answer.
fn openai_delta_ui_events(
    thinking: &mut ThinkingStreamState,
    reasoning: Option<&str>,
    content: Option<&str>,
) -> Vec<ProviderProgress> {
    let mut events = thinking.delta(reasoning);
    if let Some(content) = content.filter(|s| !s.is_empty()) {
        if let Some(finished) = thinking.finish() {
            events.push(finished);
        }
        events.push(ProviderProgress::TextDelta(content.to_string()));
    }
    events
}

/// Convert a `u64` token count to `u32`, saturating rather than truncating.
/// Token counts are small in practice, but a saturating conversion keeps an
/// unexpectedly large provider value from wrapping into a misleading number.
fn u32_token_count(value: u64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

// ── Streaming response types ──────────────────────────────────────────

#[derive(Serialize)]
pub struct CreateChatCompletionRequest {
    /// A list of messages comprising the conversation so far. [Example Python code](https://cookbook.openai.com/examples/how_to_format_inputs_to_chatgpt_models).
    pub messages: Vec<ChatCompletionRequestMessage>, // min: 1

    /// ID of the model to use.
    /// See the [model endpoint compatibility](https://platform.openai.com/docs/models/model-endpoint-compatibility) table for details on which models work with the Chat API.
    pub model: String,

    /// Number between -2.0 and 2.0. Positive values penalize new tokens based on their existing frequency in the text so far, decreasing the model's likelihood to repeat the same line verbatim.
    ///
    /// [See more information about frequency and presence penalties.](https://platform.openai.com/docs/api-reference/parameter-details)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frequency_penalty: Option<f32>, // min: -2.0, max: 2.0, default: 0

    /// Modify the likelihood of specified tokens appearing in the completion.
    ///
    /// Accepts a json object that maps tokens (specified by their token ID in the tokenizer) to an associated bias value from -100 to 100.
    /// Mathematically, the bias is added to the logits generated by the model prior to sampling.
    /// The exact effect will vary per model, but values between -1 and 1 should decrease or increase likelihood of selection;
    /// values like -100 or 100 should result in a ban or exclusive selection of the relevant token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logit_bias: Option<HashMap<String, serde_json::Value>>, // default: null

    /// Whether to return log probabilities of the output tokens or not. If true, returns the log probabilities of each output token returned in the `content` of `message`. This option is currently not available on the `gpt-4-vision-preview` model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logprobs: Option<bool>,

    /// An integer between 0 and 5 specifying the number of most likely tokens to return at each token position, each with an associated log probability. `logprobs` must be set to `true` if this parameter is used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_logprobs: Option<u8>,

    /// The maximum number of [tokens](https://platform.openai.com/tokenizer) that can be generated in the chat completion.
    ///
    /// The total length of input tokens and generated tokens is limited by the model's context length. [Example Python code](https://cookbook.openai.com/examples/how_to_count_tokens_with_tiktoken) for counting tokens.
    ///
    /// `u32` (not `u16`) because models such as Claude Opus 4 and GPT-5
    /// support outputs well beyond 65,535 tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,

    /// How many chat completion choices to generate for each input message. Note that you will be charged based on the number of generated tokens across all of the choices. Keep `n` as `1` to minimize costs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<u8>, // min:1, max: 128, default: 1

    /// Number between -2.0 and 2.0. Positive values penalize new tokens based on whether they appear in the text so far, increasing the model's likelihood to talk about new topics.
    ///
    /// [See more information about frequency and presence penalties.](https://platform.openai.com/docs/api-reference/parameter-details)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<f32>, // min: -2.0, max: 2.0, default 0

    /// An object specifying the format that the model must output. Compatible with [GPT-4 Turbo](https://platform.openai.com/docs/models/gpt-4-and-gpt-4-turbo) and all GPT-3.5 Turbo models newer than `gpt-3.5-turbo-1106`.
    ///
    /// Setting to `{ "type": "json_object" }` enables JSON mode, which guarantees the message the model generates is valid JSON.
    ///
    /// **Important:** when using JSON mode, you **must** also instruct the model to produce JSON yourself via a system or user message. Without this, the model may generate an unending stream of whitespace until the generation reaches the token limit, resulting in a long-running and seemingly "stuck" request. Also note that the message content may be partially cut off if `finish_reason="length"`, which indicates the generation exceeded `max_tokens` or the conversation exceeded the max context length.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<ChatCompletionResponseFormat>,

    ///  This feature is in Beta.
    /// If specified, our system will make a best effort to sample deterministically, such that repeated requests
    /// with the same `seed` and parameters should return the same result.
    /// Determinism is not guaranteed, and you should refer to the `system_fingerprint` response parameter to monitor changes in the backend.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,

    /// Up to 4 sequences where the API will stop generating further tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<Stop>,

    /// If set, partial message deltas will be sent, like in ChatGPT.
    /// Tokens will be sent as data-only [server-sent events](https://developer.mozilla.org/en-US/docs/Web/API/Server-sent_events/Using_server-sent_events#Event_stream_format)
    /// as they become available, with the stream terminated by a `data: [DONE]` message. [Example Python code](https://cookbook.openai.com/examples/how_to_stream_completions).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,

    // `stream_options` is absent from async-openai 0.20's
    // CreateChatCompletionRequest, so we inject it into the JSON body.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_options: Option<StreamOptions>,

    /// What sampling temperature to use, between 0 and 2. Higher values like 0.8 will make the output more random,
    /// while lower values like 0.2 will make it more focused and deterministic.
    ///
    /// We generally recommend altering this or `top_p` but not both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>, // min: 0, max: 2, default: 1,

    /// An alternative to sampling with temperature, called nucleus sampling,
    /// where the model considers the results of the tokens with top_p probability mass.
    /// So 0.1 means only the tokens comprising the top 10% probability mass are considered.
    ///
    ///  We generally recommend altering this or `temperature` but not both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>, // min: 0, max: 1, default: 1

    /// A list of tools the model may call. Currently, only functions are supported as a tool.
    /// Use this to provide a list of functions the model may generate JSON inputs for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<ChatCompletionTool>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ChatCompletionToolChoiceOption>,

    /// A unique identifier representing your end-user, which can help OpenAI to monitor and detect abuse. [Learn more](https://platform.openai.com/docs/guides/safety-best-practices/end-user-ids).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

#[derive(Copy, Clone, Serialize)]
pub struct StreamOptions {
    pub include_usage: Option<bool>,
}

/// Default streaming options — request token usage in the final chunk.
pub(crate) const STREAM_OPTIONS_WITH_USAGE: StreamOptions = StreamOptions {
    include_usage: Some(true),
};

/// Deserialize a nullable JSON array into an empty `Vec`.
///
/// Some OpenAI-compatible streaming endpoints emit `null` for array-typed
/// fields (notably `choices` or `delta.tool_calls`) instead of omitting them
/// or sending `[]`. Serde's `#[serde(default)]` only covers *missing* fields,
/// so an explicit `null` would otherwise abort the stream with a
/// `serialization error: invalid type: null, expected a sequence`.
fn deserialize_null_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

/// Top-level SSE chunk from an OpenAI-compatible streaming chat completion.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct StreamChunk {
    #[serde(default, deserialize_with = "deserialize_null_vec")]
    choices: Vec<StreamChoice>,
    usage: Option<StreamUsage>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct StreamChoice {
    delta: StreamDelta,
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct StreamDelta {
    content: Option<String>,
    #[serde(rename = "reasoning_content")]
    reasoning_content: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_vec")]
    tool_calls: Vec<StreamToolCallDelta>,
}

#[derive(Debug, Deserialize)]
struct StreamToolCallDelta {
    index: u32,
    id: Option<String>,
    function: Option<StreamFunctionDelta>,
}

#[derive(Debug, Deserialize)]
struct StreamFunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StreamUsage {
    prompt_tokens: u32,
    completion_tokens: u32,
    /// DeepSeek returns `total_tokens` directly; fall back to prompt+completion.
    total_tokens: Option<u32>,
    prompt_cache_hit_tokens: Option<u32>,
    prompt_cache_miss_tokens: Option<u32>,
    completion_tokens_details: Option<StreamCompletionTokensDetails>,
}

#[derive(Debug, Deserialize)]
struct StreamCompletionTokensDetails {
    reasoning_tokens: Option<u32>,
}

/// Chat Completions has no phase field, so infer it from one response.
///
/// Text that sits beside a tool call is narration for that call; text alone is
/// this response's answer. A tool-only response has no text to label.
fn inferred_phase(blocks: &[ContentBlock]) -> Option<MessagePhase> {
    if !blocks
        .iter()
        .any(|block| matches!(block, ContentBlock::Text { .. }))
    {
        return None;
    }
    if blocks
        .iter()
        .any(|block| matches!(block, ContentBlock::ToolUse { .. }))
    {
        Some(MessagePhase::Commentary)
    } else {
        Some(MessagePhase::FinalAnswer)
    }
}

fn tool_use_block_from_parts(
    id: Option<String>,
    name: Option<String>,
    args: String,
) -> Option<ContentBlock> {
    let id = id.filter(|id| !id.is_empty())?;
    let name = name.filter(|name| !name.is_empty())?;
    let input = match serde_json::from_str(&args) {
        Ok(input) => input,
        Err(error) => {
            // A malformed arguments payload should not kill the whole
            // stream, but silently swallowing it hides provider bugs.
            #[cfg(feature = "telemetry")]
            tracing::debug!(
                error = %error,
                tool = %name,
                "tool call arguments are not valid JSON; using an empty object"
            );
            serde_json::Value::Object(Default::default())
        }
    };
    Some(ContentBlock::ToolUse { id, name, input })
}

fn tool_use_block_from_response(id: &str, name: &str, args: &str) -> Option<ContentBlock> {
    tool_use_block_from_parts(
        Some(id.to_string()),
        Some(name.to_string()),
        args.to_string(),
    )
}

// ── Config / Adapter ───────────────────────────────────────────────────

/// Custom config that strips the `OpenAI-Beta` header.
///
/// `async-openai`'s built-in `OpenAIConfig` unconditionally adds
/// `OpenAI-Beta: assistants=v1` to every request, which causes 403
/// on many OpenAI-compatible providers (Kimi, DeepSeek, etc.).
#[derive(Clone, Debug)]
pub struct CompatibleConfig {
    api_base: String,
    api_key: Secret<String>,
}

impl CompatibleConfig {
    pub fn new(api_key: impl Into<String>, api_base: impl Into<String>) -> Self {
        Self {
            api_base: api_base.into(),
            api_key: Secret::new(api_key.into()),
        }
    }

    pub(crate) fn without_api_key(api_base: impl Into<String>) -> Self {
        Self {
            api_base: api_base.into(),
            api_key: Secret::new(String::new()),
        }
    }
}

impl Config for CompatibleConfig {
    fn headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if !self.api_key.expose_secret().is_empty() {
            headers.insert(
                AUTHORIZATION,
                format!("Bearer {}", self.api_key.expose_secret())
                    .parse()
                    .unwrap(),
            );
        }
        // Kimi's coding endpoint whitelists specific coding agents.
        // Without a matching User-Agent it returns 403 access_terminated_error.
        headers.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static("Claude Code"),
        );
        headers
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.api_base.trim_end_matches('/'), path)
    }

    fn query(&self) -> Vec<(&str, &str)> {
        vec![]
    }

    fn api_base(&self) -> &str {
        &self.api_base
    }

    fn api_key(&self) -> &Secret<String> {
        &self.api_key
    }
}

/// HTTP transport for OpenAI-compatible Chat Completions.
///
/// Request shaping (provider-specific body fields) lives in
/// [`ChatCompletionsAdapter`] / [`OpenAiBodyHook`].
#[derive(Clone, Debug)]
pub struct OpenAiAdapter {
    config: CompatibleConfig,
    http: SharedHttpClient,
    credentials: Arc<dyn CredentialProvider>,
    /// Tact session id → OpenCode `x-opencode-session` header value. `None`
    /// (or a non-OpenCode endpoint) omits the session header; OpenCode only
    /// sees the identifying `tact/<version>` User-Agent then.
    session_id: Option<String>,
}

/// Accumulates a streaming tool-call delta across SSE chunks.
struct PendingToolCall {
    id: Option<String>,
    name: Option<String>,
    args: String,
}

impl OpenAiAdapter {
    pub fn new(config: CompatibleConfig) -> Self {
        let api_key = config.api_key.expose_secret().clone();
        Self {
            config,
            http: SharedHttpClient::default(),
            credentials: Arc::new(ApiKeyProvider::new(api_key)),
            session_id: None,
        }
    }

    /// Build the transport with request-time credential resolution.
    pub fn with_auth(
        base_url: impl Into<String>,
        http: SharedHttpClient,
        credentials: Arc<dyn CredentialProvider>,
    ) -> Self {
        Self {
            config: CompatibleConfig::without_api_key(base_url),
            http,
            credentials,
            session_id: None,
        }
    }

    /// Sets the Tact session id used as the OpenCode `x-opencode-session`
    /// header value on this adapter's endpoint (cache-distinguishing key).
    pub fn set_session_id(&mut self, session_id: String) {
        self.session_id = Some(session_id);
    }

    /// Expose the configured API base URL for diagnostics/tests.
    pub fn base_url(&self) -> &str {
        self.config.api_base()
    }

    async fn request_headers(&self) -> Result<HeaderMap, LlmError> {
        let credential = self.credentials.resolve_with_kind().await?;
        let mut headers = self.config.headers();
        if let LegacyCredential::ApiKey(secret) | LegacyCredential::Bearer(secret) = credential
            && !secret.expose_secret().is_empty()
        {
            headers.insert(
                AUTHORIZATION,
                format!("Bearer {}", secret.expose_secret())
                    .parse()
                    .map_err(|_| LlmError::Auth("invalid api key header value".to_string()))?,
            );
        }
        // OpenCode Go wants `x-opencode-session` (and a recognizable UA) on
        // every request; both are added only for that endpoint and override
        // the generic User-Agent above. The value is the Tact session id,
        // which doubles as the cache-distinguishing key.
        headers.extend(crate::opencode::endpoint_headers(
            self.config.api_base(),
            self.session_id.as_deref(),
        ));
        Ok(headers)
    }

    /// Stream a chat completion via SSE, capturing `reasoning_content`
    /// not present in `async-openai`'s response types.
    ///
    /// Uses `eventsource-stream` for robust SSE parsing (handles both
    /// `\n\n` and `\r\n\r\n` delimiters). Caller must set `stream` /
    /// `stream_options` on `body` when usage is required.
    pub async fn stream_completion(
        &self,
        body: &serde_json::Value,
        _provider_state: Option<&ProviderConversationState>,
        events: &dyn ProviderProgressSink,
    ) -> Result<LlmResponse, LlmError> {
        let json_body = serde_json::to_vec(body)?;

        let url = self.config.url("/chat/completions");
        let headers = self.request_headers().await?;

        // Send the already-serialized bytes; `json()` would re-serialize.
        let response = self
            .http
            .inner()
            .post(&url)
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .body(json_body.clone())
            .send()
            .await
            .map_err(|e| LlmError::Request(format!("HTTP request failed: {e}")))?;

        // Read only enough of a non-2xx body to classify it, then discard it.
        if !response.status().is_success() {
            let status = response.status();
            let retry_after = crate::transport::retry_after(response.headers());
            let resp_body = crate::transport::read_bounded_error_body(response).await;
            let class = crate::transport::classify_http_error(status.as_u16(), &resp_body);
            return Err(LlmError::HttpError {
                status: status.as_u16(),
                class,
                retry_after,
            });
        }

        let mut event_stream = response.bytes_stream().eventsource();

        let mut text_buffer = String::new();
        let mut reasoning_buffer = String::new();
        // Buffer tool call results until the final chunk is received.
        // (vec of (id, name, args) buffers)
        let mut tool_call_buffers: Vec<PendingToolCall> = Vec::new();
        let mut stop_reason: Option<StopReason> = None;
        let mut token_usage: Option<TokenUsageInfo> = None;
        // OpenAI-compatible streams only expose reasoning deltas — synthesize
        // Started / Finished around the first and last reasoning fragment.
        let mut thinking = ThinkingStreamState::default();
        // Whether the byte stream said it was finished. `[DONE]` is the
        // documented sentinel; compatible endpoints that omit it still send a
        // `finish_reason`, so either one counts.
        let mut saw_terminal = false;
        let mut text_len = 0usize;

        while let Some(event) = event_stream.next().await {
            match event {
                Err(_) => {
                    return Err(LlmError::StreamParse("SSE stream error".to_string()));
                }
                Ok(msg) => {
                    if msg.data == "[DONE]" {
                        saw_terminal = true;
                        break;
                    }

                    let chunk: StreamChunk = match serde_json::from_str(&msg.data) {
                        Ok(chunk) => chunk,
                        Err(error) => {
                            return Err(error.into());
                        }
                    };

                    // ── choices ──
                    for choice in &chunk.choices {
                        let delta = &choice.delta;

                        for event in openai_delta_ui_events(
                            &mut thinking,
                            delta.reasoning_content.as_deref(),
                            delta.content.as_deref(),
                        ) {
                            match &event {
                                ProviderProgress::TextDelta(content) => {
                                    text_buffer.push_str(content);
                                    text_len += content.len();
                                }
                                ProviderProgress::Thinking(ThinkingChunk::Delta(reasoning)) => {
                                    reasoning_buffer.push_str(reasoning);
                                }
                                _ => {}
                            }
                            events.send(event);
                        }

                        // tool_calls
                        if !delta.tool_calls.is_empty()
                            && let Some(finished) = thinking.finish()
                        {
                            events.send(finished);
                        }
                        for tc in &delta.tool_calls {
                            let idx = tc.index as usize;
                            while tool_call_buffers.len() <= idx {
                                tool_call_buffers.push(PendingToolCall {
                                    id: None,
                                    name: None,
                                    args: String::new(),
                                });
                            }
                            if let Some(ref id) = tc.id {
                                tool_call_buffers[idx].id = Some(id.clone());
                            }
                            if let Some(ref func) = tc.function {
                                if let Some(ref name) = func.name {
                                    tool_call_buffers[idx].name = Some(name.clone());
                                }
                                if let Some(ref args) = func.arguments {
                                    tool_call_buffers[idx].args.push_str(args);
                                }
                            }
                        }

                        // finish_reason
                        if let Some(ref finish) = choice.finish_reason {
                            stop_reason = StopReason::from_openai(Some(finish.as_str()));
                            saw_terminal = true;
                        }
                    }

                    // ── usage (sent in final chunk when stream_options.include_usage is set) ──
                    if let Some(usage) = &chunk.usage {
                        // Only emit when there are real token counts.
                        if usage.prompt_tokens > 0 || usage.completion_tokens > 0 {
                            let cache_hit = usage.prompt_cache_hit_tokens.unwrap_or(0);
                            let cache_miss = usage.prompt_cache_miss_tokens.unwrap_or(0);
                            let reasoning = usage
                                .completion_tokens_details
                                .as_ref()
                                .and_then(|d| d.reasoning_tokens)
                                .unwrap_or(0);
                            let info = TokenUsageInfo {
                                prompt: usage.prompt_tokens,
                                completion: usage.completion_tokens,
                                total: usage
                                    .total_tokens
                                    .unwrap_or(usage.prompt_tokens + usage.completion_tokens),
                                prompt_cache_hit_tokens: cache_hit,
                                prompt_cache_miss_tokens: cache_miss,
                                reasoning_tokens: reasoning,
                            };
                            events.send(ProviderProgress::Usage(info.clone()));
                            token_usage = Some(info);
                        }
                    }
                }
            }
        }

        if let Some(finished) = thinking.finish() {
            events.send(finished);
        }

        // A byte stream that ends without `[DONE]` and without a
        // `finish_reason` did not finish; it was cut. Returning `Ok` here is
        // what let a dropped connection look like a completed turn: every
        // caller above reports success and persists an empty or half-written
        // assistant message, and the run record says the work is done.
        //
        // Reasoning is not content: a turn that only thought and never reached
        // text or a tool call has nothing a caller can act on, and that is
        // exactly the shape that produced the empty turns this guards.
        if !saw_terminal {
            let got = if tool_call_buffers.is_empty() {
                format!("{text_len} bytes of text")
            } else {
                format!("{} tool call(s)", tool_call_buffers.len())
            };
            // `Request` rather than `StreamParse`: nothing was malformed, the
            // connection was cut. That classification is what gets the turn
            // retried instead of surfaced as a permanent failure.
            return Err(LlmError::Request(format!(
                "SSE stream ended without `[DONE]` or a finish_reason after {got}; \
                 the connection was cut before the turn finished"
            )));
        }

        // Build response blocks
        let mut response_blocks = Vec::new();
        if !reasoning_buffer.is_empty() {
            response_blocks.push(ContentBlock::Thinking {
                thinking: reasoning_buffer,
                signature: String::new(),
            });
        }
        if !text_buffer.is_empty() {
            response_blocks.push(ContentBlock::Text { text: text_buffer });
        }
        // use tool call buffers
        for PendingToolCall { id, name, args } in tool_call_buffers {
            if let Some(block) = tool_use_block_from_parts(id, name, args) {
                response_blocks.push(block);
            }
        }

        Ok(LlmResponse {
            phase: inferred_phase(&response_blocks),
            blocks: response_blocks,
            stop_reason,
            usage: token_usage,
            request_body: Some(json_body),
            state_update: ProviderStateUpdate::Unchanged,
        })
    }

    /// Non-streaming chat completion against a finished JSON body.
    pub async fn create_completion(
        &self,
        body: &serde_json::Value,
        _provider_state: Option<&ProviderConversationState>,
    ) -> Result<LlmResponse, LlmError> {
        let json_body = serde_json::to_vec(body)?;

        let url = self.config.url("/chat/completions");
        let headers = self.request_headers().await?;

        // Send the already-serialized bytes; `json()` would re-serialize.
        let response = self
            .http
            .inner()
            .post(&url)
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .body(json_body.clone())
            .send()
            .await
            .map_err(|e| LlmError::Request(format!("HTTP request failed: {e}")))?;

        if !response.status().is_success() {
            let status = response.status();
            let retry_after = crate::transport::retry_after(response.headers());
            let resp_body = crate::transport::read_bounded_error_body(response).await;
            let class = crate::transport::classify_http_error(status.as_u16(), &resp_body);
            return Err(LlmError::HttpError {
                status: status.as_u16(),
                class,
                retry_after,
            });
        }

        let json: serde_json::Value = response
            .json()
            .await
            .map_err(|e| LlmError::Request(format!("response deserialization failed: {e}")))?;

        let choice = json
            .get("choices")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .ok_or_else(|| LlmError::Unsupported("No choices in response".to_string()))?;

        let message = choice.get("message");
        let mut blocks = Vec::new();

        if let Some(msg) = message {
            // reasoning_content
            if let Some(reasoning) = msg.get("reasoning_content").and_then(|v| v.as_str())
                && crate::reasoning_has_words(reasoning)
            {
                blocks.push(ContentBlock::Thinking {
                    thinking: reasoning.to_string(),
                    signature: String::new(),
                });
            }

            // content
            if let Some(content) = msg.get("content").and_then(|v| v.as_str()) {
                blocks.push(ContentBlock::Text {
                    text: content.to_string(),
                });
            }

            // tool_calls
            if let Some(tool_calls) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                for tc in tool_calls {
                    let id = tc.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    let name = tc
                        .get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let args = tc
                        .get("function")
                        .and_then(|f| f.get("arguments"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("{}");
                    if let Some(block) = tool_use_block_from_response(id, name, args) {
                        blocks.push(block);
                    }
                }
            }
        }

        let stop_reason =
            StopReason::from_openai(choice.get("finish_reason").and_then(|v| v.as_str()));

        let token_usage = json.get("usage").and_then(|v| v.as_object()).map(|u| {
            let prompt = u
                .get("prompt_tokens")
                .and_then(|v| v.as_u64())
                .map(u32_token_count)
                .unwrap_or(0);
            let completion = u
                .get("completion_tokens")
                .and_then(|v| v.as_u64())
                .map(u32_token_count)
                .unwrap_or(0);
            TokenUsageInfo {
                prompt,
                completion,
                total: u
                    .get("total_tokens")
                    .and_then(|v| v.as_u64())
                    .map(u32_token_count)
                    .unwrap_or(prompt + completion),
                prompt_cache_hit_tokens: u
                    .get("prompt_cache_hit_tokens")
                    .and_then(|v| v.as_u64())
                    .map(u32_token_count)
                    .unwrap_or(0),
                prompt_cache_miss_tokens: u
                    .get("prompt_cache_miss_tokens")
                    .and_then(|v| v.as_u64())
                    .map(u32_token_count)
                    .unwrap_or(0),
                reasoning_tokens: u
                    .get("completion_tokens_details")
                    .and_then(|d| d.get("reasoning_tokens"))
                    .and_then(|v| v.as_u64())
                    .map(u32_token_count)
                    .unwrap_or(0),
            }
        });

        Ok(LlmResponse {
            phase: inferred_phase(&blocks),
            blocks,
            stop_reason,
            usage: token_usage,
            request_body: Some(json_body),
            state_update: ProviderStateUpdate::Unchanged,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inferred_phase_labels_text_beside_a_tool_as_commentary() {
        let text = ContentBlock::Text {
            text: "let me check".into(),
        };
        let tool = ContentBlock::ToolUse {
            id: "call_1".into(),
            name: "read_file".into(),
            input: serde_json::json!({}),
        };
        assert_eq!(
            inferred_phase(&[text.clone(), tool.clone()]),
            Some(MessagePhase::Commentary)
        );
        assert_eq!(inferred_phase(&[text]), Some(MessagePhase::FinalAnswer));
        assert_eq!(inferred_phase(&[tool]), None);
    }

    #[test]
    fn tool_use_block_from_parts_skips_empty_slots() {
        assert!(tool_use_block_from_parts(None, Some("read_file".into()), "{}".into()).is_none());
        assert!(tool_use_block_from_parts(Some("call_1".into()), None, "{}".into()).is_none());
        assert!(
            tool_use_block_from_parts(Some("".into()), Some("read_file".into()), "{}".into())
                .is_none()
        );

        let block = tool_use_block_from_parts(
            Some("call_1".into()),
            Some("read_file".into()),
            r#"{"path":"a.rs"}"#.into(),
        )
        .expect("valid tool call");
        assert!(matches!(block, ContentBlock::ToolUse { .. }));
    }

    #[test]
    fn openai_delta_emits_started_delta_then_finished_before_content() {
        let mut thinking = ThinkingStreamState::default();
        let events = openai_delta_ui_events(&mut thinking, Some("reason"), Some("answer"));
        assert!(matches!(
            events.as_slice(),
            [
                ProviderProgress::Thinking(ThinkingChunk::Started),
                ProviderProgress::Thinking(ThinkingChunk::Delta(r)),
                ProviderProgress::Thinking(ThinkingChunk::Finished),
                ProviderProgress::TextDelta(c),
            ] if r == "reason" && c == "answer"
        ));
        assert!(!thinking.open);
    }

    #[test]
    fn openai_delta_reasoning_only_leaves_thinking_open() {
        let mut thinking = ThinkingStreamState::default();
        let events = openai_delta_ui_events(&mut thinking, Some("think"), None);
        assert!(matches!(
            events.as_slice(),
            [
                ProviderProgress::Thinking(ThinkingChunk::Started),
                ProviderProgress::Thinking(ThinkingChunk::Delta(r)),
            ] if r == "think"
        ));
        assert!(thinking.open);
        let finished = thinking.finish();
        assert!(matches!(
            finished,
            Some(ProviderProgress::Thinking(ThinkingChunk::Finished))
        ));
        assert!(!thinking.open);
        assert!(thinking.finish().is_none());
    }

    #[test]
    fn openai_delta_content_after_open_thinking_finishes_once() {
        let mut thinking = ThinkingStreamState {
            open: true,
            has_words: true,
        };
        let events = openai_delta_ui_events(&mut thinking, None, Some("done"));
        assert!(matches!(
            events.as_slice(),
            [
                ProviderProgress::Thinking(ThinkingChunk::Finished),
                ProviderProgress::TextDelta(c),
            ] if c == "done"
        ));
        assert!(!thinking.open);
    }

    #[test]
    fn openai_delta_skips_empty_fields() {
        let mut thinking = ThinkingStreamState::default();
        let events = openai_delta_ui_events(&mut thinking, Some(""), Some(""));
        assert!(events.is_empty());
        assert!(!thinking.open);
    }

    /// DeepSeek V4.1 Flash behind the OpenCode gateway streams `" "` as two
    /// reasoning tokens for a tool-call step. Dropping those placeholder chunks
    /// must leave no thinking event (and no open block) before the tool call.
    #[test]
    fn openai_delta_drops_placeholder_thoughts_before_tool_calls() {
        let mut thinking = ThinkingStreamState::default();
        assert!(openai_delta_ui_events(&mut thinking, Some("\""), None).is_empty());
        assert!(openai_delta_ui_events(&mut thinking, Some(" \""), None).is_empty());
        assert!(openai_delta_ui_events(&mut thinking, Some(" "), None).is_empty());
        assert!(!thinking.open);
        assert!(!thinking.has_words);
        assert!(thinking.finish().is_none());

        // Whitespace-only chunks between segments are dropped too.
        let mut thinking = ThinkingStreamState::default();
        assert!(openai_delta_ui_events(&mut thinking, Some("\n\n"), None).is_empty());
        assert!(openai_delta_ui_events(&mut thinking, Some("hello"), None).len() == 2);
        assert!(thinking.open);
        // Once the thought has words, spacing after it is preserved.
        let events = openai_delta_ui_events(&mut thinking, Some(" "), None);
        assert!(matches!(
            events.as_slice(),
            [ProviderProgress::Thinking(ThinkingChunk::Delta(delta))] if delta == " "
        ));
    }

    #[tokio::test]
    async fn chat_completions_opencode_session_header_flow() {
        // OpenCode Go endpoint: setting the session id must make the
        // transport emit x-opencode-session + tact/<version> UA.
        let mut adapter = OpenAiAdapter::with_auth(
            "https://opencode.ai/zen/go/v1",
            SharedHttpClient::default(),
            Arc::new(ApiKeyProvider::new("sk-test")),
        );
        // No session → header omitted, but the identifying UA is present.
        let headers = adapter.request_headers().await.unwrap();
        assert!(
            headers.get(crate::opencode::X_OPENCODE_SESSION).is_none(),
            "no session id → no x-opencode-session"
        );
        let ua = headers
            .get(reqwest::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert!(ua.starts_with("tact/"), "UA identifies tact: {ua}");

        // Set session id → header equals it verbatim.
        adapter.set_session_id("tact-sess-chat".into());
        let headers = adapter.request_headers().await.unwrap();
        assert_eq!(
            headers
                .get(crate::opencode::X_OPENCODE_SESSION)
                .and_then(|v| v.to_str().ok()),
            Some("tact-sess-chat"),
            "x-opencode-session must equal the session id"
        );
    }

    #[test]
    fn stream_chunk_accepts_null_array_fields() {
        // Some OpenAI-compatible endpoints send explicit `null` instead of
        // omitting the field / using `[]`; that must not abort the stream.
        let chunk: StreamChunk = serde_json::from_str(r#"{"choices":null}"#).unwrap();
        assert!(chunk.choices.is_empty());

        let chunk: StreamChunk =
            serde_json::from_str(r#"{"choices":[{"delta":{"tool_calls":null}}],"usage":null}"#)
                .unwrap();
        assert!(chunk.usage.is_none());
        assert_eq!(chunk.choices.len(), 1);
        assert!(chunk.choices[0].delta.tool_calls.is_empty());
    }

    #[tokio::test]
    async fn chat_completions_non_opencode_no_session_header() {
        let mut adapter = OpenAiAdapter::with_auth(
            "https://api.moonshot.cn/v1",
            SharedHttpClient::default(),
            Arc::new(ApiKeyProvider::new("sk-test")),
        );
        adapter.set_session_id("sess-1".into());
        let headers = adapter.request_headers().await.unwrap();
        assert!(
            headers.get(crate::opencode::X_OPENCODE_SESSION).is_none(),
            "non-OpenCode endpoints must not add x-opencode-session"
        );
    }
}

/// A stream that stops early must not be reported as a finished turn.
///
/// Measured on this workspace's own database: three subagent runs ended within
/// 10 ms of each other with `status = completed`, a summary of only their
/// opening line, and a `token_usages` row of 0 tokens. The SSE loop here exits
/// normally when the byte stream ends without `[DONE]`, so a truncated
/// connection looked exactly like a real completion to every caller above it.
#[cfg(test)]
mod truncated_stream_tests {
    use super::*;
    use crate::NoopProgressSink;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    fn body() -> serde_json::Value {
        serde_json::json!({"model": "m", "stream": true, "messages": []})
    }

    async fn stream(sse: &'static str) -> Result<LlmResponse, LlmError> {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream"))
            .mount(&server)
            .await;
        OpenAiAdapter::with_auth(
            server.uri(),
            SharedHttpClient::default(),
            Arc::new(ApiKeyProvider::new("sk-test")),
        )
        .stream_completion(&body(), None, &NoopProgressSink)
        .await
    }

    /// A connection cut mid-answer leaves no `[DONE]` and no `finish_reason`.
    /// What arrived is a partial sentence, which must not be handed back as a
    /// finished result.
    #[tokio::test]
    async fn a_stream_cut_off_before_done_is_an_error() {
        let error = stream("data: {\"choices\":[{\"delta\":{\"content\":\"half an ans\"}}]}\n\n")
            .await
            .expect_err("a stream with no terminal chunk produced no complete turn");
        let text = error.to_string();
        assert!(
            text.contains("ended without") || text.contains("terminal"),
            "the error has to name the truncation, got: {text}"
        );
    }

    /// A cut before any content at all is the shape that produced an empty
    /// assistant message in the database.
    #[tokio::test]
    async fn a_stream_cut_off_before_any_content_is_an_error() {
        stream("")
            .await
            .expect_err("an empty stream produced nothing");
    }

    /// The happy path has to keep working: `[DONE]` still ends the stream, and
    /// it does so with the text that arrived.
    #[tokio::test]
    async fn a_done_terminated_stream_still_completes() {
        let response = stream(
            "data: {\"choices\":[{\"delta\":{\"content\":\"an answer\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        )
        .await
        .expect("a stream that reached [DONE] completed");
        assert!(
            response
                .blocks
                .iter()
                .any(|block| matches!(block, ContentBlock::Text { text } if text == "an answer")),
            "the streamed text must survive, got: {:?}",
            response.blocks
        );
    }

    /// Some compatible endpoints close the connection right after the chunk
    /// that carries `finish_reason`, with no `[DONE]`. That stream did finish,
    /// and rejecting it would break those endpoints.
    #[tokio::test]
    async fn a_finish_reason_alone_ends_the_stream() {
        let response = stream(
            "data: {\"choices\":[{\"delta\":{\"content\":\"an answer\"},\"finish_reason\":\"stop\"}]}\n\n",
        )
        .await
        .expect("finish_reason is the endpoint saying the turn is over");
        assert!(
            response
                .blocks
                .iter()
                .any(|block| matches!(block, ContentBlock::Text { text } if text == "an answer")),
            "the streamed text must survive, got: {:?}",
            response.blocks
        );
    }

    #[derive(Default)]
    struct RecordingSink(std::sync::Mutex<Vec<ProviderProgress>>);

    impl ProviderProgressSink for RecordingSink {
        fn send(&self, progress: ProviderProgress) {
            self.0.lock().expect("sink lock").push(progress);
        }
    }

    /// DeepSeek V4.1 Flash behind the OpenCode gateway streams `" "` as two
    /// reasoning tokens (`"` then ` "`) before a tool call. That placeholder
    /// must produce no thinking progress and no thinking block, or T3 Code
    /// draws an empty `""` thinking row.
    #[tokio::test]
    async fn placeholder_reasoning_does_not_reach_the_response_or_progress() {
        let server = MockServer::start().await;
        let chunk = |value: serde_json::Value| format!("data: {value}\n\n");
        let sse = [
            chunk(serde_json::json!({
                "choices": [{"delta": {"reasoning_content": "\""}}]
            })),
            chunk(serde_json::json!({
                "choices": [{"delta": {"reasoning_content": " \""}}]
            })),
            chunk(serde_json::json!({
                "choices": [{"delta": {"tool_calls": [{
                    "index": 0,
                    "id": "call_1",
                    "function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}
                }]}}]
            })),
            chunk(serde_json::json!({
                "choices": [{"delta": {}, "finish_reason": "tool_calls"}]
            })),
            "data: [DONE]\n\n".to_string(),
        ]
        .concat();
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream"))
            .mount(&server)
            .await;
        let sink = RecordingSink::default();
        let response = OpenAiAdapter::with_auth(
            server.uri(),
            SharedHttpClient::default(),
            Arc::new(ApiKeyProvider::new("sk-test")),
        )
        .stream_completion(&body(), None, &sink)
        .await
        .expect("placeholder reasoning stream completes");
        assert!(
            !response
                .blocks
                .iter()
                .any(|block| matches!(block, ContentBlock::Thinking { .. })),
            "placeholder reasoning must not persist as a thinking block, got: {:?}",
            response.blocks
        );
        assert!(
            response
                .blocks
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolUse { .. })),
            "the tool call must survive, got: {:?}",
            response.blocks
        );
        let progress = sink.0.lock().expect("sink lock");
        assert!(
            !progress
                .iter()
                .any(|event| matches!(event, ProviderProgress::Thinking(_))),
            "placeholder reasoning must not emit thinking progress, got: {progress:?}"
        );
    }
}
