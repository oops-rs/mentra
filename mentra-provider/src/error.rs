use std::time::Duration;

use jiff::{Timestamp, civil::DateTime, tz::Offset};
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

    /// Turns an unsuccessful HTTP response into an [`Http`](ProviderError::Http)
    /// error, reading `Retry-After` before the body is consumed.
    ///
    /// This is the constructor every provider in this crate uses, and the one
    /// a custom provider should use: the status and the retry hint both come
    /// off the response, so neither can be forgotten at a call site.
    pub async fn from_http_response(response: reqwest::Response) -> Self {
        let status = response.status();
        let retry_after = retry_after_from_headers(response.headers());
        let body = response.text().await.unwrap_or_default();
        Self::from_http_parts(status, body, retry_after)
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

/// Reads `Retry-After` off a response's headers, in whichever of its two forms
/// the server chose.
pub(crate) fn retry_after_from_headers(headers: &http::header::HeaderMap) -> Option<Duration> {
    retry_after_from_header_value(headers.get(http::header::RETRY_AFTER)?.to_str().ok()?)
}

/// Reads one already-extracted `Retry-After` value, for transports that carry
/// their headers as something other than a [`HeaderMap`](http::header::HeaderMap).
pub(crate) fn retry_after_from_header_value(value: &str) -> Option<Duration> {
    parse_retry_after(value, Timestamp::now())
}

/// Parses a `Retry-After` value against a known `now`.
///
/// RFC 9110 allows two spellings — a count of seconds, and an HTTP-date — and
/// providers use both, so a parser that understands only one silently ignores
/// half the rate limits it is meant to honor. `now` is a parameter rather than
/// read from the clock so the date form can be tested without waiting.
///
/// A date already in the past yields [`Duration::ZERO`] ("retry now") rather
/// than nothing: the server did answer, and the answer was that the wait is
/// over. Only the IMF-fixdate spelling that RFC 9110 requires senders to emit
/// is understood; the two obsolete formats it only requires recipients to
/// tolerate are read as no hint at all, which costs nothing but the schedule's
/// own delay.
fn parse_retry_after(value: &str, now: Timestamp) -> Option<Duration> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }

    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }

    let deadline = parse_http_date(value)?;
    Some(
        deadline
            .duration_since(now)
            .try_into()
            .unwrap_or(Duration::ZERO),
    )
}

/// Parses an IMF-fixdate, the `Sun, 06 Nov 1994 08:49:37 GMT` spelling.
fn parse_http_date(value: &str) -> Option<Timestamp> {
    const DATE: &str = "%d %b %Y %H:%M:%S GMT";
    let (weekday, value) = value.split_at_checked(5)?;
    if !matches!(
        weekday,
        "Mon, " | "Tue, " | "Wed, " | "Thu, " | "Fri, " | "Sat, " | "Sun, "
    ) {
        return None;
    }

    // The former parser checked the weekday's spelling and took its date from
    // the calendar fields. The round trip keeps the fixed widths and casing
    // and rejects inputs that strptime normalizes, such as a leap second.
    let date = DateTime::strptime(DATE, value).ok()?;
    if date.strftime(DATE).to_string() != value {
        return None;
    }
    Offset::UTC.to_timestamp(date).ok()
}

#[cfg(test)]
mod tests {
    use super::{ProviderError, is_context_overflow};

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

    use super::*;

    /// The instant in RFC 9110's own `Retry-After` example.
    fn now() -> Timestamp {
        "1994-11-06T08:49:37Z".parse().expect("valid timestamp")
    }

    #[test]
    fn a_delay_in_seconds_is_read_as_seconds() {
        assert_eq!(
            parse_retry_after("30", now()),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            parse_retry_after("  30  ", now()),
            Some(Duration::from_secs(30)),
            "surrounding whitespace is not part of the value"
        );
    }

    #[test]
    fn an_http_date_is_read_as_the_wait_until_it() {
        // The other spelling RFC 9110 allows. A parser that understood only
        // seconds would return None here and fall back to its own schedule,
        // which is exactly the rate limit it was supposed to wait out.
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 08:50:37 GMT", now()),
            Some(Duration::from_secs(60))
        );
    }

    #[test]
    fn an_http_date_preserves_the_fractional_wait() {
        let now = now()
            .checked_add(jiff::SignedDuration::from_millis(250))
            .expect("valid timestamp");
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 08:50:37 GMT", now),
            Some(Duration::from_millis(59_750))
        );
    }

    #[test]
    fn an_http_date_uses_the_calendar_fields_when_the_weekday_disagrees() {
        assert_eq!(
            parse_retry_after("Mon, 06 Nov 1994 08:50:37 GMT", now()),
            Some(Duration::from_secs(60))
        );
    }

    #[test]
    fn an_http_date_that_has_passed_means_retry_now() {
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 08:49:00 GMT", now()),
            Some(Duration::ZERO),
            "the server answered; the answer is that the wait is over"
        );
    }

    #[test]
    fn an_unparseable_value_is_no_hint_at_all() {
        for value in [
            "",
            "soon",
            "-5",
            "Sunday, 06-Nov-94 08:50:37 GMT",
            "Sun Nov  6 08:50:37 1994",
            "Sun, 06 Nov 1994 08:50:37 UTC",
            "sun, 06 Nov 1994 08:50:37 GMT",
            "Sun, 06 nov 1994 08:50:37 GMT",
            "Sun, 6 Nov 1994 08:50:37 GMT",
            "Sun, 06 Nov 1994 8:50:37 GMT",
            "Sun, 06 Nov 1994 08:50:60 GMT",
        ] {
            assert_eq!(parse_retry_after(value, now()), None, "{value:?}");
        }
    }

    #[test]
    fn a_rate_limited_response_reports_the_interval_it_named() {
        let mut headers = http::header::HeaderMap::new();
        headers.insert(http::header::RETRY_AFTER, "42".parse().expect("valid"));

        assert_eq!(
            retry_after_from_headers(&headers),
            Some(Duration::from_secs(42))
        );
    }

    #[tokio::test]
    async fn a_429_response_becomes_an_error_that_still_knows_the_interval() {
        // The whole point of reading the header at construction time: nothing
        // above this call ever sees the response, so a hint not captured here
        // is a hint lost.
        let response = http::Response::builder()
            .status(429)
            .header("retry-after", "60")
            .body("rate limit exceeded")
            .expect("a response");

        let error = ProviderError::from_http_response(reqwest::Response::from(response)).await;

        let ProviderError::Http {
            status,
            body,
            retry_after,
        } = error
        else {
            panic!("an unsuccessful response is an Http error");
        };
        assert_eq!(status, http::StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body, "rate limit exceeded");
        assert_eq!(retry_after, Some(Duration::from_secs(60)));
    }

    #[tokio::test]
    async fn a_response_without_the_header_asks_for_nothing() {
        let response = http::Response::builder()
            .status(503)
            .body("upstream is restarting")
            .expect("a response");

        let error = ProviderError::from_http_response(reqwest::Response::from(response)).await;

        assert_eq!(error.retry_after(), None);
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
