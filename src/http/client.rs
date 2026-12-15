//! A small HTTP/1.1 client for the editor's loopback endpoints.
//!
//! Every request dials `127.0.0.1:<port>` directly: no proxy environment variable is read,
//! there is no TLS, and no connection is reused. (`localhost` is avoided on purpose: the
//! editor only listens on the IPv4 loopback, and resolving `localhost` tries `::1` first.)
//!
//! An Authorization header can only be attached through [`Credentials::Bearer`], which is
//! built from a [`VerifiedInstance`]. That ties every credential to a fresh instance-proof
//! check made for that one request.

use std::fmt;
use std::future::Future;
use std::ops::Range;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::header::{
    HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, HOST,
};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

use crate::http::instance_proof::VerifiedInstance;

/// Address every request dials: the IPv4 loopback.
pub(crate) const LOOPBACK_HOST: &str = "127.0.0.1";

/// Path of the editor's MCP route.
pub(crate) const MCP_PATH: &str = "/mcp";

/// HTTP status code for a successful request.
pub(crate) const STATUS_OK: u16 = 200;

/// HTTP status code for a request that lacks valid credentials.
pub(crate) const STATUS_UNAUTHORIZED: u16 = 401;

/// HTTP status code the editor has used when it is still executing past its own async timeout.
pub(crate) const STATUS_REQUEST_TIMEOUT: u16 = 408;

/// HTTP status code the editor uses for the same condition from 2.0.0 on.
pub(crate) const STATUS_GATEWAY_TIMEOUT: u16 = 504;

/// The range of HTTP status codes that mean success.
pub(crate) const SUCCESS_STATUS_RANGE: Range<u16> = 200..300;

/// Media type of a JSON body.
pub(crate) const JSON_CONTENT_TYPE: &str = "application/json";

/// Media type assumed when the server does not send a `Content-Type`.
const DEFAULT_CONTENT_TYPE: &str = "application/octet-stream";

/// `Accept` header value that takes any media type.
const ANY_MEDIA_TYPE: &str = "*/*";

/// Prefix of a bearer Authorization header value.
const BEARER_PREFIX: &str = "Bearer ";

/// Upper bound on a response body read into memory when the caller sets no tighter one.
const MAX_RESPONSE_BYTES: usize = 256 * 1024 * 1024;

/// Characters a URL query component leaves unencoded besides ASCII alphanumerics.
const QUERY_UNRESERVED_CHARACTERS: [u8; 4] = *b"-._~";

/// JSON-RPC protocol version the bridge speaks.
const JSON_RPC_VERSION: &str = "2.0";

/// Name of the MCP method that calls a tool.
const MCP_TOOLS_CALL_METHOD: &str = "tools/call";

/// Name of the editor's tool that runs a UAIP command.
const EXECUTE_TOOL_NAME: &str = "uaip_execute";

/// UAIP command that reports the editor's health.
const HEALTH_CHECK_COMMAND: &str = "UAIP.Core.HealthCheck";

/// Id of the JSON-RPC requests this client sends for itself.
const OWN_REQUEST_ID: u64 = 0;

/// JSON-RPC key of the error object.
const ERROR_KEY: &str = "error";

/// Key of a human-readable message.
const MESSAGE_KEY: &str = "message";

/// JSON-RPC key of the result object.
const RESULT_KEY: &str = "result";

/// Key of the content list inside an MCP tool result.
const CONTENT_KEY: &str = "content";

/// Key of the type of a content item.
const CONTENT_TYPE_KEY: &str = "type";

/// Key of the text of a content item.
const TEXT_KEY: &str = "text";

/// Type of a content item that carries text.
const TEXT_CONTENT_KIND: &str = "text";

/// Key of the success flag in a UAIP response.
const SUCCESS_KEY: &str = "Success";

/// Key of the error code in a UAIP response.
const ERROR_CODE_KEY: &str = "ErrorCode";

/// Key of the error message in a UAIP response.
const ERROR_MESSAGE_KEY: &str = "ErrorMessage";

/// Key of the command result in a UAIP response.
const COMMAND_RESULT_KEY: &str = "Result";

/// Text a missing or null value is rendered as.
const MISSING_VALUE_TEXT: &str = "None";

/// Whether the request had been handed to the peer when a failure happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestPhase {
    /// Nothing was sent: the connection was never established.
    BeforeSend,

    /// The request was sent (or may have been partly sent), so the peer may be working on it.
    AfterSend,
}

/// A failed request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HttpError {
    /// The connection could not be established. Nothing was sent.
    Connect {
        /// What the operating system reported.
        message: String,
    },

    /// The connection broke after the request was sent, before a complete response arrived.
    Disconnected {
        /// What went wrong.
        message: String,
    },

    /// A wait ran out.
    TimedOut {
        /// Whether the request had been sent by then.
        phase: RequestPhase,
    },

    /// The server answered with a status the caller treats as a failure.
    Status {
        /// HTTP status code.
        status: u16,

        /// The response body, which can carry the editor's own error payload.
        body: Vec<u8>,
    },

    /// The response body is larger than the caller allows.
    BodyTooLarge {
        /// The limit that was exceeded, in bytes.
        limit: usize,
    },

    /// The response body is not what the caller expected (not JSON, wrong shape).
    InvalidBody {
        /// What was wrong.
        message: String,
    },

    /// The request could not be built (an invalid header value, for example).
    InvalidRequest {
        /// What was wrong.
        message: String,
    },
}

impl HttpError {
    /// The HTTP status, for a `Status` error.
    pub(crate) fn status(&self) -> Option<u16> {
        match self {
            HttpError::Status { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// Whether the request had been sent. `None` for errors that are not about the wire.
    #[cfg(test)]
    pub(crate) fn phase(&self) -> Option<RequestPhase> {
        match self {
            HttpError::Connect { .. } => Some(RequestPhase::BeforeSend),
            HttpError::Disconnected { .. } | HttpError::BodyTooLarge { .. } => {
                Some(RequestPhase::AfterSend)
            }
            HttpError::TimedOut { phase } => Some(*phase),
            _ => None,
        }
    }

    /// True for a wait that ran out.
    #[cfg(test)]
    pub(crate) fn is_timeout(&self) -> bool {
        matches!(self, HttpError::TimedOut { .. })
    }

    /// True for a connection-level failure that is not a timeout. Such a failure is evidence
    /// that the process answering on the port may have changed.
    #[cfg(test)]
    pub(crate) fn is_connection_level(&self) -> bool {
        matches!(
            self,
            HttpError::Connect { .. } | HttpError::Disconnected { .. }
        )
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HttpError::Connect { message } => write!(formatter, "connection failed: {message}"),
            HttpError::Disconnected { message } => {
                write!(
                    formatter,
                    "connection lost after the request was sent: {message}"
                )
            }
            HttpError::TimedOut {
                phase: RequestPhase::BeforeSend,
            } => write!(formatter, "timed out while connecting"),
            HttpError::TimedOut {
                phase: RequestPhase::AfterSend,
            } => write!(formatter, "timed out waiting for the response"),
            HttpError::Status { status, .. } => write!(formatter, "HTTP status {status}"),
            HttpError::BodyTooLarge { limit } => {
                write!(formatter, "response body exceeds {limit} bytes")
            }
            HttpError::InvalidBody { message } => write!(formatter, "invalid response: {message}"),
            HttpError::InvalidRequest { message } => {
                write!(formatter, "invalid request: {message}")
            }
        }
    }
}

impl std::error::Error for HttpError {}

/// An Authorization header value that exists only because an instance proof was consumed
/// to make it. Not `Clone`; its `Debug` output hides the token.
pub(crate) struct AuthorizedBearer {
    /// The header value, marked sensitive so it is never shown in debug output.
    header_value: HeaderValue,
}

impl AuthorizedBearer {
    /// Build the header for one request, consuming the proof that allows it.
    pub(crate) fn new(_proof: VerifiedInstance, token: &str) -> Result<Self, HttpError> {
        // The proof is consumed by being passed in by value.
        let mut header_value =
            HeaderValue::from_str(&format!("{BEARER_PREFIX}{token}")).map_err(|_| {
                HttpError::InvalidRequest {
                    message: "the role token is not a valid header value".to_owned(),
                }
            })?;
        header_value.set_sensitive(true);
        Ok(Self { header_value })
    }
}

impl fmt::Debug for AuthorizedBearer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AuthorizedBearer(<redacted>)")
    }
}

/// What a request carries to authenticate itself.
#[derive(Debug)]
pub(crate) enum Credentials {
    /// No Authorization header.
    Anonymous,

    /// A bearer token, authorized by a consumed instance proof.
    Bearer(AuthorizedBearer),
}

/// How much of the response body a request reads.
#[derive(Debug, Clone, Copy)]
pub(crate) enum BodyRead {
    /// Read only the status and headers, then close the connection without the body.
    HeadersOnly,

    /// Read the whole body into memory, up to `max_bytes`.
    Full {
        /// Largest body accepted, in bytes.
        max_bytes: usize,
    },
}

/// A complete response.
#[derive(Debug)]
pub(crate) struct HttpResponse {
    /// HTTP status code.
    pub(crate) status: u16,

    /// Response headers.
    pub(crate) headers: HeaderMap,

    /// Body; empty when only the headers were read.
    pub(crate) body: Vec<u8>,
}

impl HttpResponse {
    /// A header value as text, when present and valid.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(name)
            // A header value that is not valid text reads as absent.
            .and_then(|header_value| header_value.to_str().ok())
    }

    /// The `Content-Type` header, or `application/octet-stream` when it is absent.
    pub(crate) fn content_type(&self) -> String {
        self.header(CONTENT_TYPE.as_str())
            .unwrap_or(DEFAULT_CONTENT_TYPE)
            .to_owned()
    }

    /// The `Content-Length` header; 0 when it is absent or not a number.
    pub(crate) fn content_length(&self) -> u64 {
        self.header(CONTENT_LENGTH.as_str())
            // A length that is not a number reads as absent.
            .and_then(|length_text| length_text.trim().parse().ok())
            .unwrap_or(0)
    }
}

/// Aborts the task that drives a connection when dropped, so a connection never outlives
/// the request that opened it.
struct ConnectionTask {
    /// Handle of the spawned task that drives the connection.
    join_handle: JoinHandle<()>,
}

impl Drop for ConnectionTask {
    fn drop(&mut self) {
        self.join_handle.abort();
    }
}

/// A client for one editor port. Cheap to build and to clone.
#[derive(Debug, Clone)]
pub(crate) struct HttpClient {
    /// Loopback port of the editor's HTTP server.
    port: u16,

    /// The bridge's per-process session id; empty when none was set.
    session_id: String,
}

impl HttpClient {
    /// A client for the editor on `port`. `session_id` is the bridge's per-process session
    /// id, sent as the `SessionId` query parameter on artifact requests; empty sends none.
    pub(crate) fn new(port: u16, session_id: impl Into<String>) -> Self {
        Self {
            port,
            session_id: session_id.into(),
        }
    }

    /// Forward a JSON-RPC request to `POST /mcp` and return the parsed response.
    ///
    /// Any status outside 2xx is an [`HttpError::Status`], except 408 and 504: the editor is
    /// still executing past its own async timeout and sends a JSON body for it, which the
    /// caller classifies. A body of those statuses that is not JSON stays a `Status` error,
    /// which the caller also reads as that timeout.
    pub(crate) async fn post_mcp(
        &self,
        request_body: &Value,
        bridge_credentials: Credentials,
        timeout: Duration,
    ) -> Result<Value, HttpError> {
        let http_response = self
            .send(
                Method::POST,
                MCP_PATH,
                Some(request_body),
                bridge_credentials,
                timeout,
                BodyRead::Full {
                    max_bytes: MAX_RESPONSE_BYTES,
                },
            )
            .await?;
        let is_timeout_status = http_response.status == STATUS_REQUEST_TIMEOUT
            || http_response.status == STATUS_GATEWAY_TIMEOUT;
        if !SUCCESS_STATUS_RANGE.contains(&http_response.status) && !is_timeout_status {
            return Err(HttpError::Status {
                status: http_response.status,
                body: http_response.body,
            });
        }

        let problem = match serde_json::from_slice::<Value>(&http_response.body) {
            Ok(reply) if reply.get(RESULT_KEY).is_some() || reply.get(ERROR_KEY).is_some() => {
                return Ok(reply);
            }
            Ok(_) => "the body is not a JSON-RPC response".to_owned(),
            Err(parse_error) => parse_error.to_string(),
        };
        Err(if is_timeout_status {
            HttpError::Status {
                status: http_response.status,
                body: http_response.body,
            }
        } else {
            HttpError::InvalidBody { message: problem }
        })
    }

    /// Call `UAIP.Core.HealthCheck` once and return its raw `Result` object.
    ///
    /// The editor wraps the UAIP response as a JSON string inside the MCP result envelope:
    /// `response.result.content[0].text` holds JSON whose `Result` key is returned here.
    /// Uses the handshake timeout so an unverified peer cannot hold the bridge for the whole
    /// command budget.
    pub(crate) async fn health_check_result(
        &self,
        bridge_credentials: Credentials,
        handshake_timeout: Duration,
    ) -> Result<Value, HealthCheckError> {
        let health_check_request = json_rpc_request(
            MCP_TOOLS_CALL_METHOD,
            serde_json::json!({
                "name": EXECUTE_TOOL_NAME,
                "arguments": {"CommandName": HEALTH_CHECK_COMMAND},
            }),
        );
        let mcp_response = self
            .post_mcp(&health_check_request, bridge_credentials, handshake_timeout)
            .await?;

        if let Some(rpc_error) = mcp_response.get(ERROR_KEY) {
            return Err(HealthCheckError::Malformed(format!(
                "HealthCheck JSON-RPC error: {}",
                rpc_error
                    .get(MESSAGE_KEY)
                    .map_or_else(String::new, |message| render_optional(Some(message)))
            )));
        }

        let first_content = mcp_response
            .get(RESULT_KEY)
            .and_then(|result| result.get(CONTENT_KEY))
            .and_then(Value::as_array)
            .and_then(|content| content.first());
        let Some(first_content) = first_content.filter(|content| {
            content.get(CONTENT_TYPE_KEY).and_then(Value::as_str) == Some(TEXT_CONTENT_KIND)
        }) else {
            return Err(HealthCheckError::Malformed(
                "HealthCheck response has no text content \u{2014} unexpected MCP Bridge format"
                    .to_owned(),
            ));
        };

        let inner_text = first_content
            .get(TEXT_KEY)
            .and_then(Value::as_str)
            .unwrap_or("");
        let inner: Value = serde_json::from_str(inner_text).map_err(|parse_error| {
            HealthCheckError::Malformed(format!(
                "HealthCheck content[0].text is not valid JSON: {parse_error}"
            ))
        })?;

        if !is_truthy(inner.get(SUCCESS_KEY)) {
            return Err(HealthCheckError::CommandFailed {
                error_code: render_optional(inner.get(ERROR_CODE_KEY)),
                error_message: render_optional(inner.get(ERROR_MESSAGE_KEY)),
            });
        }

        Ok(inner
            .get(COMMAND_RESULT_KEY)
            .cloned()
            .unwrap_or_else(|| Value::Object(serde_json::Map::new())))
    }

    /// `GET` a path and return the response whatever its status.
    pub(crate) async fn get(
        &self,
        path_and_query: &str,
        bridge_credentials: Credentials,
        timeout: Duration,
        body_read: BodyRead,
    ) -> Result<HttpResponse, HttpError> {
        self.send(
            Method::GET,
            path_and_query,
            None,
            bridge_credentials,
            timeout,
            body_read,
        )
        .await
    }

    /// The bridge's session id; empty when none was set.
    pub(crate) fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Send one request on a fresh connection and return the response whatever its status.
    ///
    /// `timeout` bounds the connection attempt, the wait for the response headers, and each
    /// wait for the next piece of the body (it is not a bound on the whole transfer).
    pub(crate) async fn send(
        &self,
        http_method: Method,
        path_and_query: &str,
        json_body: Option<&Value>,
        bridge_credentials: Credentials,
        timeout: Duration,
        body_read: BodyRead,
    ) -> Result<HttpResponse, HttpError> {
        let payload = match json_body {
            Some(json_value) => {
                Bytes::from(serde_json::to_vec(json_value).map_err(|serialize_error| {
                    HttpError::InvalidRequest {
                        message: serialize_error.to_string(),
                    }
                })?)
            }
            None => Bytes::new(),
        };

        let mut request_builder = Request::builder()
            .method(http_method)
            .uri(path_and_query)
            .header(HOST, format!("{LOOPBACK_HOST}:{}", self.port))
            .header(ACCEPT, ANY_MEDIA_TYPE);
        if json_body.is_some() {
            request_builder = request_builder.header(CONTENT_TYPE, JSON_CONTENT_TYPE);
        }

        if let Credentials::Bearer(authorized_bearer) = bridge_credentials {
            request_builder = request_builder.header(AUTHORIZATION, authorized_bearer.header_value);
        }
        let http_request = request_builder
            .body(Full::new(payload))
            .map_err(|build_error| HttpError::InvalidRequest {
                message: build_error.to_string(),
            })?;

        let tcp_stream = within(
            timeout,
            RequestPhase::BeforeSend,
            TcpStream::connect((LOOPBACK_HOST, self.port)),
        )
        .await?
        .map_err(|connect_error| HttpError::Connect {
            message: connect_error.to_string(),
        })?;
        // Failing to disable Nagle's algorithm only costs latency.
        let _ = tcp_stream.set_nodelay(true);

        let (mut request_sender, http_connection) =
            http1::handshake::<_, Full<Bytes>>(TokioIo::new(tcp_stream))
                .await
                .map_err(|handshake_error| HttpError::Connect {
                    message: handshake_error.to_string(),
                })?;
        let _connection_task = ConnectionTask {
            join_handle: tokio::spawn(async move {
                // The outcome shows up as an error on the request itself.
                let _ = http_connection.await;
            }),
        };

        let incoming_response = within(
            timeout,
            RequestPhase::AfterSend,
            request_sender.send_request(http_request),
        )
        .await?
        .map_err(|send_error| HttpError::Disconnected {
            message: send_error.to_string(),
        })?;

        let status = incoming_response.status().as_u16();
        let headers = incoming_response.headers().clone();
        let body = match body_read {
            BodyRead::HeadersOnly => Vec::new(),
            BodyRead::Full { max_bytes } => {
                read_body(incoming_response.into_body(), max_bytes, timeout).await?
            }
        };
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

/// Why `UAIP.Core.HealthCheck` could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HealthCheckError {
    /// The request failed.
    Http(HttpError),

    /// The response was not in the expected shape; the text says how.
    Malformed(String),

    /// The command ran and reported a failure.
    CommandFailed {
        /// `ErrorCode` as reported, or `None` text when absent.
        error_code: String,

        /// `ErrorMessage` as reported, or `None` text when absent.
        error_message: String,
    },
}

impl fmt::Display for HealthCheckError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HealthCheckError::Http(http_error) => http_error.fmt(formatter),
            HealthCheckError::Malformed(message) => formatter.write_str(message),
            HealthCheckError::CommandFailed {
                error_code,
                error_message,
            } => write!(
                formatter,
                "HealthCheck command failed: {error_code} {error_message}"
            ),
        }
    }
}

impl std::error::Error for HealthCheckError {}

impl From<HttpError> for HealthCheckError {
    fn from(http_error: HttpError) -> Self {
        HealthCheckError::Http(http_error)
    }
}

/// Run `pending_future` for at most `timeout`; a timeout is reported as in `request_phase`.
async fn within<T>(
    timeout: Duration,
    request_phase: RequestPhase,
    pending_future: impl Future<Output = T>,
) -> Result<T, HttpError> {
    tokio::time::timeout(timeout, pending_future)
        .await
        .map_err(|_| HttpError::TimedOut {
            phase: request_phase,
        })
}

/// Percent-encode a value for use in a URL query component.
pub(crate) fn percent_encode_query_value(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || QUERY_UNRESERVED_CHARACTERS.contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// A JSON-RPC request for `method` with the given `params`, carrying this client's own id.
pub(crate) fn json_rpc_request(method: &str, params: Value) -> Value {
    serde_json::json!({
        "jsonrpc": JSON_RPC_VERSION,
        "id": OWN_REQUEST_ID,
        "method": method,
        "params": params,
    })
}

/// Read a response body into memory, refusing more than `max_bytes` and waiting at most
/// `timeout` for each piece.
async fn read_body(
    mut response_body: hyper::body::Incoming,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Vec<u8>, HttpError> {
    let mut collected = Vec::new();
    loop {
        let frame_result = within(timeout, RequestPhase::AfterSend, response_body.frame()).await?;
        let Some(frame_result) = frame_result else {
            return Ok(collected);
        };
        let body_frame = frame_result.map_err(|frame_error| HttpError::Disconnected {
            message: frame_error.to_string(),
        })?;
        if let Ok(data) = body_frame.into_data() {
            if collected.len() + data.len() > max_bytes {
                return Err(HttpError::BodyTooLarge { limit: max_bytes });
            }
            collected.extend_from_slice(&data);
        }
    }
}

/// Render an optional JSON value the way a message that interpolates it would show it:
/// text as is, a missing or null value as `None`.
fn render_optional(json_value: Option<&Value>) -> String {
    match json_value {
        None | Some(Value::Null) => MISSING_VALUE_TEXT.to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// Truthiness of a JSON value (non-empty, non-zero, true).
fn is_truthy(json_value: Option<&Value>) -> bool {
    match json_value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|float| float != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::test_server::{closed_port, serve, Script};

    /// A budget short enough to keep the timeout tests quick.
    const SHORT_TIMEOUT: Duration = Duration::from_millis(300);

    /// A budget long enough for the operating system to report a refused connection. Windows
    /// retries a refused loopback connection for about two seconds before it fails, so a
    /// shorter budget ends as a timeout instead.
    const REFUSAL_TIMEOUT: Duration = Duration::from_secs(10);

    /// A body limit large enough for the scripted answers.
    const SMALL_BODY_LIMIT: usize = 1024;

    #[test]
    fn query_values_are_percent_encoded() {
        assert_eq!(percent_encode_query_value("abc-1_2.3~"), "abc-1_2.3~");
        assert_eq!(percent_encode_query_value("a b&c"), "a%20b%26c");
    }

    #[test]
    fn bearer_header_is_sensitive_and_hidden_from_debug() {
        let authorized_bearer =
            AuthorizedBearer::new(VerifiedInstance::for_tests(), "secret-token")
                .expect("a plain token is a valid header value");
        assert!(authorized_bearer.header_value.is_sensitive());
        assert!(!format!("{authorized_bearer:?}").contains("secret-token"));
    }

    #[test]
    fn a_token_that_is_not_a_header_value_is_refused() {
        let http_error = AuthorizedBearer::new(VerifiedInstance::for_tests(), "bad\ntoken")
            .expect_err("a newline is not valid in a header value");
        assert!(matches!(http_error, HttpError::InvalidRequest { .. }));
    }

    #[test]
    fn error_phase_distinguishes_before_and_after_the_request_was_sent() {
        let refused = HttpError::Connect {
            message: String::new(),
        };
        let dropped = HttpError::Disconnected {
            message: String::new(),
        };
        assert_eq!(refused.phase(), Some(RequestPhase::BeforeSend));
        assert_eq!(dropped.phase(), Some(RequestPhase::AfterSend));
        assert!(refused.is_connection_level() && dropped.is_connection_level());

        let timeout = HttpError::TimedOut {
            phase: RequestPhase::AfterSend,
        };
        assert!(timeout.is_timeout() && !timeout.is_connection_level());
    }

    #[test]
    fn truthiness_follows_json_content() {
        assert!(is_truthy(Some(&Value::Bool(true))));
        assert!(!is_truthy(None));
        assert!(!is_truthy(Some(&Value::from(0))));
        assert!(is_truthy(Some(&Value::from("x"))));
    }

    #[tokio::test]
    async fn a_401_answer_is_kept_as_a_status_not_a_transport_error() {
        let port = serve(Script::Respond {
            status: STATUS_UNAUTHORIZED,
            body: "{}",
        });
        let http_client = HttpClient::new(port, "");

        let http_response = http_client
            .send(
                Method::POST,
                MCP_PATH,
                Some(&Value::Null),
                Credentials::Anonymous,
                SHORT_TIMEOUT,
                BodyRead::HeadersOnly,
            )
            .await
            .expect("a status is an answer, not a failure of the request");
        assert_eq!(http_response.status, STATUS_UNAUTHORIZED);

        let http_error = http_client
            .post_mcp(&Value::Null, Credentials::Anonymous, SHORT_TIMEOUT)
            .await
            .expect_err("post_mcp treats a status outside 2xx as an error");
        assert_eq!(http_error.status(), Some(STATUS_UNAUTHORIZED));
        assert!(!http_error.is_connection_level() && !http_error.is_timeout());
    }

    #[tokio::test]
    async fn a_gateway_timeout_with_a_json_body_is_returned_as_an_answer() {
        let http_client = HttpClient::new(
            serve(Script::Respond {
                status: STATUS_GATEWAY_TIMEOUT,
                body: r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
            }),
            "",
        );
        let reply = http_client
            .post_mcp(&Value::Null, Credentials::Anonymous, SHORT_TIMEOUT)
            .await
            .expect("the editor's own timeout answer carries a JSON body");
        assert_eq!(reply["id"], 1);
    }

    #[tokio::test]
    async fn a_gateway_timeout_without_a_json_body_stays_a_status_error() {
        let http_client = HttpClient::new(
            serve(Script::Respond {
                status: STATUS_GATEWAY_TIMEOUT,
                body: "upstream timed out",
            }),
            "",
        );
        let http_error = http_client
            .post_mcp(&Value::Null, Credentials::Anonymous, SHORT_TIMEOUT)
            .await
            .expect_err("a body that is not JSON cannot be an answer");
        assert_eq!(http_error.status(), Some(STATUS_GATEWAY_TIMEOUT));
    }

    #[tokio::test]
    async fn a_json_body_that_is_no_rpc_response_is_not_an_answer() {
        let http_client = HttpClient::new(
            serve(Script::Respond {
                status: 200,
                body: r#"{"Success":false}"#,
            }),
            "",
        );
        let http_error = http_client
            .post_mcp(&Value::Null, Credentials::Anonymous, SHORT_TIMEOUT)
            .await
            .expect_err("a body without result or error answers nothing");
        assert!(matches!(http_error, HttpError::InvalidBody { .. }));
    }

    #[tokio::test]
    async fn a_silent_server_times_out_after_the_request_was_sent() {
        let http_client = HttpClient::new(serve(Script::StaySilent), "");
        let http_error = http_client
            .post_mcp(&Value::Null, Credentials::Anonymous, SHORT_TIMEOUT)
            .await
            .expect_err("no answer arrives");
        assert_eq!(http_error.phase(), Some(RequestPhase::AfterSend));
        assert!(http_error.is_timeout());
    }

    #[tokio::test]
    async fn a_body_that_stops_arriving_times_out_between_pieces() {
        let http_client = HttpClient::new(serve(Script::StallTheBody), "");
        let http_error = http_client
            .get(
                "/",
                Credentials::Anonymous,
                SHORT_TIMEOUT,
                BodyRead::Full {
                    max_bytes: SMALL_BODY_LIMIT,
                },
            )
            .await
            .expect_err("the body never completes");
        assert!(http_error.is_timeout());
    }

    #[tokio::test]
    async fn a_refused_connection_is_reported_as_nothing_sent() {
        let http_client = HttpClient::new(closed_port(), "");
        let http_error = http_client
            .post_mcp(&Value::Null, Credentials::Anonymous, REFUSAL_TIMEOUT)
            .await
            .expect_err("nothing listens");
        assert_eq!(http_error.phase(), Some(RequestPhase::BeforeSend));
        assert!(http_error.is_connection_level());
    }
}
