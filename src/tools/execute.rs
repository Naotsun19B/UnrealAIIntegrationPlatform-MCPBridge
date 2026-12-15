//! `uaip_execute`, and the forwarding flow the other editor-bound tools share.
//!
//! One call: pass the reload gate, get a usable editor, check the version once per editor,
//! then forward the request with credentials that a fresh instance proof authorizes. A
//! request that may have reached the editor is never re-sent after a timeout or a lost
//! answer; only a connection that never got through is tried once more.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::config::compat::{
    bridge_version, check_bridge_version, check_uaip_version, embedded_manifest,
};
use crate::config::load::Config;
use crate::http::client::{HealthCheckError, HttpClient, HttpError};
use crate::http::probe::EditorProbe;
use crate::lifecycle::actor::LifecycleHandle;
use crate::lifecycle::restart_wait::{
    read_accepted_restart, read_restart_query, AcceptedRestart, QueryKind, RestartQuery, StageOne,
    StageOneStep, STATUS_POLL_INTERVAL, STATUS_QUERY_TIMEOUT,
};
use crate::lifecycle::state::{EditorState, Ownership};
use crate::lifecycle::version_cache::VersionVerdict;
use crate::log;
use crate::log::redact::register_secret;
use crate::mcp::dispatch::ToolCall;
use crate::mcp::progress::{editor_state_label, run_notifier, NOTIFICATION_INTERVAL};
use crate::tools::artifacts::{apply_policy, INLINED_ARTIFACTS_KEY};
use crate::tools::credentials::next_credentials;
use crate::tools::envelope::{
    bridge_failure_with, bridge_success, editor_reply_to_result, read_uaip_payload, ARTIFACTS_KEY,
    CONTENT_KEY, ERROR_CODE_KEY, ERROR_MESSAGE_KEY, INTERNAL_ERROR_CODE, RESULT_KEY, SUCCESS_KEY,
};
use crate::tools::errors::{
    classify_transport_error, describe_connection_error_on_retry, editor_unreachable_failure,
    is_shutdown_connection_drop, jsonrpc_error_failure, launch_error_failure, plain_failure,
    reload_in_progress_failure, timeout_failure, transport_failure, unconfirmed_failure,
    unconfirmed_outcome_text, version_failure, RestartAcrossRequest, RetryDecision,
    WorkAfterTimeout, EXECUTION_FAILED_CODE, NOT_ALLOWED_CODE, UNAUTHENTICATED_CODE,
};
use crate::tools::{lock, Shared};

/// Tool name.
pub(crate) const NAME: &str = "uaip_execute";

/// Name the log lines of this module carry.
const LOGGER: &str = "thin_proxy";

/// The argument that names the UAIP session a forwarded call belongs to.
const SESSION_ID_KEY: &str = "SessionId";

/// The field of a bridge-composed result that holds its message.
const MESSAGE_KEY: &str = "Message";

/// The field of a restart status query that names the attempt.
const ATTEMPT_ID_KEY: &str = "AttemptId";

/// The field of a restart answer that holds the restart state.
const STATE_KEY: &str = "State";

/// The field that carries the editor's own answer to the restart request.
const ACCEPTED_RESPONSE_KEY: &str = "AcceptedResponse";

/// The fields copied from the editor's answer when a restart is declined.
const DECLINE_KEYS: [&str; 2] = ["DeclineReason", "DeclineDetail"];

/// The key of the editor's verdict that holds what the caller can do about a declined restart.
const REMEDY_KEY: &str = "Remedy";

/// The key that lists, by full name, the commands the caller is advised to call.
const SUGGESTED_COMMANDS_KEY: &str = "SuggestedCommands";

/// The short command names the editor's remedy sentences use, with the full names they stand for.
const REMEDY_COMMAND_NAMES: [(&str, &str); 2] = [
    ("RestartEditor", RESTART_EDITOR_COMMAND),
    ("GetRestartStatus", GET_RESTART_STATUS_COMMAND),
];

/// The command that closes the editor.
const SHUTDOWN_EDITOR_COMMAND: &str = "UAIP.Editor.Workspace.ShutdownEditor";

/// The command that restarts the editor.
const RESTART_EDITOR_COMMAND: &str = "UAIP.Editor.Workspace.RestartEditor";

/// The command that reports how a restart attempt stands.
const GET_RESTART_STATUS_COMMAND: &str = "UAIP.Editor.Workspace.GetRestartStatus";

/// The argument that holds the window, in seconds, the editor gives the command.
const TIMEOUT_SECONDS_KEY: &str = "TimeoutSeconds";

/// The argument that names the command `uaip_execute` runs.
const COMMAND_NAME_KEY: &str = "CommandName";

/// The argument that carries the parameters of the command.
const PARAMS_KEY: &str = "Params";

/// The error code of an editor refusal that may stem from a modal dialog.
const NOT_ALLOWED_ERROR_CODE: &str = NOT_ALLOWED_CODE;

/// The field of a refusal's `Result` that marks a modal dialog as the cause.
const MODAL_DIALOG_BLOCKING_KEY: &str = "ModalDialogBlocking";

/// The HTTP status of a request the editor refused for lack of valid credentials.
const HTTP_STATUS_UNAUTHORIZED: u16 = 401;

/// How many times one request is sent at most: the first try and one re-send.
const MAX_SEND_ATTEMPTS: u32 = 2;

/// The progress label while the editor runs the command.
const PROGRESS_LABEL_RUNNING: &str = "RUNNING";

/// The progress label while the bridge waits for the editor to restart.
const PROGRESS_LABEL_RESTARTING: &str = "RESTARTING";

/// The shortest `TimeoutSeconds` window the editor accepts, in seconds.
const MIN_COMMAND_TIMEOUT_SECONDS: f64 = 1.0;

/// The longest `TimeoutSeconds` window the editor accepts, in seconds.
const MAX_COMMAND_TIMEOUT_SECONDS: f64 = 1800.0;

/// How much longer than the editor's own window the bridge keeps listening, in seconds, so
/// the editor's execution-timeout answer arrives before the bridge's read timeout.
const COMMAND_TIMEOUT_MARGIN_SECONDS: f64 = 60.0;

/// The `TimeoutSeconds` argument when it is a window the editor accepts.
pub(crate) fn requested_timeout_seconds(arguments: &Value) -> Option<f64> {
    let value = arguments.get(TIMEOUT_SECONDS_KEY)?.as_f64()?;
    if !(MIN_COMMAND_TIMEOUT_SECONDS..=MAX_COMMAND_TIMEOUT_SECONDS).contains(&value) {
        return None;
    }
    Some(value)
}

/// How long the bridge waits for the answer of one `uaip_execute`: the command timeout, or
/// the requested window plus a margin when that is longer.
pub(crate) fn timeout_of(current_config: &Config, arguments: &Value) -> Duration {
    let base = current_config.command_timeout_seconds as f64;
    match requested_timeout_seconds(arguments) {
        Some(requested) => {
            Duration::from_secs_f64(base.max(requested + COMMAND_TIMEOUT_MARGIN_SECONDS))
        }
        None => Duration::from_secs(current_config.command_timeout_seconds),
    }
}

/// Run `uaip_execute`.
pub(crate) async fn run(shared_state: &Arc<Shared>, tool_call: ToolCall) -> Value {
    let timeout = timeout_of(&shared_state.config_snapshot(), &tool_call.arguments);
    forward(shared_state, tool_call, timeout).await
}

/// A successful answer whose only content is `message`.
fn message_success(message: &str) -> Value {
    let mut result = Map::new();
    result.insert(MESSAGE_KEY.to_owned(), json!(message));
    bridge_success(Value::Object(result))
}

/// The JSON-RPC request that asks the editor to run the tool `name` with `arguments`.
fn tools_call_body(id: u64, name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
}

/// Stops the progress notifier when the call ends, however it ends.
struct NotifierGuard(tokio::task::JoinHandle<()>);

impl Drop for NotifierGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Tells the lifecycle that a request is in flight until the guard is dropped.
struct InFlightGuard(LifecycleHandle);

impl InFlightGuard {
    /// Mark a request as in flight on `lifecycle` until the guard is dropped.
    fn new(lifecycle: &LifecycleHandle) -> Self {
        lifecycle.request_started();
        Self(lifecycle.clone())
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.request_finished();
    }
}

/// A probe of the editor port the configuration names.
fn editor_probe(current_config: &Config) -> EditorProbe {
    EditorProbe::new(
        current_config.http_port,
        Duration::from_secs_f64(current_config.probe_tcp_timeout_seconds),
        Duration::from_secs_f64(current_config.probe_ping_timeout_seconds),
    )
}

/// Overwrites the `SessionId` argument with the bridge's own session.
///
/// A caller-supplied value, even one equal to the bridge's, is registered as a secret and
/// noted in the log without being printed, because a session id binds a role and names a
/// session folder. Returns whether the caller had supplied one.
fn inject_sticky_session_id(
    tool_name: &str,
    arguments: &mut Value,
    session_id: &str,
) -> SessionInjection {
    let Value::Object(fields) = arguments else {
        return SessionInjection::NotInjected;
    };
    // The editor reads argument keys without regard to letter case, so every spelling the
    // caller used is removed, not only the exact one.
    let caller_keys: Vec<String> = fields
        .keys()
        .filter(|key| key.eq_ignore_ascii_case(SESSION_ID_KEY))
        .cloned()
        .collect();
    let mut has_caller_session = false;
    for caller_key in caller_keys {
        if let Some(Value::String(caller_session)) = fields.remove(&caller_key) {
            if !caller_session.is_empty() {
                register_secret(&caller_session);
                has_caller_session = true;
            }
        }
    }
    let caller_session_state = if has_caller_session {
        log::info(
            LOGGER,
            &format!(
                "Overwriting the SessionId the caller supplied with this bridge's sticky session \
                    for {tool_name}. One MCP connection maps to one UAIP session."
            ),
        );
        SessionInjection::CallerSessionReplaced
    } else {
        SessionInjection::BridgeSessionFilledIn
    };
    fields.insert(SESSION_ID_KEY.to_owned(), json!(session_id));
    caller_session_state
}

/// What injecting the bridge's session id into a call's arguments did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionInjection {
    /// The arguments are not an object, so nothing was written.
    NotInjected,

    /// The caller had supplied a session id, which was overwritten.
    CallerSessionReplaced,

    /// The caller supplied no session id (missing or empty); the bridge's was filled in.
    BridgeSessionFilledIn,
}

/// The command a forwarded `uaip_execute` names, empty for the other tools.
fn command_name_of(name: &str, arguments: &Value) -> String {
    if name != NAME {
        return String::new();
    }
    // The editor reads the key and resolves the command name without regard to letter case,
    // so the special handling of the lifecycle commands must too.
    arguments
        .as_object()
        .and_then(|fields| {
            fields
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(COMMAND_NAME_KEY))
        })
        .and_then(|(_, value)| value.as_str())
        .unwrap_or("")
        .to_owned()
}

/// Whether `actual` names the command `expected`, ignoring letter case as the editor does.
fn is_same_command(actual: &str, expected: &str) -> bool {
    actual.eq_ignore_ascii_case(expected)
}

/// Whether the bridge tracks no editor session at all.
async fn has_no_session(shared_state: &Shared) -> bool {
    shared_state
        .lifecycle
        .status()
        .await
        .is_some_and(|lifecycle_status| {
            lifecycle_status.state == EditorState::Stopped
                && lifecycle_status.ownership == Ownership::None
        })
}

/// `ShutdownEditor` with no session and nothing listening is a successful no-op.
async fn shutdown_without_editor(shared_state: &Shared, current_config: &Config) -> Option<Value> {
    if !has_no_session(shared_state).await
        || editor_probe(current_config)
            .observe()
            .await
            .is_port_listening
    {
        return None;
    }
    Some(message_success(
        "ShutdownEditor: editor is not running, treated as no-op.",
    ))
}

/// `RestartEditor` with no session just starts the editor, without the start, shutdown,
/// start cycle that forwarding would cause.
async fn restart_without_session(shared_state: &Shared, current_config: &Config) -> Option<Value> {
    if !has_no_session(shared_state).await {
        return None;
    }
    let port_was_listening = editor_probe(current_config)
        .observe()
        .await
        .is_port_listening;
    if let Err(launch_error) = shared_state.lifecycle.ensure_editor().await {
        return Some(launch_error_failure(&launch_error));
    }
    let generation = shared_state
        .lifecycle
        .status()
        .await
        .map_or(0, |lifecycle_status| lifecycle_status.editor_epoch());
    if let Some(refusal) = ensure_version_checked(shared_state, current_config, generation).await {
        return Some(refusal);
    }
    let message = if port_was_listening {
        "RestartEditor: this bridge was not tracking an editor session, but one was already \
            listening on the port and has been attached to. Nothing was restarted or terminated."
    } else {
        "RestartEditor: editor was not running, started without restart cycle."
    };
    Some(message_success(message))
}

/// Check the editor's version once per editor and cache the outcome. Returns the refusal
/// to hand back, or `None` when the call may go on.
pub(crate) async fn ensure_version_checked(
    shared_state: &Shared,
    current_config: &Config,
    generation: u64,
) -> Option<Value> {
    if shared_state.startup.should_skip_version_check {
        return None;
    }
    match lock(&shared_state.version_cache).verdict(generation) {
        VersionVerdict::Passed => return None,
        VersionVerdict::Failed(compatibility_error) => {
            return Some(version_failure(&compatibility_error));
        }
        VersionVerdict::Unchecked => {}
    }
    let compatibility_manifest = match embedded_manifest() {
        Ok(compatibility_manifest) => compatibility_manifest,
        Err(compatibility_error) => {
            return Some(version_failure(&compatibility_error));
        }
    };
    let http_client = HttpClient::new(current_config.http_port, shared_state.session_id.clone());
    let request_credentials = next_credentials(current_config).await;
    let handshake = Duration::from_secs(current_config.handshake_timeout_seconds);
    let result = match http_client
        .health_check_result(request_credentials, handshake)
        .await
    {
        Ok(result) => result,
        Err(HealthCheckError::Http(http_error)) if http_error.status() == Some(401) => {
            return Some(plain_failure(
                UNAUTHENTICATED_CODE,
                &format!(
                    "UAIP version check was refused by the editor (401 Unauthorized). The editor \
                    requires a role token: check 'role_name' / 'role_token' in config.json and the \
                    editor's [UAIP.Roles]. If they are correct, the bridge may have withheld the \
                    token because it could not verify the editor; see the bridge log. {http_error}"
                ),
            ));
        }
        Err(health_check_error) => {
            return Some(editor_unreachable_failure(&format!(
                "UAIP version check failed (will retry): {health_check_error}"
            )));
        }
    };
    let uaip_version = result
        .get("UAIPVersion")
        .and_then(Value::as_str)
        .unwrap_or("");
    let minimum_bridge = result.get("MinBridgeVersion").and_then(Value::as_str);
    let verdict = check_uaip_version(uaip_version, &compatibility_manifest)
        .and_then(|()| check_bridge_version(bridge_version(), minimum_bridge));
    lock(&shared_state.version_cache).record(generation, verdict.clone());
    verdict
        .err()
        .map(|compatibility_error| version_failure(&compatibility_error))
}

/// Whether an editor answer is the editor refusing because a modal dialog blocks it. Every
/// part has to hold: any other refusal is an ordinary one and the bridge must not act on the
/// process because of it.
pub(crate) fn is_modal_dialog_refusal(payload: Option<&Value>) -> bool {
    let Some(payload) = payload else {
        return false;
    };
    payload.get(SUCCESS_KEY) == Some(&Value::Bool(false))
        && payload.get(ERROR_CODE_KEY).and_then(Value::as_str) == Some(NOT_ALLOWED_ERROR_CODE)
        && payload
            .get(RESULT_KEY)
            .and_then(|result| result.get(MODAL_DIALOG_BLOCKING_KEY))
            == Some(&Value::Bool(true))
}

/// Whether this bridge launched the editor it is tracking.
async fn is_editor_process_owned(shared_state: &Shared) -> bool {
    shared_state
        .lifecycle
        .status()
        .await
        .is_some_and(|lifecycle_status| lifecycle_status.ownership == Ownership::Owned)
}

/// How long a departing editor may keep the port bound after it accepted `ShutdownEditor`.
const SHUTDOWN_PORT_RELEASE_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the port is probed while waiting for it to be released.
const SHUTDOWN_PORT_RELEASE_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Wait, bounded, for a departing editor to stop holding the port. TCP reachability is the
/// signal: an editor whose game thread is blocked keeps the port bound while answering
/// nothing, so a silent ping would report an exit that has not happened.
async fn wait_for_editor_port_released(
    current_config: &Config,
    timeout: Duration,
) -> PortReleaseOutcome {
    let editor_port_probe = editor_probe(current_config);
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if !editor_port_probe.observe().await.is_port_listening {
            return PortReleaseOutcome::Released;
        }
        if tokio::time::Instant::now() >= deadline {
            log::warning(
                LOGGER,
                &format!(
                    "Port {} is still bound {}s after the editor was asked to exit.",
                    current_config.http_port,
                    timeout.as_secs()
                ),
            );
            return PortReleaseOutcome::StillBound;
        }
        tokio::time::sleep(SHUTDOWN_PORT_RELEASE_POLL_INTERVAL).await;
    }
}

/// Whether the editor port was released within the wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
enum PortReleaseOutcome {
    /// Nothing listens on the port any more.
    Released,

    /// The port was still bound when the wait ran out.
    StillBound,
}

/// Said when an editor that stopped answering belongs to someone else.
const NOT_OWNED_UNRESPONSIVE_TEXT: &str =
    "The editor on this port has stopped answering, and this \
    bridge did not launch it. Terminating a process it does not own would destroy unsaved work in \
    a session that belongs to whoever started it, so the request is refused. Ask that owner to \
    close the editor, then retry.";

/// The failure text for a terminated dialog-blocked editor whose port stayed bound.
fn shutdown_port_still_bound_dialog_text(port: u16) -> String {
    format!(
        "ShutdownEditor: a modal dialog was blocking the editor and the bridge tried to terminate \
            it, but port {port} was still bound {}s later, so the process has not exited. Check \
            uaip_get_editor_status before assuming it is gone.",
        SHUTDOWN_PORT_RELEASE_TIMEOUT.as_secs()
    )
}

/// The failure text for an accepted `ShutdownEditor` whose port stayed bound.
fn shutdown_port_still_bound_text(port: u16) -> String {
    format!(
        "ShutdownEditor was accepted by the editor, but port {port} was still bound {}s later, so \
            the process has not exited. Everything it holds open, loaded DLLs included, is still \
            locked. Check uaip_get_editor_status before assuming the process is gone.",
        SHUTDOWN_PORT_RELEASE_TIMEOUT.as_secs()
    )
}

/// Stop or relaunch an editor that stopped answering, by acting on the process this bridge
/// launched. An editor the bridge did not launch is never touched.
async fn recover_unresponsive_editor(shared_state: &Shared, command_name: &str) -> Value {
    if !is_editor_process_owned(shared_state).await {
        return plain_failure(NOT_ALLOWED_CODE, NOT_OWNED_UNRESPONSIVE_TEXT);
    }
    if is_same_command(command_name, RESTART_EDITOR_COMMAND) {
        return match shared_state.lifecycle.restart_editor().await {
            Ok(_) => message_success(
                "RestartEditor: the editor had stopped answering, so it was \
                terminated and relaunched locally instead of over HTTP.",
            ),
            Err(launch_error) => launch_error_failure(&launch_error),
        };
    }
    shared_state.lifecycle.stop().await;
    message_success(
        "ShutdownEditor: the editor had stopped answering, so it was terminated \
        locally instead of over HTTP.",
    )
}

/// Stop or relaunch an editor whose game thread a modal dialog holds, so that it cannot act
/// on the command by itself. The process this bridge launched is dealt with directly.
async fn recover_dialog_blocked_editor(
    shared_state: &Shared,
    current_config: &Config,
    command_name: &str,
) -> Value {
    if is_same_command(command_name, RESTART_EDITOR_COMMAND) {
        return match shared_state.lifecycle.restart_editor().await {
            Ok(_) => message_success(
                "RestartEditor: a modal dialog was blocking the editor, so it \
                was terminated and relaunched locally. Unsaved work and the result of the write \
                that opened the dialog were lost.",
            ),
            Err(launch_error) => launch_error_failure(&launch_error),
        };
    }
    shared_state.lifecycle.stop().await;
    let port_release =
        wait_for_editor_port_released(current_config, SHUTDOWN_PORT_RELEASE_TIMEOUT).await;
    if port_release == PortReleaseOutcome::StillBound {
        return plain_failure(
            EXECUTION_FAILED_CODE,
            &shutdown_port_still_bound_dialog_text(current_config.http_port),
        );
    }
    message_success(
        "ShutdownEditor: a modal dialog was blocking the editor, so it was terminated \
        locally. Unsaved work and the result of the write that opened the dialog were lost.",
    )
}

/// Forward `ShutdownEditor` and report what the editor actually did: the editor let go of
/// the port (success), refused the command (its own error, forwarded), or nothing confirmed
/// either way (unknown, never success).
async fn forward_shutdown(
    shared_state: &Shared,
    http_client: &HttpClient,
    current_config: &Config,
    body: &Value,
) -> Value {
    // The handshake budget: an editor asked to exit answers within a tick or drops the
    // connection, and waiting out the full command budget adds nothing.
    let handshake = Duration::from_secs(current_config.handshake_timeout_seconds);
    let in_flight = InFlightGuard::new(&shared_state.lifecycle);
    let request_credentials = next_credentials(current_config).await;
    let accepted_answer = http_client
        .post_mcp(body, request_credentials, handshake)
        .await;
    drop(in_flight);

    let reply = match accepted_answer {
        Ok(reply) => reply,
        Err(http_error) if is_shutdown_connection_drop(&http_error) => {
            // Recorded after the request, not before: an editor that refuses the command is
            // never marked as stopped.
            shared_state.lifecycle.note_intentional_shutdown();
            return message_success(
                "Editor shut down: it dropped the connection instead of answering.",
            );
        }
        Err(http_error) => {
            return transport_failure(&http_error, &RestartAcrossRequest::NotApplicable);
        }
    };

    let payload = read_uaip_payload(&reply);
    let Some(payload) = payload.filter(|payload| payload.get(SUCCESS_KEY).is_some()) else {
        return unconfirmed_failure(
            EXECUTION_FAILED_CODE,
            "ShutdownEditor: the editor's answer could not be read, so whether it is exiting is \
                unknown.",
        );
    };
    if is_modal_dialog_refusal(Some(&payload)) && is_editor_process_owned(shared_state).await {
        return recover_dialog_blocked_editor(
            shared_state,
            current_config,
            SHUTDOWN_EDITOR_COMMAND,
        )
        .await;
    }
    if payload.get(SUCCESS_KEY) != Some(&Value::Bool(true)) {
        log::warning(
            LOGGER,
            &format!(
                "ShutdownEditor was refused by the editor ({}): {}",
                payload
                    .get(ERROR_CODE_KEY)
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                payload
                    .get(ERROR_MESSAGE_KEY)
                    .and_then(Value::as_str)
                    .unwrap_or("")
            ),
        );
        return finish(http_client, current_config, reply).await;
    }

    // Accepted: the bridge's view is updated before anything is awaited, so the health poll
    // cannot read the departing port as a crash.
    shared_state.lifecycle.note_intentional_shutdown();
    let port_release =
        wait_for_editor_port_released(current_config, SHUTDOWN_PORT_RELEASE_TIMEOUT).await;
    if port_release == PortReleaseOutcome::Released {
        return message_success("Editor shut down.");
    }
    plain_failure(
        EXECUTION_FAILED_CODE,
        &shutdown_port_still_bound_text(current_config.http_port),
    )
}

/// Forward one tool call to the editor.
pub(crate) async fn forward(
    shared_state: &Arc<Shared>,
    tool_call: ToolCall,
    timeout: Duration,
) -> Value {
    let Ok(_gate) = shared_state.reload_gate.try_read() else {
        return reload_in_progress_failure();
    };
    let current_config = shared_state.config_snapshot();
    let ToolCall {
        name,
        mut arguments,
        progress_token,
        outbox,
    } = tool_call;
    let command_name = command_name_of(&name, &arguments);

    let is_shutdown_command = is_same_command(&command_name, SHUTDOWN_EDITOR_COMMAND);
    let is_restart_command = is_same_command(&command_name, RESTART_EDITOR_COMMAND);

    if is_shutdown_command {
        if let Some(result) = shutdown_without_editor(shared_state, &current_config).await {
            return result;
        }
    }
    if is_restart_command {
        if let Some(result) = restart_without_session(shared_state, &current_config).await {
            return result;
        }
    }

    // An editor that stopped answering cannot be shut down or restarted over HTTP: the
    // request would only fail once the command budget expires. An explicit request is the
    // context in which acting on the process itself is allowed.
    if is_shutdown_command || is_restart_command {
        let is_unresponsive = shared_state
            .lifecycle
            .status()
            .await
            .is_some_and(|lifecycle_status| lifecycle_status.state == EditorState::Unresponsive);
        if is_unresponsive {
            return recover_unresponsive_editor(shared_state, &command_name).await;
        }
    }

    let label: Arc<Mutex<&'static str>> = Arc::new(Mutex::new(PROGRESS_LABEL_RUNNING));
    let _notifier = progress_token.map(|token| {
        let label = Arc::clone(&label);
        NotifierGuard(tokio::spawn(run_notifier(
            token,
            outbox,
            NOTIFICATION_INTERVAL,
            move || (*lock(&label)).to_owned(),
        )))
    });

    // The caller's session id never reaches the editor: the bridge's own replaces it.
    inject_sticky_session_id(&name, &mut arguments, &shared_state.session_id);
    let id = shared_state.next_call_id.fetch_add(1, Ordering::SeqCst);
    let body = tools_call_body(id, &name, arguments);

    let http_client = HttpClient::new(current_config.http_port, shared_state.session_id.clone());
    let mut was_editor_restarted = false;
    let mut has_reloaded_token = false;

    for attempt in 0..MAX_SEND_ATTEMPTS {
        let launch_outcome = match shared_state.lifecycle.ensure_editor().await {
            Ok(launch_outcome) => launch_outcome,
            Err(launch_error) => return launch_error_failure(&launch_error),
        };
        if attempt > 0 {
            was_editor_restarted = launch_outcome.has_launched;
        }
        let lifecycle_status = shared_state.lifecycle.status().await;
        let generation = lifecycle_status
            .as_ref()
            .map_or(0, |lifecycle_status| lifecycle_status.launch_generation);
        let epoch = lifecycle_status
            .as_ref()
            .map_or(0, |lifecycle_status| lifecycle_status.editor_epoch());
        if let Some(lifecycle_status) = &lifecycle_status {
            *lock(&label) = editor_state_label(lifecycle_status.state.name());
        }
        if let Some(refusal) = ensure_version_checked(shared_state, &current_config, epoch).await {
            return refusal;
        }

        // The answer of ShutdownEditor decides the outcome, so it is read, not assumed.
        if is_shutdown_command {
            return forward_shutdown(shared_state, &http_client, &current_config, &body).await;
        }

        let is_restart_expected = is_restart_command;
        if is_restart_expected {
            shared_state
                .lifecycle
                .expect_self_restart(Duration::from_secs(
                    current_config.http_startup_timeout_seconds
                        + current_config.handshake_timeout_seconds,
                ));
        }

        let in_flight = InFlightGuard::new(&shared_state.lifecycle);
        let request_credentials = next_credentials(&current_config).await;
        let editor_answer = http_client
            .post_mcp(&body, request_credentials, timeout)
            .await;
        drop(in_flight);

        let http_error = match editor_answer {
            Ok(reply) => {
                let answered = AnsweredRequest {
                    is_restart_expected,
                    label: &label,
                };
                return handle_editor_answer(
                    shared_state,
                    &http_client,
                    &current_config,
                    reply,
                    &answered,
                )
                .await;
            }
            Err(http_error) => http_error,
        };
        if is_restart_expected {
            shared_state.lifecycle.cancel_self_restart();
        }

        // A rejected token that comes from a file may only be stale: the file is read again
        // for one more try.
        if http_error.status() == Some(HTTP_STATUS_UNAUTHORIZED)
            && current_config.resolved_role_token_file().is_some()
        {
            if !has_reloaded_token && current_config.role_token.is_empty() {
                has_reloaded_token = true;
                log::warning(
                    LOGGER,
                    "The editor answered 401; the role token is read again and the request retried \
                        once.",
                );
                continue;
            }
            return plain_failure(
                UNAUTHENTICATED_CODE,
                &format!(
                "MCP request rejected with 401 Unauthorized even after reloading the role token \
                    for role '{}' from '{}'. Check that this role is still defined in the editor's \
                    [UAIP.Roles] and that the token file is current.",
                current_config.role_name,
                current_config
                    .resolved_role_token_file()
                    .map_or_else(String::new, |path| path.display().to_string())
            ),
            );
        }

        match classify_transport_error(&http_error) {
            RetryDecision::RestartAndRetry if attempt == 0 => {
                log::warning(
                    LOGGER,
                    &format!(
                        "The request never reached the editor ({http_error}); the editor is \
                        checked and the request sent once more."
                    ),
                );
                if let Err(refusal) = shared_state.lifecycle.request_failed(generation).await {
                    return launch_error_failure(&refusal);
                }
                continue;
            }
            RetryDecision::RestartAndRetry => {
                return editor_unreachable_failure(&describe_connection_error_on_retry(
                    &http_error,
                    was_editor_restarted,
                ));
            }
            RetryDecision::FailNoRestart => {
                let restart =
                    restart_across_request(shared_state, &current_config, &http_error, generation)
                        .await;
                return transport_failure(&http_error, &restart);
            }
        }
    }
    plain_failure(INTERNAL_ERROR_CODE, "Unexpected proxy error.")
}

/// Bring back an editor this bridge launched after it dropped a request that had been sent,
/// and say whether that happened. The request itself is never sent again. An editor this
/// bridge did not launch is left alone and nothing is marked; whether it ended is told by its
/// port.
async fn restart_across_request(
    shared_state: &Shared,
    current_config: &Config,
    http_error: &HttpError,
    generation: u64,
) -> RestartAcrossRequest {
    if !matches!(http_error, HttpError::Disconnected { .. }) {
        return RestartAcrossRequest::NotApplicable;
    }
    if !is_editor_process_owned(shared_state).await {
        return if editor_probe(current_config)
            .observe()
            .await
            .is_port_listening
        {
            RestartAcrossRequest::NotApplicable
        } else {
            RestartAcrossRequest::EditorEnded
        };
    }
    let restart_result = match shared_state.lifecycle.request_failed(generation).await {
        Ok(()) => shared_state.lifecycle.ensure_editor().await,
        Err(refusal) => Err(refusal),
    };
    match restart_result {
        Ok(launch_outcome) if launch_outcome.has_launched => RestartAcrossRequest::Restarted,
        Ok(_) => RestartAcrossRequest::NotApplicable,
        Err(_) => {
            let state = shared_state
                .lifecycle
                .status()
                .await
                .map_or_else(String::new, |lifecycle_status| {
                    lifecycle_status.state.name().to_owned()
                });
            RestartAcrossRequest::NotRestarted { state }
        }
    }
}

/// What `handle_editor_answer` needs to know about the request that was answered.
struct AnsweredRequest<'a> {
    /// Whether the request was a `RestartEditor` whose outcome has to be followed.
    is_restart_expected: bool,

    /// The progress label the notifier reports, updated while a restart is awaited.
    label: &'a Mutex<&'static str>,
}

/// Turn an editor answer that arrived into the tool result. A `RestartEditor` answer is
/// examined further: a refusal cancels the expected restart, and an accepted request is
/// followed until its outcome is known.
async fn handle_editor_answer(
    shared_state: &Shared,
    http_client: &HttpClient,
    current_config: &Config,
    reply: Value,
    answered: &AnsweredRequest<'_>,
) -> Value {
    if !answered.is_restart_expected {
        return finish(http_client, current_config, reply).await;
    }

    let payload = read_uaip_payload(&reply);
    let is_success = payload
        .as_ref()
        .and_then(|payload_value| payload_value.get(SUCCESS_KEY))
        == Some(&Value::Bool(true));
    if !is_success {
        // A refusal leaves the editor where it was: no replacement is coming.
        shared_state.lifecycle.cancel_self_restart();
        if is_modal_dialog_refusal(payload.as_ref()) && is_editor_process_owned(shared_state).await
        {
            return recover_dialog_blocked_editor(
                shared_state,
                current_config,
                RESTART_EDITOR_COMMAND,
            )
            .await;
        }
        return finish(http_client, current_config, reply).await;
    }
    let Some(attempt) = payload.as_ref().and_then(read_accepted_restart) else {
        return finish(http_client, current_config, reply).await;
    };

    // The wait runs outside the in-flight window: the editor is going away.
    let inlined = apply_policy(reply, http_client, current_config).await;
    let result = editor_reply_to_result(&inlined);
    *lock(answered.label) = PROGRESS_LABEL_RESTARTING;
    let accepted_answer = AcceptedAnswer {
        result,
        inlined: &inlined,
        payload: payload.as_ref().unwrap_or(&Value::Null),
    };
    await_restart_outcome(
        shared_state,
        http_client,
        current_config,
        &attempt,
        accepted_answer,
    )
    .await
}

/// What a restart wait made of the accepted request.
struct AcceptedAnswer<'a> {
    /// The tool result for the accepted answer, as it is returned when nothing else happened.
    result: Value,
    /// The artifact-inlined editor reply the result was made from.
    inlined: &'a Value,
    /// The UAIP payload of the accepted answer.
    payload: &'a Value,
}

/// The full names of the commands a remedy sentence names by their short names, in a fixed order.
fn commands_named_by_remedy(remedy: &str) -> Vec<&'static str> {
    REMEDY_COMMAND_NAMES
        .iter()
        .filter(|(short_name, _)| remedy.contains(short_name))
        .map(|(_, full_name)| *full_name)
        .collect()
}

/// The error message of a declined restart: the editor's message with its remedy sentence
/// appended, so the sentence is not carried as a separate field.
fn declined_error_message(outcome_message: Option<&str>, remedy: Option<&str>) -> Value {
    match (outcome_message, remedy) {
        (None, None) => Value::Null,
        (Some(message), None) => json!(message),
        (None, Some(remedy)) => json!(remedy),
        (Some(message), Some(remedy)) => json!(format!("{message} {remedy}")),
    }
}

/// The decline result: the editor refused to restart after it had accepted the request. The
/// editor's own wording passes through; the verdict names the error when the editor did. The
/// remedy is not copied as a field of its own: it ends the error message, and the commands it
/// names are listed with their full names in `Result.SuggestedCommands`.
fn restart_declined_result(
    attempt: &AcceptedRestart,
    restart_query: &RestartQuery,
    accepted_answer: &AcceptedAnswer<'_>,
) -> Value {
    let data = restart_query.data.as_ref();
    let mut result = Map::new();
    for key in DECLINE_KEYS {
        if let Some(value) = data.and_then(|data| data.get(key)) {
            result.insert(key.to_owned(), value.clone());
        }
    }
    result.insert(ATTEMPT_ID_KEY.to_owned(), json!(attempt.attempt_id));
    result.insert(STATE_KEY.to_owned(), json!(restart_query.state));
    result.insert(
        ACCEPTED_RESPONSE_KEY.to_owned(),
        accepted_answer.payload.clone(),
    );
    let remedy = data
        .and_then(|data| data.get(REMEDY_KEY))
        .and_then(Value::as_str);
    let suggested_commands = remedy.map(commands_named_by_remedy).unwrap_or_default();
    if !suggested_commands.is_empty() {
        result.insert(SUGGESTED_COMMANDS_KEY.to_owned(), json!(suggested_commands));
    }
    let read_outcome_field = |key: &str| {
        data.and_then(|data| data.get(key))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let mut extra = Map::new();
    extra.insert(RESULT_KEY.to_owned(), Value::Object(result));
    extra.insert(
        ARTIFACTS_KEY.to_owned(),
        accepted_answer
            .payload
            .get(ARTIFACTS_KEY)
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    let outcome_error_code = match read_outcome_field("OutcomeErrorCode") {
        Value::Null => json!(EXECUTION_FAILED_CODE),
        other => other,
    };
    extra.insert(ERROR_CODE_KEY.to_owned(), outcome_error_code);
    extra.insert(
        ERROR_MESSAGE_KEY.to_owned(),
        declined_error_message(read_outcome_field("OutcomeErrorMessage").as_str(), remedy),
    );
    // The inlined artifacts sit in the forwarded result of the accepted answer; they go to the
    // top level of the declined answer's JSON text, where every other response keeps them.
    if let Some(inlined) = accepted_answer
        .inlined
        .get("result")
        .and_then(|forwarded_result| forwarded_result.get(INLINED_ARTIFACTS_KEY))
    {
        extra.insert(INLINED_ARTIFACTS_KEY.to_owned(), inlined.clone());
    }
    bridge_failure_with(EXECUTION_FAILED_CODE, "", extra)
}

/// Ask the editor how the restart attempt stands. The question goes straight to the editor:
/// it is not a call in flight and does not credit the editor's health.
async fn query_restart_status(
    shared_state: &Shared,
    http_client: &HttpClient,
    current_config: &Config,
    attempt_id: &str,
) -> RestartQuery {
    let id = shared_state.next_call_id.fetch_add(1, Ordering::SeqCst);
    let mut arguments = Map::new();
    arguments.insert(
        COMMAND_NAME_KEY.to_owned(),
        json!(GET_RESTART_STATUS_COMMAND),
    );
    arguments.insert(PARAMS_KEY.to_owned(), json!({ATTEMPT_ID_KEY: attempt_id}));
    arguments.insert(SESSION_ID_KEY.to_owned(), json!(shared_state.session_id));
    let body = tools_call_body(id, NAME, Value::Object(arguments));
    let request_credentials = next_credentials(current_config).await;
    match http_client
        .post_mcp(&body, request_credentials, STATUS_QUERY_TIMEOUT)
        .await
    {
        Ok(reply) => read_restart_query(read_uaip_payload(&reply).as_ref()),
        Err(_) => RestartQuery::transient(),
    }
}

/// A different editor answers on the port: make it the one this bridge talks to.
async fn adopt_restart_successor(
    shared_state: &Shared,
    current_config: &Config,
    attempt: &AcceptedRestart,
    accepted: Value,
    is_port_down: bool,
) -> Value {
    // The version cache is keyed by the editor's epoch, so the replacement is checked afresh.
    shared_state.lifecycle.peer_replaced();
    if is_port_down {
        shared_state
            .lifecycle
            .extend_self_restart(Duration::from_secs(
                current_config.http_startup_timeout_seconds,
            ));
    }
    if let Err(launch_error) = shared_state.lifecycle.ensure_editor().await {
        return unconfirmed_failure(
            EXECUTION_FAILED_CODE,
            &format!(
                "RestartEditor (AttemptId {}) was accepted, but the replacement editor could not \
                    be confirmed: {}",
                attempt.attempt_id, launch_error.message
            ),
        );
    }
    shared_state.lifecycle.cancel_self_restart();
    let epoch = shared_state
        .lifecycle
        .status()
        .await
        .map_or(0, |lifecycle_status| lifecycle_status.editor_epoch());
    if let Some(refusal) = ensure_version_checked(shared_state, current_config, epoch).await {
        return refusal;
    }
    let mut result = accepted;
    if let Some(parts) = result.get_mut(CONTENT_KEY).and_then(Value::as_array_mut) {
        parts.push(json!({"type": "text", "text": format!(
            "RestartEditor: the editor restarted. The replacement editor answering on port {} was \
                identified as this project's editor and is now the one this bridge talks to.",
            current_config.http_port
        )}));
    }
    result
}

/// Follow an accepted `RestartEditor` until its outcome is known: the replacement editor
/// answers, the editor declines, or the wait runs out.
async fn await_restart_outcome(
    shared_state: &Shared,
    http_client: &HttpClient,
    current_config: &Config,
    attempt: &AcceptedRestart,
    accepted_answer: AcceptedAnswer<'_>,
) -> Value {
    let mut stage = StageOne::new(Instant::now(), attempt.close_deadline);
    loop {
        if !editor_probe(current_config)
            .observe()
            .await
            .is_port_listening
        {
            return adopt_restart_successor(
                shared_state,
                current_config,
                attempt,
                accepted_answer.result,
                true,
            )
            .await;
        }
        let restart_query = query_restart_status(
            shared_state,
            http_client,
            current_config,
            &attempt.attempt_id,
        )
        .await;
        let Some(lifecycle_status) = restart_query.status_for(attempt) else {
            // The editor cannot be asked: the accepted answer is all there is.
            return accepted_answer.result;
        };
        let now = Instant::now();
        match stage.step(now, &lifecycle_status) {
            StageOneStep::PortGoesDown => {
                return adopt_restart_successor(
                    shared_state,
                    current_config,
                    attempt,
                    accepted_answer.result,
                    false,
                )
                .await;
            }
            StageOneStep::Unconfirmed => {
                shared_state.lifecycle.cancel_self_restart();
                return unconfirmed_failure(
                    EXECUTION_FAILED_CODE,
                    &format!(
                        "RestartEditor (AttemptId {}) was accepted, but the editor no longer knows \
                            the attempt, so its outcome could not be confirmed.",
                        attempt.attempt_id
                    ),
                );
            }
            StageOneStep::Declined => {
                shared_state.lifecycle.cancel_self_restart();
                return restart_declined_result(attempt, &restart_query, &accepted_answer);
            }
            StageOneStep::TimedOut => {
                return timeout_failure(
                    WorkAfterTimeout::StillRunning,
                    &unconfirmed_outcome_text(&format!(
                        "RestartEditor (AttemptId {}) was accepted, but the editor had not \
                            finished closing when this bridge stopped waiting. Query {} with that \
                            AttemptId for the attempt's state.",
                        attempt.attempt_id, GET_RESTART_STATUS_COMMAND
                    )),
                );
            }
            StageOneStep::Continue => {
                if restart_query.kind == QueryKind::Report {
                    // An editor that answers is still closing: keep the expectation alive.
                    shared_state
                        .lifecycle
                        .extend_self_restart(stage.deadline().saturating_duration_since(now));
                }
            }
        }
        tokio::time::sleep(STATUS_POLL_INTERVAL).await;
    }
}

/// Turn the editor's answer into the tool result.
async fn finish(http_client: &HttpClient, current_config: &Config, reply: Value) -> Value {
    if let Some(error) = reply.get("error") {
        return jsonrpc_error_failure(error);
    }
    let inlined = apply_policy(reply, http_client, current_config).await;
    editor_reply_to_result(&inlined)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load::load_config;
    use crate::config::pinned::StartupSettings;
    use crate::http::test_server::{serve, serve_routes, Reply, Script};
    use crate::lifecycle::actor::LifecycleActor;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicUsize;

    fn default_config() -> Config {
        load_config(Path::new("no-such-config-file.json"), &|_: &str| None)
            .unwrap()
            .config
    }

    #[test]
    fn the_callers_session_id_is_replaced_by_the_bridges() {
        let mut arguments = json!({"CommandName": "X", "SessionId": "caller"});
        let injection = inject_sticky_session_id(NAME, &mut arguments, "MCP-bridge");
        assert_eq!(injection, SessionInjection::CallerSessionReplaced);
        assert_eq!(arguments["SessionId"], "MCP-bridge");
        assert_eq!(arguments["CommandName"], "X");
    }

    #[test]
    fn every_letter_case_spelling_of_the_session_id_is_replaced() {
        let mut arguments = json!({
            "CommandName": "X",
            "sessionId": "lower-case-caller",
            "SESSIONID": "upper-case-caller",
            "SessionId": "exact-caller",
        });
        let injection = inject_sticky_session_id(NAME, &mut arguments, "MCP-bridge");
        assert_eq!(injection, SessionInjection::CallerSessionReplaced);
        let fields = arguments.as_object().expect("the arguments stay an object");
        let session_keys: Vec<&String> = fields
            .keys()
            .filter(|key| key.eq_ignore_ascii_case(SESSION_ID_KEY))
            .collect();
        assert_eq!(session_keys, vec![SESSION_ID_KEY]);
        assert_eq!(arguments["SessionId"], "MCP-bridge");
    }

    #[test]
    fn the_command_name_is_read_and_compared_without_regard_to_letter_case() {
        let arguments = json!({"commandname": "uaip.editor.workspace.SHUTDOWNEDITOR"});
        let command_name = command_name_of(NAME, &arguments);
        assert_eq!(command_name, "uaip.editor.workspace.SHUTDOWNEDITOR");
        assert!(is_same_command(&command_name, SHUTDOWN_EDITOR_COMMAND));
        assert!(!is_same_command(&command_name, RESTART_EDITOR_COMMAND));
    }

    #[test]
    fn a_missing_or_empty_session_id_is_filled_in_silently() {
        let mut missing = json!({"CommandName": "X"});
        assert_eq!(
            inject_sticky_session_id(NAME, &mut missing, "MCP-bridge"),
            SessionInjection::BridgeSessionFilledIn
        );
        assert_eq!(missing["SessionId"], "MCP-bridge");

        let mut empty = json!({"SessionId": ""});
        assert_eq!(
            inject_sticky_session_id(NAME, &mut empty, "MCP-bridge"),
            SessionInjection::BridgeSessionFilledIn
        );
        assert_eq!(empty["SessionId"], "MCP-bridge");
    }

    #[test]
    fn arguments_that_are_not_an_object_are_left_alone() {
        let mut arguments = json!("text");
        assert_eq!(
            inject_sticky_session_id(NAME, &mut arguments, "MCP-bridge"),
            SessionInjection::NotInjected
        );
        assert_eq!(arguments, json!("text"));
    }

    #[test]
    fn the_default_timeout_is_the_command_timeout() {
        let current_config = default_config();
        assert_eq!(
            timeout_of(&current_config, &json!({})),
            Duration::from_secs(current_config.command_timeout_seconds)
        );
    }

    #[test]
    fn a_longer_requested_window_adds_a_margin() {
        let current_config = default_config();
        assert_eq!(
            timeout_of(&current_config, &json!({"TimeoutSeconds": 1000})),
            Duration::from_secs(1060)
        );
    }

    #[test]
    fn a_window_the_editor_would_refuse_is_ignored() {
        assert_eq!(
            requested_timeout_seconds(&json!({"TimeoutSeconds": 0})),
            None
        );
        assert_eq!(
            requested_timeout_seconds(&json!({"TimeoutSeconds": 5000})),
            None
        );
        assert_eq!(
            requested_timeout_seconds(&json!({"TimeoutSeconds": true})),
            None
        );
        assert_eq!(
            requested_timeout_seconds(&json!({"TimeoutSeconds": "9"})),
            None
        );
        assert_eq!(
            requested_timeout_seconds(&json!({"TimeoutSeconds": 30})),
            Some(30.0)
        );
    }

    #[test]
    fn a_declined_restart_passes_the_editors_reasons_through() {
        use crate::lifecycle::restart_wait::read_restart_query;
        let accepted = json!({"Success": true, "Artifacts": [{"Id": "x"}],
            "Result": {"AttemptId": "a1", "ProcessId": 1}});
        let inlined = json!({"result": {"InlinedArtifacts": [{"Id": "x"}]}});
        let attempt = read_accepted_restart(&accepted).unwrap();
        let restart_query = read_restart_query(Some(&json!({"Success": true, "Result": {
            "State": "Declined", "DeclineReason": "Busy",
            "Remedy": "Save first, then call RestartEditor again.",
            "OutcomeErrorMessage": "The editor did not restart: busy.",
            "OutcomeErrorCode": "RestartDeclined"}})));
        let accepted_answer = AcceptedAnswer {
            result: Value::Null,
            inlined: &inlined,
            payload: &accepted,
        };
        let reply = restart_declined_result(&attempt, &restart_query, &accepted_answer);
        assert_eq!(reply["isError"], json!(true));
        assert!(reply.get("InlinedArtifacts").is_none());
        let text = reply["content"][0]["text"].as_str().unwrap();
        let envelope: Value = serde_json::from_str(text).unwrap();
        assert_eq!(
            envelope["InlinedArtifacts"],
            inlined["result"]["InlinedArtifacts"]
        );
        assert_eq!(envelope["Success"], json!(false));
        assert_eq!(envelope["ErrorCode"], json!("RestartDeclined"));
        assert_eq!(
            envelope["ErrorMessage"],
            json!("The editor did not restart: busy. Save first, then call RestartEditor again.")
        );
        assert_eq!(
            envelope["Result"]["SuggestedCommands"],
            json!(["UAIP.Editor.Workspace.RestartEditor"])
        );
        assert!(envelope.get("SuggestedCommands").is_none());
        assert_eq!(envelope["Artifacts"], json!([{"Id": "x"}]));
        assert_eq!(envelope["Result"]["DeclineReason"], json!("Busy"));
        assert!(envelope["Result"].get("Remedy").is_none());
        assert!(envelope["Result"].get("DeclineDetail").is_none());
        assert_eq!(envelope["Result"]["AttemptId"], json!("a1"));
        assert_eq!(envelope["Result"]["State"], json!("Declined"));
        assert_eq!(envelope["Result"]["AcceptedResponse"], accepted);
    }

    #[test]
    fn only_execute_names_a_command() {
        let arguments = json!({"CommandName": "A.B"});
        assert_eq!(command_name_of("uaip_execute", &arguments), "A.B");
        assert_eq!(command_name_of("uaip_describe_command", &arguments), "");
    }

    #[test]
    fn a_modal_dialog_refusal_needs_every_part() {
        let refusal = json!({
            "Success": false,
            "ErrorCode": "NotAllowed",
            "Result": {"ModalDialogBlocking": true},
        });
        assert!(is_modal_dialog_refusal(Some(&refusal)));
        assert!(!is_modal_dialog_refusal(None));
        let policy = json!({
            "Success": false,
            "ErrorCode": "PolicyViolation",
            "Result": {"ModalDialogBlocking": true},
        });
        assert!(!is_modal_dialog_refusal(Some(&policy)));
        let unmarked = json!({"Success": false, "ErrorCode": "NotAllowed", "Result": {}});
        assert!(!is_modal_dialog_refusal(Some(&unmarked)));
        let succeeded = json!({
            "Success": true,
            "ErrorCode": "NotAllowed",
            "Result": {"ModalDialogBlocking": true},
        });
        assert!(!is_modal_dialog_refusal(Some(&succeeded)));
    }

    #[test]
    fn the_port_release_texts_name_the_port_and_the_wait() {
        assert!(shutdown_port_still_bound_text(8123).contains("port 8123 was still bound 30s"));
        assert!(
            shutdown_port_still_bound_dialog_text(8123).contains("port 8123 was still bound 30s")
        );
    }

    /// A shared state whose configuration points at `port`, and that configuration.
    fn shared_on(port: u16) -> (Shared, Config) {
        let mut current_config = default_config();
        current_config.http_port = port;
        let (_actor, lifecycle) = LifecycleActor::new(current_config.clone());
        let startup = StartupSettings::capture(Some(&current_config), &|_: &str| None);
        let shared_state = Shared::new(
            lifecycle,
            current_config.clone(),
            None,
            startup,
            PathBuf::new(),
        );
        (shared_state, current_config)
    }

    /// Run one version check for launch generation 1 and return its refusal.
    fn run_version_check(shared_state: &Shared, current_config: &Config) -> Option<Value> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(ensure_version_checked(shared_state, current_config, 1))
    }

    /// The failure envelope inside a refusal.
    fn refusal_envelope(refusal: &Option<Value>) -> Value {
        serde_json::from_str(&refusal_text(refusal)).unwrap()
    }

    fn refusal_text(refusal: &Option<Value>) -> String {
        refusal.as_ref().expect("the check refused the call")["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn a_401_during_the_version_check_is_not_cached_as_a_verdict() {
        let port = serve(Script::Respond {
            status: 401,
            body: "{}",
        });
        let (shared_state, current_config) = shared_on(port);

        let first = run_version_check(&shared_state, &current_config);
        let text = refusal_text(&first);
        assert!(text.contains("401 Unauthorized"));
        assert!(text.contains("role_name"));
        assert!(!text.contains("will retry"));
        assert_eq!(refusal_envelope(&first)["ErrorCode"], "Unauthenticated");
        assert_eq!(
            lock(&shared_state.version_cache).verdict(1),
            VersionVerdict::Unchecked
        );

        // Nothing was cached, so the next call asks the editor again and gets the same answer.
        let second = run_version_check(&shared_state, &current_config);
        assert!(refusal_text(&second).contains("401 Unauthorized"));
        assert_eq!(
            lock(&shared_state.version_cache).verdict(1),
            VersionVerdict::Unchecked
        );
    }

    /// Forward `command_name` to an attached editor that stopped answering, against a server
    /// that counts every request it receives. Returns the tool result and that count.
    fn forward_to_unresponsive_attached_editor(command_name: &str) -> (Value, usize) {
        let request_count = Arc::new(AtomicUsize::new(0));
        let counted_requests = Arc::clone(&request_count);
        let port = serve_routes(Arc::new(move |_| {
            counted_requests.fetch_add(1, Ordering::SeqCst);
            Reply {
                status: 200,
                content_type: "application/json".to_owned(),
                body: b"{}".to_vec(),
                has_content_length: true,
            }
        }));
        let mut current_config = default_config();
        current_config.http_port = port;
        let (mut lifecycle_actor, lifecycle) = LifecycleActor::new(current_config.clone());
        lifecycle_actor.hold_as_unresponsive_attached_editor();
        let startup = StartupSettings::capture(Some(&current_config), &|_: &str| None);
        let shared_state = Arc::new(Shared::new(
            lifecycle,
            current_config,
            None,
            startup,
            PathBuf::new(),
        ));
        let (outbox, _inbox) = tokio::sync::mpsc::unbounded_channel();
        let tool_call = ToolCall {
            name: NAME.to_owned(),
            arguments: json!({"CommandName": command_name}),
            progress_token: None,
            outbox,
        };

        let local_set = tokio::task::LocalSet::new();
        let tool_result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(local_set.run_until(async {
                lifecycle_actor.spawn_local();
                forward(&shared_state, tool_call, Duration::from_secs(5)).await
            }));
        (tool_result, request_count.load(Ordering::SeqCst))
    }

    #[test]
    fn restart_editor_is_not_forwarded_to_an_unresponsive_editor() {
        let (tool_result, request_count) =
            forward_to_unresponsive_attached_editor(RESTART_EDITOR_COMMAND);

        assert_eq!(request_count, 0);
        // The editor was not launched by this bridge, so no process is touched either.
        let text = tool_result["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("did not launch it"));
    }

    #[test]
    fn shutdown_editor_is_not_forwarded_to_an_unresponsive_editor() {
        let (tool_result, request_count) =
            forward_to_unresponsive_attached_editor(SHUTDOWN_EDITOR_COMMAND);

        assert_eq!(request_count, 0);
        // The editor was not launched by this bridge, so no process is touched either.
        let text = tool_result["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("did not launch it"));
    }

    #[test]
    fn the_version_check_rate_limit_holds() {
        // The editor answers a busy HealthCheck with a JSON-RPC rate limit error.
        let port = serve(Script::Respond {
            status: 200,
            body: concat!(
                r#"{"jsonrpc":"2.0","id":0,"#,
                r#""error":{"code":-32000,"message":"rate limit exceeded"}}"#
            ),
        });
        let (shared_state, current_config) = shared_on(port);

        let refusal = run_version_check(&shared_state, &current_config);

        let text = refusal_text(&refusal);
        assert!(text.contains(
            "UAIP version check failed (will retry): HealthCheck JSON-RPC error: rate limit \
                exceeded"
        ));
        assert!(!text.contains("401"));
        assert_eq!(
            refusal_envelope(&refusal)["ErrorCode"],
            "PreconditionFailed"
        );
        assert_eq!(
            lock(&shared_state.version_cache).verdict(1),
            VersionVerdict::Unchecked
        );
    }
}
