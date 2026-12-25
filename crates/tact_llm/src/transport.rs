//! Shared HTTP transport for provider and account adapters.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use crate::error::HttpErrorClass;

/// Upper bound for a provider error body retained for classification.
pub(crate) const MAX_HTTP_ERROR_BODY_BYTES: usize = 4 * 1024;
/// Upper bound for a successful account/discovery JSON response.
#[cfg(feature = "account")]
pub(crate) const MAX_HTTP_SUCCESS_BODY_BYTES: usize = 256 * 1024;

#[cfg(feature = "account")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundedReadError {
    Transport,
    TooLarge,
}

#[cfg(any(feature = "openai-chat", feature = "openai-responses"))]
fn parse_retry_after(value: &str) -> Option<Duration> {
    if let Ok(seconds) = value.trim().parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let when = httpdate::parse_http_date(value).ok()?;
    when.duration_since(SystemTime::now()).ok()
}

#[cfg(feature = "openai-chat")]
pub(crate) fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_retry_after)
}

pub(crate) fn classify_http_error(status: u16, body: &str) -> HttpErrorClass {
    if status == 401 || status == 403 {
        return HttpErrorClass::Authentication;
    }
    let mut end = body.len().min(MAX_HTTP_ERROR_BODY_BYTES);
    while end > 0 && !body.is_char_boundary(end) {
        end -= 1;
    }
    let lowered = body[..end].to_ascii_lowercase();
    if lowered.contains("context length")
        || lowered.contains("context window")
        || lowered.contains("too many tokens")
        || lowered.contains("overlong_prompt")
        || lowered.contains("prompt") && lowered.contains("long")
    {
        return HttpErrorClass::ContextOverflow;
    }
    if status == 408 || status == 429 || (500..600).contains(&status) {
        return HttpErrorClass::Transient;
    }
    HttpErrorClass::Permanent
}

#[cfg(feature = "openai-chat")]
pub(crate) async fn read_bounded_error_body(mut response: reqwest::Response) -> String {
    let mut body = Vec::with_capacity(MAX_HTTP_ERROR_BODY_BYTES);
    while body.len() < MAX_HTTP_ERROR_BODY_BYTES {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let remaining = MAX_HTTP_ERROR_BODY_BYTES - body.len();
                body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            }
            Ok(None) | Err(_) => break,
        }
    }
    String::from_utf8_lossy(&body).into_owned()
}

#[cfg(feature = "openai-responses")]
pub(crate) fn retry_after_13(headers: &reqwest13::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest13::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_retry_after)
}

#[cfg(feature = "openai-responses")]
pub(crate) async fn read_bounded_error_body_13(mut response: reqwest13::Response) -> String {
    let mut body = Vec::with_capacity(MAX_HTTP_ERROR_BODY_BYTES);
    while body.len() < MAX_HTTP_ERROR_BODY_BYTES {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let remaining = MAX_HTTP_ERROR_BODY_BYTES - body.len();
                body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            }
            Ok(None) | Err(_) => break,
        }
    }
    String::from_utf8_lossy(&body).into_owned()
}

#[cfg(feature = "account")]
pub(crate) async fn read_bounded_success_body(
    mut response: reqwest::Response,
) -> Result<String, BoundedReadError> {
    let mut body = Vec::with_capacity(MAX_HTTP_SUCCESS_BODY_BYTES);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| BoundedReadError::Transport)?
    {
        if body.len().saturating_add(chunk.len()) > MAX_HTTP_SUCCESS_BODY_BYTES {
            return Err(BoundedReadError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|_| BoundedReadError::Transport)
}

/// Shared [`reqwest`] client with the project's standard read timeout.
///
/// Wrapping the client in a newtype keeps connection-pool reuse explicit at
/// every call site without forcing each adapter to build its own client.
#[derive(Debug, Clone)]
#[cfg(feature = "openai-chat")]
pub struct SharedHttpClient(Arc<reqwest::Client>);

#[cfg(feature = "openai-chat")]
impl SharedHttpClient {
    /// Build a client with a 120-second read timeout (matching the previous
    /// per-adapter defaults).
    pub fn try_new() -> Result<Self, reqwest::Error> {
        let client = reqwest::Client::builder()
            .read_timeout(Duration::from_secs(120))
            .build()?;
        Ok(Self(Arc::new(client)))
    }

    /// Borrow the underlying [`reqwest::Client`].
    pub fn inner(&self) -> &reqwest::Client {
        &self.0
    }
}

#[cfg(feature = "openai-chat")]
impl Default for SharedHttpClient {
    fn default() -> Self {
        static CLIENT: OnceLock<SharedHttpClient> = OnceLock::new();
        CLIENT
            .get_or_init(|| {
                SharedHttpClient::try_new().expect("failed to build shared reqwest client")
            })
            .clone()
    }
}

#[cfg(feature = "openai-responses")]
#[derive(Debug, Clone)]
pub struct SharedHttpClient13(Arc<reqwest13::Client>);

#[cfg(feature = "openai-responses")]
impl SharedHttpClient13 {
    pub fn try_new() -> Result<Self, reqwest13::Error> {
        let client = reqwest13::Client::builder()
            .read_timeout(Duration::from_secs(120))
            .build()?;
        Ok(Self(Arc::new(client)))
    }

    pub fn inner(&self) -> &reqwest13::Client {
        &self.0
    }
}

#[cfg(feature = "openai-responses")]
impl Default for SharedHttpClient13 {
    fn default() -> Self {
        static CLIENT: OnceLock<SharedHttpClient13> = OnceLock::new();
        CLIENT
            .get_or_init(|| {
                SharedHttpClient13::try_new().expect("failed to build shared reqwest client")
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(feature = "openai-chat", feature = "openai-responses"))]
    #[test]
    fn retry_after_accepts_seconds_and_http_dates() {
        assert_eq!(parse_retry_after("12"), Some(Duration::from_secs(12)));
        let when = SystemTime::now() + Duration::from_secs(30);
        let parsed = parse_retry_after(&httpdate::fmt_http_date(when)).unwrap();
        assert!(parsed <= Duration::from_secs(30));
        assert!(parsed >= Duration::from_secs(25));
        assert_eq!(parse_retry_after("not-a-date"), None);
    }

    #[test]
    fn classify_http_error_scans_a_bounded_prefix() {
        let body = format!("{}context window", "x".repeat(MAX_HTTP_ERROR_BODY_BYTES));
        assert_eq!(classify_http_error(400, &body), HttpErrorClass::Permanent);

        let utf8 = "错".repeat(MAX_HTTP_ERROR_BODY_BYTES);
        assert_eq!(classify_http_error(400, &utf8), HttpErrorClass::Permanent);
    }
}
