use std::sync::Mutex;

use futures_util::future::BoxFuture;
use secrecy::SecretString;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

use super::*;
use crate::error::HttpErrorClass;
use crate::{Message, NoopProgressSink, RequiredMessageParams, Role};

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<ProviderProgress>>,
}

impl ProviderProgressSink for RecordingSink {
    fn send(&self, progress: ProviderProgress) {
        self.events
            .lock()
            .expect("progress events lock")
            .push(progress);
    }
}

#[derive(Debug)]
struct BearerProvider;

impl CredentialProvider for BearerProvider {
    fn resolve(&self) -> BoxFuture<'_, Result<SecretString, LlmError>> {
        Box::pin(async { Ok(SecretString::from("oauth-token".to_string())) })
    }

    fn resolve_with_kind(&self) -> BoxFuture<'_, Result<LegacyCredential, LlmError>> {
        Box::pin(async {
            Ok(LegacyCredential::Bearer(SecretString::from(
                "oauth-token".to_string(),
            )))
        })
    }
}

fn simple_request() -> CreateMessageParams {
    CreateMessageParams::new(RequiredMessageParams {
        model: "claude-test".to_string(),
        messages: vec![Message::new_text(Role::User, "hello")],
        max_tokens: 64,
    })
}

fn simple_message_response() -> serde_json::Value {
    serde_json::json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "content": [{"type": "text", "text": "ok"}],
        "model": "claude-test",
        "stop_reason": "end_turn",
        "stop_sequence": null,
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
}

fn error_body(kind: &str, message: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "error",
        "error": {"type": kind, "message": message}
    })
}

async fn mock_message(server: &MockServer, body: serde_json::Value) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn mock_sse(server: &MockServer, sse: &str) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(sse.to_owned(), "text/event-stream"))
        .mount(server)
        .await;
}

/// Opening `message_start` event shared by streams that only test one later
/// event (truncation, in-stream errors).
const MESSAGE_START_SSE: &str = "event: message_start\n\
     data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-test\",\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n";

/// A stream that starts normally and then fails with an `error` event.
fn error_stream_sse(error: &serde_json::Value) -> String {
    format!("{MESSAGE_START_SSE}event: error\ndata: {error}\n\n")
}

async fn mock_error(
    server: &MockServer,
    status: u16,
    body: serde_json::Value,
    retry_after: Option<&str>,
) {
    let response = ResponseTemplate::new(status).set_body_json(body);
    let response = match retry_after {
        Some(delay) => response.insert_header("retry-after", delay),
        None => response,
    };
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(response)
        .mount(server)
        .await;
}

async fn stream(sse: &str) -> Result<LlmResponse, LlmError> {
    let server = MockServer::start().await;
    mock_sse(&server, sse).await;
    AnthropicAdapter::new("sk-test", server.uri())
        .stream_message(&simple_request(), None, &NoopProgressSink)
        .await
}

#[test]
fn usage_from_json_clamps_instead_of_truncating() {
    let usage = usage_from_json(&serde_json::json!({
        "input_tokens": u32::MAX as u64 + 5,
        "output_tokens": 3,
        "prompt_cache_hit_tokens": 7,
        "prompt_cache_miss_tokens": 9,
        "completion_tokens_details": { "reasoning_tokens": 2 },
    }))
    .expect("usage with both required counters parses");
    assert_eq!(usage.prompt, u32::MAX, "must clamp, not wrap to 4");
    assert_eq!(usage.completion, 3);
    assert_eq!(usage.total, u32::MAX, "total must saturate, not overflow");
    assert_eq!(usage.prompt_cache_hit_tokens, 7);
    assert_eq!(usage.prompt_cache_miss_tokens, 9);
    assert_eq!(usage.reasoning_tokens, 2);
}

#[test]
fn usage_from_json_requires_both_required_counters() {
    assert!(usage_from_json(&serde_json::json!({"input_tokens": 1})).is_none());
    assert!(usage_from_json(&serde_json::json!({"output_tokens": 1})).is_none());
    assert!(usage_from_json(&serde_json::json!({"input_tokens": "x"})).is_none());
}

#[test]
fn usage_from_json_defaults_missing_extras_to_zero() {
    let usage = usage_from_json(&serde_json::json!({
        "input_tokens": 10,
        "output_tokens": 20,
    }))
    .expect("required counters present");
    assert_eq!(usage.total, 30);
    assert_eq!(usage.prompt_cache_hit_tokens, 0);
    assert_eq!(usage.prompt_cache_miss_tokens, 0);
    assert_eq!(usage.reasoning_tokens, 0);
}

#[test]
fn parse_stop_reason_handles_known_values() {
    assert_eq!(
        parse_stop_reason(Some("pause_turn")),
        Some(StopReason::PauseTurn)
    );
    assert_eq!(
        parse_stop_reason(Some("end_turn")),
        Some(StopReason::EndTurn)
    );
    assert_eq!(
        parse_stop_reason(Some("tool_use")),
        Some(StopReason::ToolUse)
    );
    assert_eq!(
        parse_stop_reason(Some("refusal")),
        Some(StopReason::Refusal)
    );
    assert_eq!(
        parse_stop_reason(Some("model_context_window_exceeded")),
        Some(StopReason::MaxTokens)
    );
    assert_eq!(
        parse_stop_reason(Some("brand_new")),
        Some(StopReason::Unknown("brand_new".into()))
    );
    assert_eq!(parse_stop_reason(None), None);
}

#[test]
fn thinking_start_events_empty_initial() {
    assert!(matches!(
        thinking_start_events("").as_slice(),
        [ThinkingChunk::Started]
    ));
}

#[test]
fn thinking_start_events_with_initial_text() {
    let events = thinking_start_events("seed");
    assert!(matches!(
        events.as_slice(),
        [ThinkingChunk::Started, ThinkingChunk::Delta(t)] if t == "seed"
    ));
}

#[test]
fn unsupported_content_blocks_are_rejected_not_dropped() {
    let block: SdkContentBlock =
        serde_json::from_value(serde_json::json!({"type": "future_block"})).unwrap();
    let error = convert_content_block(block).expect_err("unknown blocks must fail");
    assert!(error.to_string().contains("future_block"));
}

#[test]
fn sdk_base_url_preserves_legacy_v1_configurations() {
    assert_eq!(
        sdk_base_url("https://api.anthropic.com"),
        "https://api.anthropic.com"
    );
    assert_eq!(
        sdk_base_url("https://api.anthropic.com/v1"),
        "https://api.anthropic.com"
    );
    assert_eq!(
        sdk_base_url("https://api.anthropic.com/v1/"),
        "https://api.anthropic.com"
    );
    assert_eq!(
        sdk_base_url("https://proxy.example.com/anthropic/v1"),
        "https://proxy.example.com/anthropic"
    );
    assert_eq!(
        sdk_base_url("https://proxy.example.com/v1/v1"),
        "https://proxy.example.com/v1"
    );
}

#[tokio::test]
async fn a_stream_cut_before_message_stop_is_a_transport_failure() {
    let error = stream(&format!(
        "{MESSAGE_START_SSE}event: content_block_start\n\
         data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\n\
         event: content_block_delta\n\
         data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"half\"}}}}\n\n"
    ))
    .await
    .expect_err("a stream with no message_stop did not finish the turn");
    assert!(
        matches!(error, LlmError::Request(_)),
        "the adapter must name this as a transport failure so it is retried, got: {error:?}"
    );
}

#[tokio::test]
async fn streams_thinking_text_tools_and_merged_usage() {
    let server = MockServer::start().await;
    let sse = r#"event: message_start
data: {"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"claude-test","stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":12,"output_tokens":0}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: content_block_start
data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"hello"}}

event: content_block_stop
data: {"type":"content_block_stop","index":1}

event: content_block_start
data: {"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"echo","input":{}}}

event: content_block_delta
data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"msg\":\"hi\"}"}}

event: content_block_stop
data: {"type":"content_block_stop","index":2}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":7}}

event: message_stop
data: {"type":"message_stop"}

"#;
    mock_sse(&server, sse).await;

    let sink = RecordingSink::default();
    let response = AnthropicAdapter::new("sk-test", server.uri())
        .stream_message(&simple_request(), None, &sink)
        .await
        .expect("stream succeeds");

    assert_eq!(
        response.blocks,
        vec![
            ContentBlock::Thinking {
                thinking: "hmm".into(),
                signature: "sig".into(),
            },
            ContentBlock::Text {
                text: "hello".into(),
            },
            ContentBlock::ToolUse {
                id: "toolu_1".into(),
                name: "echo".into(),
                input: serde_json::json!({"msg": "hi"}),
            },
        ]
    );
    assert_eq!(response.stop_reason, Some(StopReason::ToolUse));
    let usage = response.usage.expect("usage");
    assert_eq!(
        (usage.prompt, usage.completion, usage.total),
        (12, 7, 19),
        "message_delta output tokens must merge with message_start input tokens"
    );

    let progress = sink.events.lock().expect("progress events lock").clone();
    assert!(matches!(
        progress.first(),
        Some(ProviderProgress::ModelInfo(info)) if info.model == "claude-test"
    ));
    assert!(progress.contains(&ProviderProgress::Thinking(ThinkingChunk::Started)));
    assert!(
        progress.contains(&ProviderProgress::Thinking(ThinkingChunk::Delta(
            "hmm".to_string()
        )))
    );
    assert!(progress.contains(&ProviderProgress::Thinking(ThinkingChunk::Finished)));
    assert!(progress.contains(&ProviderProgress::TextDelta("hello".to_string())));
    assert!(progress.contains(&ProviderProgress::Usage(TokenUsageInfo {
        prompt: 12,
        completion: 7,
        total: 19,
        ..Default::default()
    })));

    let requests = server.received_requests().await.expect("requests");
    assert_eq!(
        response.request_body.as_deref(),
        Some(requests[0].body.as_slice()),
        "captured request body must match the wire bytes"
    );
    let wire: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(wire["stream"], true);
}

#[tokio::test]
async fn non_streaming_preserves_deepseek_usage_extras() {
    let server = MockServer::start().await;
    mock_message(
        &server,
        serde_json::json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "content": [{"type": "text", "text": "ok"}],
            "model": "claude-test",
            "stop_reason": "end_turn",
            "stop_sequence": null,
            "usage": {
                "input_tokens": 5,
                "output_tokens": 2,
                "prompt_cache_hit_tokens": 3,
                "completion_tokens_details": {"reasoning_tokens": 1}
            }
        }),
    )
    .await;

    let response = AnthropicAdapter::new("sk-test", server.uri())
        .create_message(&simple_request(), None)
        .await
        .expect("create succeeds");
    assert_eq!(
        response.blocks,
        vec![ContentBlock::Text { text: "ok".into() }]
    );
    assert_eq!(response.stop_reason, Some(StopReason::EndTurn));
    let usage = response.usage.expect("usage");
    assert_eq!(usage.prompt, 5);
    assert_eq!(usage.completion, 2);
    assert_eq!(usage.prompt_cache_hit_tokens, 3);
    assert_eq!(usage.reasoning_tokens, 1);

    let requests = server.received_requests().await.expect("requests");
    assert_eq!(
        response.request_body.as_deref(),
        Some(requests[0].body.as_slice()),
        "captured request body must match the wire bytes"
    );
    let wire: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert!(wire.get("stream").is_none());
}

#[tokio::test]
async fn non_streaming_allows_large_max_tokens() {
    let server = MockServer::start().await;
    mock_message(&server, simple_message_response()).await;

    let mut request = simple_request();
    request.max_tokens = 30_000;
    AnthropicAdapter::new("sk-test", server.uri())
        .create_message(&request, None)
        .await
        .expect("an explicit timeout bypasses the SDK streaming-only guard");

    let requests = server.received_requests().await.expect("requests");
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body["max_tokens"], 30_000);
}

#[tokio::test]
async fn api_errors_keep_status_class_and_retry_after_without_body() {
    let server = MockServer::start().await;
    mock_error(
        &server,
        429,
        error_body("rate_limit_error", "SECRET-RESPONSE-MARKER"),
        Some("7"),
    )
    .await;

    let error = AnthropicAdapter::new("sk-secret", server.uri())
        .create_message(&simple_request(), None)
        .await
        .expect_err("429 is an error");
    assert!(
        matches!(
            &error,
            LlmError::HttpError {
                status: 429,
                class: HttpErrorClass::Transient,
                retry_after: Some(delay),
            } if *delay == Duration::from_secs(7)
        ),
        "unexpected error: {error:?}"
    );
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains("SECRET-RESPONSE-MARKER"));
    assert!(!rendered.contains("sk-secret"));
}

#[tokio::test]
async fn retryable_stream_error_events_map_to_http_errors() {
    let server = MockServer::start().await;
    mock_sse(
        &server,
        &error_stream_sse(&error_body("overloaded_error", "SECRET-RESPONSE-MARKER")),
    )
    .await;

    let error = AnthropicAdapter::new("sk-secret", server.uri())
        .stream_message(&simple_request(), None, &RecordingSink::default())
        .await
        .expect_err("an overloaded event is an error");
    assert!(
        matches!(
            &error,
            LlmError::HttpError {
                status: 529,
                class: HttpErrorClass::Transient,
                ..
            }
        ),
        "unexpected error: {error:?}"
    );
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains("SECRET-RESPONSE-MARKER"));
    assert!(!rendered.contains("sk-secret"));
}

#[tokio::test]
async fn non_retryable_stream_error_events_keep_context_overflow_class() {
    let server = MockServer::start().await;
    mock_sse(
        &server,
        &error_stream_sse(&error_body(
            "invalid_request_error",
            "prompt is too long: 300000 tokens",
        )),
    )
    .await;

    let error = AnthropicAdapter::new("sk-test", server.uri())
        .stream_message(&simple_request(), None, &RecordingSink::default())
        .await
        .expect_err("an invalid_request_error event is an error");
    assert!(
        matches!(
            &error,
            LlmError::HttpError {
                status: 400,
                class: HttpErrorClass::ContextOverflow,
                ..
            }
        ),
        "unexpected error: {error:?}"
    );
}

#[tokio::test]
async fn error_envelopes_in_success_responses_keep_retry_after() {
    let server = MockServer::start().await;
    mock_error(
        &server,
        200,
        error_body("rate_limit_error", "SECRET-RESPONSE-MARKER"),
        Some("5"),
    )
    .await;

    let error = AnthropicAdapter::new("sk-secret", server.uri())
        .create_message(&simple_request(), None)
        .await
        .expect_err("an error envelope must fail");
    assert!(
        matches!(
            &error,
            LlmError::HttpError {
                status: 429,
                class: HttpErrorClass::Transient,
                retry_after: Some(delay),
            } if *delay == Duration::from_secs(5)
        ),
        "unexpected error: {error:?}"
    );
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains("SECRET-RESPONSE-MARKER"));
    assert!(!rendered.contains("sk-secret"));
}

#[tokio::test]
async fn invalid_base_url_is_an_error_not_a_panic() {
    let error = AnthropicAdapter::new("sk-test", "not a url")
        .create_message(&simple_request(), None)
        .await
        .expect_err("invalid base URL must fail at request time");
    assert!(
        matches!(error, LlmError::Anthropic(_)),
        "unexpected error: {error:?}"
    );
}

#[tokio::test]
async fn base_url_with_legacy_v1_suffix_still_hits_v1_messages() {
    let server = MockServer::start().await;
    mock_message(&server, simple_message_response()).await;

    AnthropicAdapter::new("sk-test", format!("{}/v1", server.uri()))
        .create_message(&simple_request(), None)
        .await
        .expect("create succeeds");

    let requests = server.received_requests().await.expect("requests");
    assert_eq!(requests[0].url.path(), "/v1/messages");
}

#[tokio::test]
async fn bearer_credentials_use_the_authorization_header() {
    let server = MockServer::start().await;
    mock_message(&server, simple_message_response()).await;

    AnthropicAdapter::new_with_auth(Arc::new(BearerProvider), server.uri())
        .create_message(&simple_request(), None)
        .await
        .expect("create succeeds");

    let requests = server.received_requests().await.expect("requests");
    assert_eq!(
        requests[0].headers.get("authorization").unwrap(),
        "Bearer oauth-token"
    );
    assert!(requests[0].headers.get("x-api-key").is_none());
}
