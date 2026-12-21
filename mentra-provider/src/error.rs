use std::time::Duration;

#[cfg(feature = "http-providers")]
pub(crate) mod http_response;
use thiserror::Error;

/// Errors returned by provider implementations and stream adapters.
#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("provider transport error: {0}")]
    Transport(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("retryable provider error: {message}")]
    Retryable {
        message: String,
        delay: Option<Duration>,
    },
    #[error("provider does not support capability: {0}")]
    UnsupportedCapability(String),
    #[error("{message}", message = provider_http_error(.status, .body))]
    Http {
        status: http::StatusCode,
        body: String,
        /// How long the server asked the caller to wait, from the response's
        /// `Retry-After` header, or `None` when it sent none.
        ///
        /// A rate limit is the one failure whose recovery time the server
        /// knows and the client cannot guess: an exponential backoff shaped
        /// for a connection blip retries five times inside the window and
        /// then gives up while the limit is still in force. Capturing the
        /// header here, where the response is turned into an error, is what
        /// lets a caller wait the interval the server named instead —
        /// nothing further up the stack ever sees the headers.
        ///
        /// Read it back through [`retry_after`](ProviderError::retry_after),
        /// which answers the same question for
        /// [`Retryable`](ProviderError::Retryable) too. Build one of these
        /// from a live response with
        /// [`from_http_parts`](ProviderError::from_http_parts).
        retry_after: Option<Duration>,
    },
    /// The request did not fit in the model's context window.
    ///
    /// Providers report this as an ordinary 400, indistinguishable by status
    /// from a malformed request, but the two call for opposite responses: a
    /// malformed request will fail identically forever, while an overflow
    /// succeeds as soon as the transcript is shorter. It is separated here so
    /// a runtime can compact and try again instead of giving up on a run whose
    /// only problem is its own length.
    ///
    /// It is not [`transient`](crate::ProviderError): retrying the same
    /// request unchanged reaches the same refusal.
    #[error("provider context length exceeded: {message}", message = provider_http_error(.status, .body))]
    ContextLengthExceeded {
        status: http::StatusCode,
        body: String,
    },
    #[error("failed to decode provider response: {0}")]
    Decode(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("failed to serialize provider request: {0}")]
    Serialize(#[source] serde_json::Error),
    #[error("failed to deserialize provider payload: {0}")]
    Deserialize(#[source] serde_json::Error),
    #[error("invalid provider request: {0}")]
    InvalidRequest(String),
    #[error("invalid provider response: {0}")]
    InvalidResponse(String),
    #[error("malformed provider stream: {0}")]
    MalformedStream(String),
}

impl ProviderError {
    /// Preserve the transport's original typed error and source chain.
    pub fn transport(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self::Transport(error.into())
    }

    /// Preserve the source of a transport-level response decoding failure.
    pub fn decode(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self::Decode(error.into())
    }

    /// Is it reasonable to retry the same request with this provider?
    /// Context overflow requires a shorter request.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Transport(_) | Self::Decode(_) | Self::Retryable { .. } => true,
            Self::Http { status, .. } => {
                status.is_server_error()
                    || matches!(
                        *status,
                        http::StatusCode::TOO_MANY_REQUESTS | http::StatusCode::REQUEST_TIMEOUT
                    )
            }
            Self::ContextLengthExceeded { .. }
            | Self::Serialize(_)
            | Self::Deserialize(_)
            | Self::InvalidRequest(_)
            | Self::InvalidResponse(_)
            | Self::MalformedStream(_)
            | Self::UnsupportedCapability(_) => false,
        }
    }

    /// Classify an HTTP failure without requiring a particular HTTP client.
    pub fn from_http_parts(
        status: http::StatusCode,
        body: String,
        retry_after: Option<Duration>,
    ) -> Self {
        if is_context_overflow(status, &body) {
            return Self::ContextLengthExceeded { status, body };
        }

        Self::Http {
            status,
            body,
            retry_after,
        }
    }

    /// Whether this error says the request was too long for the model.
    pub fn is_context_length_exceeded(&self) -> bool {
        matches!(self, Self::ContextLengthExceeded { .. })
    }

    /// How long the provider asked the caller to wait before trying again, or
    /// `None` when it asked for nothing.
    ///
    /// This is a request from the server, not a promise about the schedule: a
    /// caller decides what to do with it, including refusing an interval long
    /// enough to be an outage rather than a rate limit.
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Http { retry_after, .. } => *retry_after,
            Self::Retryable { delay, .. } => *delay,
            _ => None,
        }
    }
}

/// What the providers say when a request does not fit.
///
/// There is no status code or error code they agree on, so the body is all
/// there is to go on. The list is deliberately narrow: a false positive turns
/// a permanently malformed request into a compact-and-retry, which throws away
/// transcript to no purpose.
const CONTEXT_OVERFLOW_MARKERS: &[&str] = &[
    // OpenAI and most gateways that copy its error shape.
    "context_length_exceeded",
    "maximum context length",
    "context length exceeded",
    // Anthropic.
    "prompt is too long",
    "exceed context limit",
    // Gemini.
    "exceeds the maximum number of tokens",
    // vLLM, llama.cpp and several hosted OpenAI-compatible endpoints.
    "reduce the length of the messages",
    "please reduce the length",
];

fn is_context_overflow(status: http::StatusCode, body: &str) -> bool {
    if !matches!(
        status,
        http::StatusCode::BAD_REQUEST | http::StatusCode::PAYLOAD_TOO_LARGE
    ) {
        return false;
    }

    let body = body.to_ascii_lowercase();
    CONTEXT_OVERFLOW_MARKERS
        .iter()
        .any(|marker| body.contains(marker))
}

fn provider_http_error(status: &http::StatusCode, body: &str) -> String {
    if body.trim().is_empty() {
        format!("provider returned HTTP {status}")
    } else {
        format!("provider returned HTTP {status}: {body}")
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, ProviderError, is_context_overflow};

    #[test]
    fn a_custom_transport_preserves_its_typed_source() {
        use std::{error::Error as _, io};
        for failure in [
            ProviderError::transport(io::Error::from(io::ErrorKind::ConnectionReset)),
            ProviderError::decode(io::Error::from(io::ErrorKind::UnexpectedEof)),
        ] {
            assert!(failure.is_transient());
            assert!(
                failure
                    .source()
                    .unwrap()
                    .downcast_ref::<io::Error>()
                    .is_some()
            );
        }
    }

    #[test]
    fn transport_independent_classification_preserves_retry_and_overflow() {
        let hint = Some(Duration::from_secs(4));
        let limited = ProviderError::from_http_parts(
            http::StatusCode::TOO_MANY_REQUESTS,
            "slow down".into(),
            hint,
        );
        assert!(limited.is_transient());
        assert_eq!(limited.retry_after(), hint);
        let large = ProviderError::from_http_parts(
            http::StatusCode::BAD_REQUEST,
            "prompt is too long".into(),
            hint,
        );
        assert!(large.is_context_length_exceeded());
        assert!(!large.is_transient());
    }

    #[test]
    fn each_providers_way_of_saying_too_long_is_recognized() {
        let bad_request = http::StatusCode::BAD_REQUEST;

        for body in [
            r#"{"error":{"code":"context_length_exceeded","message":"This model's maximum context length is 128000 tokens"}}"#,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 215000 tokens > 200000 maximum"}}"#,
            r#"{"error":{"message":"The input token count exceeds the maximum number of tokens allowed"}}"#,
            r#"{"object":"error","message":"This model's maximum context length is 8192 tokens. Please reduce the length of the messages."}"#,
        ] {
            assert!(is_context_overflow(bad_request, body), "{body}");
        }
    }

    #[test]
    fn an_ordinary_bad_request_is_not_mistaken_for_an_overflow() {
        // A false positive throws away transcript to fix something compaction
        // cannot fix, so the markers have to stay narrow.
        assert!(!is_context_overflow(
            http::StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"unknown field `temperatur`"}}"#
        ));
        assert!(!is_context_overflow(
            http::StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"tool `read` has an invalid input_schema"}}"#
        ));
    }

    #[test]
    fn an_overflow_message_on_another_status_is_left_alone() {
        // A 500 whose body happens to quote a context-length error is a server
        // failure, and retrying it is the right response.
        assert!(!is_context_overflow(
            http::StatusCode::INTERNAL_SERVER_ERROR,
            "maximum context length"
        ));
    }

    #[test]
    fn an_overflow_error_answers_the_predicate_and_nothing_else_does() {
        let overflow = ProviderError::ContextLengthExceeded {
            status: http::StatusCode::BAD_REQUEST,
            body: "prompt is too long".to_string(),
        };
        let other = ProviderError::InvalidRequest("nope".to_string());

        assert!(overflow.is_context_length_exceeded());
        assert!(!other.is_context_length_exceeded());
    }

    #[test]
    fn both_retryable_shapes_answer_the_same_question() {
        // A caller shaping a backoff asks one question and must not have to
        // know which variant carried the answer.
        let http = ProviderError::Http {
            status: http::StatusCode::TOO_MANY_REQUESTS,
            body: String::new(),
            retry_after: Some(Duration::from_secs(20)),
        };
        let retryable = ProviderError::Retryable {
            message: "connection closed".to_string(),
            delay: Some(Duration::from_millis(750)),
        };
        let silent = ProviderError::InvalidRequest("bad model".to_string());

        assert_eq!(http.retry_after(), Some(Duration::from_secs(20)));
        assert_eq!(retryable.retry_after(), Some(Duration::from_millis(750)));
        assert_eq!(silent.retry_after(), None);
    }
}
