//! Transport-reachability probe for the editor's HTTP endpoint.
//!
//! The probe answers exactly one question: is the transport reachable right now (TCP port,
//! then a `POST /mcp` ping)? It knows nothing about process liveness, crash markers or
//! project identity; the lifecycle code combines those with this observation.

use std::io::ErrorKind;
use std::time::Duration;

use hyper::Method;
use serde_json::json;
use tokio::net::TcpStream;

use crate::http::client::{
    json_rpc_request, BodyRead, Credentials, HttpClient, LOOPBACK_HOST, MCP_PATH, STATUS_OK,
    STATUS_UNAUTHORIZED,
};
use crate::log::debug;

/// Name this module logs under.
const LOGGER: &str = "editor_probe";

/// JSON-RPC method of the ping request.
const PING_METHOD: &str = "ping";

/// Outcome of a single probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TransportProbeResult {
    /// True when a TCP connection to the HTTP port succeeded.
    pub(crate) is_port_listening: bool,

    /// True when the ping answered with HTTP 200 or 401.
    pub(crate) is_ping_ok: bool,

    /// Status of the ping response. `None` when the ping was not attempted (port not
    /// listening) or failed at the transport level.
    pub(crate) ping_status_code: Option<u16>,
}

/// How a TCP connection attempt to the loopback port ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectOutcome {
    /// The connection was established.
    Connected,

    /// The operating system reported an error of this kind.
    Failed(ErrorKind),

    /// The probe's own time budget ran out before the attempt finished.
    BudgetElapsed,
}

/// Whether a connection attempt means the port is listening.
///
/// A refusal and any kind of timeout mean nothing listens. Every other error is unexpected
/// and counts as listening, so a live editor is never torn down on a doubt.
fn is_listening_after(connect_outcome: ConnectOutcome) -> bool {
    match connect_outcome {
        ConnectOutcome::Connected => true,
        ConnectOutcome::BudgetElapsed => false,
        ConnectOutcome::Failed(kind) => {
            kind != ErrorKind::ConnectionRefused && kind != ErrorKind::TimedOut
        }
    }
}

/// Observes transport-level reachability of the editor's HTTP endpoint.
#[derive(Debug, Clone)]
pub(crate) struct EditorProbe {
    /// Loopback port of the editor's HTTP server.
    port: u16,

    /// How long the TCP connection may take before nothing is assumed to listen.
    tcp_timeout: Duration,

    /// How long the ping may take before it counts as failed.
    ping_timeout: Duration,
}

impl EditorProbe {
    /// A probe for `port` with the given budgets for the TCP connection and the ping.
    pub(crate) fn new(port: u16, tcp_timeout: Duration, ping_timeout: Duration) -> Self {
        Self {
            port,
            tcp_timeout,
            ping_timeout,
        }
    }

    /// The same probe with another budget for the ping. A launch wait gives the ping the time
    /// left until its deadline: an editor whose game thread is busy starting up answers late,
    /// and a ping given up on sooner leaves the editor a closed connection to write its answer to.
    pub(crate) fn with_ping_timeout(&self, ping_timeout: Duration) -> Self {
        Self {
            ping_timeout,
            ..self.clone()
        }
    }

    /// Point the probe at another port (after the guest-mode port discovery picked one).
    pub(crate) fn set_port(&mut self, port: u16) {
        self.port = port;
    }

    /// Probe TCP reachability and, only if listening, ping `POST /mcp`.
    pub(crate) async fn observe(&self) -> TransportProbeResult {
        if !self.is_tcp_connectable().await {
            return TransportProbeResult {
                is_port_listening: false,
                is_ping_ok: false,
                ping_status_code: None,
            };
        }

        let (is_ping_ok, ping_status_code) = self.probe_ping().await;
        TransportProbeResult {
            is_port_listening: true,
            is_ping_ok,
            ping_status_code,
        }
    }

    /// Whether the HTTP port accepts a TCP connection.
    ///
    /// On loopback there is no slow-but-listening case to protect: a socket in the LISTEN
    /// state completes the handshake in the kernel without the application accepting, so
    /// connecting returns at once even while the editor's game thread is blocked. A timeout
    /// therefore means nothing is listening. (Some hosts silently drop the SYN for a closed
    /// loopback port instead of refusing it, so a timeout is the only signal there.)
    ///
    /// Any other error is unexpected, and the safe side to fall on is the one that never
    /// tears down a live editor, so it counts as listening.
    pub(crate) async fn is_tcp_connectable(&self) -> bool {
        let connect_outcome = match tokio::time::timeout(
            self.tcp_timeout,
            TcpStream::connect((LOOPBACK_HOST, self.port)),
        )
        .await
        {
            Ok(Ok(_stream)) => ConnectOutcome::Connected,
            Ok(Err(connect_error)) => ConnectOutcome::Failed(connect_error.kind()),
            Err(_elapsed) => ConnectOutcome::BudgetElapsed,
        };

        match connect_outcome {
            ConnectOutcome::BudgetElapsed | ConnectOutcome::Failed(ErrorKind::TimedOut) => {
                self.log_tcp_timeout();
            }
            ConnectOutcome::Failed(kind) if kind != ErrorKind::ConnectionRefused => {
                debug(
                    LOGGER,
                    &format!(
                        "TCP probe on port {} failed unexpectedly; treating as listening \
                         (fail-safe).",
                        self.port
                    ),
                );
            }
            ConnectOutcome::Connected | ConnectOutcome::Failed(_) => {}
        }
        is_listening_after(connect_outcome)
    }

    /// Ping `POST /mcp` and report whether an editor answered.
    ///
    /// 401 counts as an answer. The question is "is an editor serving HTTP on this port",
    /// not "was this request authorised": once a role is defined the MCP route needs a role
    /// token that this probe deliberately does not carry, so every ping comes back 401.
    /// Authorisation is settled afterwards by the identity check.
    async fn probe_ping(&self) -> (bool, Option<u16>) {
        let ping_body = json_rpc_request(PING_METHOD, json!({}));
        let http_client = HttpClient::new(self.port, "");
        // Only the status matters, so the body is not read.
        match http_client
            .send(
                Method::POST,
                MCP_PATH,
                Some(&ping_body),
                Credentials::Anonymous,
                self.ping_timeout,
                BodyRead::HeadersOnly,
            )
            .await
        {
            Ok(http_response) => (
                matches!(http_response.status, STATUS_OK | STATUS_UNAUTHORIZED),
                Some(http_response.status),
            ),
            Err(http_error) => {
                debug(
                    LOGGER,
                    &format!(
                        "Ping probe to port {} failed at the transport level: {http_error}",
                        self.port
                    ),
                );
                (false, None)
            }
        }
    }

    /// Log that the TCP probe timed out and what that means on loopback.
    fn log_tcp_timeout(&self) {
        debug(
            LOGGER,
            &format!(
                "TCP probe on port {} timed out; on loopback a listening socket \
                 answers immediately, so this means nothing is listening.",
                self.port
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::test_server::{closed_port, serve, serve_routes, Reply, RequestHead, Script};
    use std::sync::Arc;

    /// Time budget for both the TCP connection and the ping in these tests.
    const TEST_BUDGET: Duration = Duration::from_millis(400);

    /// A status the editor answers with when something is wrong on its side.
    const STATUS_SERVER_ERROR: u16 = 500;

    /// A status for a route the editor does not serve.
    const STATUS_NOT_FOUND: u16 = 404;

    /// A probe of `port` that uses the test budget for both waits.
    fn probe_of(port: u16) -> EditorProbe {
        EditorProbe::new(port, TEST_BUDGET, TEST_BUDGET)
    }

    #[tokio::test]
    async fn a_ping_answer_maps_to_a_probe_outcome() {
        // 200 and 401 both mean an editor is serving HTTP; any other status does not.
        let cases = [
            (STATUS_OK, true),
            (STATUS_UNAUTHORIZED, true),
            (STATUS_SERVER_ERROR, false),
            (STATUS_NOT_FOUND, false),
        ];
        for (status, should_ping_succeed) in cases {
            let port = serve(Script::Respond { status, body: "{}" });
            let probe_result = probe_of(port).observe().await;
            assert!(probe_result.is_port_listening, "status {status}");
            assert_eq!(
                probe_result.is_ping_ok, should_ping_succeed,
                "status {status}"
            );
            assert_eq!(
                probe_result.ping_status_code,
                Some(status),
                "status {status}"
            );
        }
    }

    #[tokio::test]
    async fn a_failed_ping_maps_to_unreachable() {
        // A hang-up and a silent peer are transport failures: no status, not an answer.
        for connection_script in [Script::HangUp, Script::StaySilent] {
            let probe_result = probe_of(serve(connection_script)).observe().await;
            assert!(probe_result.is_port_listening, "{connection_script:?}");
            assert!(!probe_result.is_ping_ok, "{connection_script:?}");
            assert_eq!(probe_result.ping_status_code, None, "{connection_script:?}");
        }
    }

    #[tokio::test]
    async fn a_longer_ping_budget_waits_for_a_late_answer() {
        const ANSWER_DELAY: Duration = Duration::from_millis(300);
        const SHORT_BUDGET: Duration = Duration::from_millis(100);
        const LONG_BUDGET: Duration = Duration::from_secs(5);

        let port = serve_routes(Arc::new(|_request_head: &RequestHead| {
            std::thread::sleep(ANSWER_DELAY);
            Reply {
                status: STATUS_OK,
                content_type: "application/json".to_owned(),
                body: b"{}".to_vec(),
                has_content_length: true,
            }
        }));
        let short_probe = EditorProbe::new(port, TEST_BUDGET, SHORT_BUDGET);

        let short_result = short_probe.observe().await;
        assert!(!short_result.is_ping_ok);

        let long_result = short_probe.with_ping_timeout(LONG_BUDGET).observe().await;
        assert!(long_result.is_ping_ok);
        assert_eq!(long_result.ping_status_code, Some(STATUS_OK));
    }

    #[test]
    fn a_connection_that_times_out_counts_as_not_listening() {
        assert!(!is_listening_after(ConnectOutcome::BudgetElapsed));
        assert!(!is_listening_after(ConnectOutcome::Failed(
            ErrorKind::TimedOut
        )));
        assert!(!is_listening_after(ConnectOutcome::Failed(
            ErrorKind::ConnectionRefused
        )));
    }

    #[test]
    fn a_connection_that_succeeds_or_fails_unexpectedly_counts_as_listening() {
        // Control: only a timeout or a refusal changes the verdict; the fail-safe side holds.
        assert!(is_listening_after(ConnectOutcome::Connected));
        assert!(is_listening_after(ConnectOutcome::Failed(
            ErrorKind::PermissionDenied
        )));
        assert!(is_listening_after(ConnectOutcome::Failed(
            ErrorKind::ConnectionReset
        )));
    }

    #[tokio::test]
    async fn a_port_nothing_listens_on_is_not_pinged() {
        let probe_result = probe_of(closed_port()).observe().await;
        assert_eq!(
            probe_result,
            TransportProbeResult {
                is_port_listening: false,
                is_ping_ok: false,
                ping_status_code: None,
            }
        );
    }
}
