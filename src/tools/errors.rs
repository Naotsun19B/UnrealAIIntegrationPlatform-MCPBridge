//! Classifying a failed forward to the editor, wording what the caller is told, and mapping
//! each failure to its `ErrorCode` envelope.
//!
//! The wording follows the 1.3.x bridge. A failure that may have reached the editor is never
//! re-sent: the command may still be running there.

use serde_json::{json, Map, Value};

use crate::config::compat::{bridge_version, CompatibilityError};
use crate::http::client::{HttpError, RequestPhase, STATUS_UNAUTHORIZED};
use crate::lifecycle::launch::{LaunchError, LaunchErrorKind, LaunchRefusalReason};
use crate::log;
use crate::platform::LaunchRefusalKind;
use crate::tools::envelope::{
    bridge_failure_with, bridge_failure_with_result, INTERNAL_ERROR_CODE, RESULT_KEY,
};

/// A wait ran out.
pub(crate) const TIMEOUT_CODE: &str = "Timeout";

/// The bridge is busy with something that a short wait resolves.
pub(crate) const TOO_MANY_REQUESTS_CODE: &str = "TooManyRequests";

/// The state of the bridge or the editor does not allow the request.
pub(crate) const NOT_ALLOWED_CODE: &str = "NotAllowed";

/// A safety check refused the request.
pub(crate) const POLICY_VIOLATION_CODE: &str = "PolicyViolation";

/// The editor refused the bridge's credentials.
pub(crate) const UNAUTHENTICATED_CODE: &str = "Unauthenticated";

/// A condition the request needs is not met (no editor, an unsupported version).
pub(crate) const PRECONDITION_FAILED_CODE: &str = "PreconditionFailed";

/// The request ran into a failure whose outcome is not known.
pub(crate) const EXECUTION_FAILED_CODE: &str = "ExecutionFailed";

/// The settings of the bridge are not usable.
pub(crate) const CONFIG_VALIDATION_ERROR_CODE: &str = "ConfigValidationError";

/// Something other than this project's editor holds the editor port.
pub(crate) const PORT_OCCUPIED_CODE: &str = "PortOccupied";

/// The arguments of the request are wrong.
pub(crate) const INVALID_PARAMS_CODE: &str = "InvalidParams";

/// The JSON-RPC code of an invalid-params error.
const JSONRPC_INVALID_PARAMS: i64 = -32602;

/// Text of a JSON-RPC error that reports a rate limit.
const RATE_LIMIT_MARKER: &str = "rate limit";

/// The HTTP status of a request the editor refuses because it does not come from localhost.
const STATUS_FORBIDDEN: u16 = 403;

/// Key of what remains of the work after a timeout, in a failure's `Result`.
pub(crate) const WORK_AFTER_TIMEOUT_KEY: &str = "WorkAfterTimeout";

/// Key of the reason a request was declined, in a failure's `Result`.
pub(crate) const DECLINE_REASON_KEY: &str = "DeclineReason";

/// Key that tells the caller whether the bridge restarted the editor, in a failure's `Result`.
pub(crate) const EDITOR_RESTARTED_KEY: &str = "EditorRestarted";

/// Key of the editor state, in a failure's `Result`.
const EDITOR_STATE_KEY: &str = "EditorState";

/// Key of the next step the caller should take.
const RECOMMENDED_ACTION_KEY: &str = "RecommendedAction";

/// What to do when the editor's UAIP is older than this bridge supports.
const UPGRADE_UAIP_ACTION: &str = "CHECK VERSIONS: upgrade the UAIP plugin and restart the \
    editor; this bridge does not need a restart. For UAIP 1.x, use the Python MCP bridge \
    instead, whose last release is v1.3.1.";

/// What to do when this bridge is older than the editor's UAIP accepts.
const UPDATE_BRIDGE_ACTION: &str = "CHECK VERSIONS: update this MCP bridge to a version that \
    supports the installed UAIP, then reconnect the MCP server.";

/// What to do when the compatibility manifest inside this executable is damaged.
const REINSTALL_BRIDGE_ACTION: &str = "CHECK BRIDGE: reinstall the MCP bridge from the official \
    release, then reconnect the MCP server.";

/// The next step after a request that never reached the editor.
const RETRY_NOT_STARTED_ACTION: &str = "RETRY: the request was not sent to the editor, so it can \
    be sent again once the editor is available.";

/// The next step after a request whose outcome is unknown.
const CHECK_OUTCOME_ACTION: &str =
    "CHECK uaip_get_editor_status: the command may still be running \
    in the editor. Do not send it again before its effect has been checked.";

/// The next step after the editor restarted while a request was running.
const RETRY_AFTER_RESTART_ACTION: &str = "RETRY: the editor was restarted and the request was not \
    sent again. Check whether its effect is already in place, then send it once more if it is not.";

/// The next step after the editor could not be brought back while a request was running.
const CHECK_RESTART_ACTION: &str = "CHECK uaip_get_editor_status: the editor went away while the \
    request ran and was not brought back. Wait for the editor, then retry.";

/// The next step after an editor this bridge does not restart ended while a request was running.
const RETRY_AFTER_EDITOR_ENDED_ACTION: &str = "CHECK the project: the editor ended while the \
    request ran, so the request may have been applied in part. Once an editor is running, check \
    whether its effect is in place before sending it again.";

/// Appended to every failure after which the command's outcome is not known.
pub(crate) const UNCONFIRMED_OUTCOME_ADVISORY: &str = "This command may still be running in the \
    editor. Check the state with uaip_get_editor_status before re-sending it, and expect any \
    artifacts it produces to appear later.";

/// What to do after a request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RetryDecision {
    /// Tell the lifecycle about the failure and send the request once more.
    RestartAndRetry,
    /// Report the failure; the request may have run, so it is not sent again.
    FailNoRestart,
}

/// Decide what a transport failure means. Only a connection that never got through is tried
/// again; a connection lost after the request was sent is not, because the editor may already
/// have run the command.
pub(crate) fn classify_transport_error(http_error: &HttpError) -> RetryDecision {
    match http_error {
        HttpError::Connect { .. } => RetryDecision::RestartAndRetry,
        _ => RetryDecision::FailNoRestart,
    }
}

/// Whether a transport failure of the `ShutdownEditor` request is the editor's HTTP server
/// going away with the process, which counts as the shutdown having happened. A timeout is
/// not: the editor accepted the request and has not finished with it.
pub(crate) fn is_shutdown_connection_drop(http_error: &HttpError) -> bool {
    matches!(
        http_error,
        HttpError::Connect { .. } | HttpError::Disconnected { .. }
    )
}

/// Whether a JSON-RPC `error` object reports the editor's own execution timeout.
pub(crate) fn is_execution_timeout_error(rpc_error: &Value) -> bool {
    rpc_error
        .get("message")
        .and_then(Value::as_str)
        .is_some_and(|message| message.to_lowercase().contains("execution timeout"))
}

/// The text for a connection lost because the editor went away. It leaves out the guess that
/// the editor is still up, which [`describe_lost_answer`] makes.
fn describe_editor_gone(http_error: &HttpError) -> String {
    format!(
        "The connection to the editor was lost before the answer arrived, and the command may \
            have been applied in part: {http_error}"
    )
}

/// The text for a failure after which the command's outcome is unknown.
pub(crate) fn describe_lost_answer(http_error: &HttpError) -> String {
    match http_error {
        HttpError::TimedOut { .. } => {
            format!("The editor did not answer within the request timeout: {http_error}")
        }
        _ => format!(
            "The connection to the editor was lost while its answer was being read: {http_error} \
                The command reached the editor and ran; it is the answer that was lost, and the \
                editor is most likely still up. An answer too large for the editor's HTTP server \
                to finish writing fails exactly this way, so returning less of it \u{2014} fewer \
                sections per command, fewer steps per scenario \u{2014} is what stops it recurring."
        ),
    }
}

/// A lost answer followed by the advisory about the unknown outcome.
pub(crate) fn unconfirmed_outcome_text(detail: &str) -> String {
    format!("{detail} {UNCONFIRMED_OUTCOME_ADVISORY}")
}

/// The text for a connection error on the one re-send that follows a first connection error.
pub(crate) fn describe_connection_error_on_retry(
    http_error: &HttpError,
    was_editor_restarted: bool,
) -> String {
    if was_editor_restarted {
        return format!("Connection error after restart: {http_error}");
    }
    format!(
        "Connection error again when the request was re-sent, without a restart: {http_error} The \
            editor was not restarted after the first connection error, because this bridge did not \
            find it gone; the request was sent to it once more and failed the same way. Retry the \
            request; if the editor no longer answers, restart it explicitly."
    )
}

/// Whether the launch error is a refusal (nothing was attempted) rather than a launch that
/// was tried and failed.
pub(crate) fn is_launch_refusal(launch_error: &LaunchError) -> bool {
    matches!(
        launch_error.kind,
        LaunchErrorKind::Configuration
            | LaunchErrorKind::GuestMode
            | LaunchErrorKind::ProjectLockedByAnotherBridge
            | LaunchErrorKind::PreviousLaunchStillRunning
            | LaunchErrorKind::RecordUnwritable
            | LaunchErrorKind::UnresponsiveEditor
            | LaunchErrorKind::ReloadInProgress
            | LaunchErrorKind::RestartRateLimited
            | LaunchErrorKind::PortRefused
    )
}

/// The text for a failed `ensure_editor`: a refusal as is, an attempted launch that failed
/// with a prefix.
pub(crate) fn launch_failure_text(launch_error: &LaunchError) -> String {
    if is_launch_refusal(launch_error) {
        launch_error.message.clone()
    } else {
        format!("Failed to start editor: {}", launch_error.message)
    }
}

/// A failure with only a code and a message.
pub(crate) fn plain_failure(error_code: &str, message: &str) -> Value {
    bridge_failure_with(error_code, message, Map::new())
}

/// The failure of a request that arrived while a reload replaces the configuration.
pub(crate) fn reload_in_progress_failure() -> Value {
    plain_failure(
        TOO_MANY_REQUESTS_CODE,
        "uaip_reload_config is in progress; nothing was done. \
         Send this request again once it has finished.",
    )
}

/// What remains of a command's work after a wait ran out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkAfterTimeout {
    /// The request reached the editor, which may still be running it.
    StillRunning,

    /// The request was not sent to the editor.
    NotStarted,
}

impl WorkAfterTimeout {
    /// The value the `WorkAfterTimeout` key carries.
    fn as_str(self) -> &'static str {
        match self {
            WorkAfterTimeout::StillRunning => "StillRunning",
            WorkAfterTimeout::NotStarted => "NotStarted",
        }
    }
}

/// Whether the bridge restarted the editor while a request was running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RestartAcrossRequest {
    /// No restart is involved: the editor is still up, or the bridge does not restart it (an
    /// attached editor), so no mark is added.
    NotApplicable,

    /// An editor this bridge did not launch ended. The bridge does not restart it, so no mark
    /// is added.
    EditorEnded,

    /// The editor went away and was started again; the request was not sent again.
    Restarted,

    /// The editor went away and could not be brought back. `state` is the bridge's state name.
    NotRestarted {
        /// The state the bridge reports for the editor.
        state: String,
    },
}

/// A wait ran out: `Timeout` with the remaining-work mark. `StillRunning` is never re-sent.
pub(crate) fn timeout_failure(work_after_timeout: WorkAfterTimeout, message: &str) -> Value {
    let mut result = Map::new();
    result.insert(
        WORK_AFTER_TIMEOUT_KEY.to_owned(),
        json!(work_after_timeout.as_str()),
    );
    let mut extra = Map::new();
    extra.insert(RESULT_KEY.to_owned(), Value::Object(result));
    extra.insert(
        RECOMMENDED_ACTION_KEY.to_owned(),
        json!(match work_after_timeout {
            WorkAfterTimeout::StillRunning => CHECK_OUTCOME_ACTION,
            WorkAfterTimeout::NotStarted => RETRY_NOT_STARTED_ACTION,
        }),
    );
    bridge_failure_with(TIMEOUT_CODE, message, extra)
}

/// What to do when the editor lifecycle of this bridge stopped working, which only a new bridge
/// process recovers from.
pub(crate) fn lifecycle_stopped_action() -> String {
    format!(
        "CHECK BRIDGE LOG: the editor lifecycle of this bridge stopped working. The cause is in \
         {}. Reconnect the MCP server (or restart the AI tool) to start the bridge again.",
        log::location()
    )
}

/// The failure of a request that needs the editor lifecycle while it is not working.
pub(crate) fn lifecycle_stopped_failure(message: &str) -> Value {
    let mut extra = Map::new();
    extra.insert(
        RECOMMENDED_ACTION_KEY.to_owned(),
        json!(lifecycle_stopped_action()),
    );
    bridge_failure_with(INTERNAL_ERROR_CODE, message, extra)
}

/// The editor cannot be reached and nothing was sent, so the request may be sent again.
pub(crate) fn editor_unreachable_failure(message: &str) -> Value {
    let mut extra = Map::new();
    extra.insert(
        RECOMMENDED_ACTION_KEY.to_owned(),
        json!(RETRY_NOT_STARTED_ACTION),
    );
    bridge_failure_with(PRECONDITION_FAILED_CODE, message, extra)
}

/// A failure after which the outcome of the command is unknown, with the advisory appended.
pub(crate) fn unconfirmed_failure(error_code: &str, detail: &str) -> Value {
    let mut extra = Map::new();
    extra.insert(
        RECOMMENDED_ACTION_KEY.to_owned(),
        json!(CHECK_OUTCOME_ACTION),
    );
    bridge_failure_with(error_code, &unconfirmed_outcome_text(detail), extra)
}

/// The failure for a transport error of a request that was sent (or that never connected on
/// the re-send). A lost answer is `ExecutionFailed` with the restart mark when one applies; a
/// timeout is `Timeout` with the remaining-work mark.
pub(crate) fn transport_failure(http_error: &HttpError, restart: &RestartAcrossRequest) -> Value {
    match http_error {
        HttpError::TimedOut {
            phase: RequestPhase::BeforeSend,
        } => timeout_failure(
            WorkAfterTimeout::NotStarted,
            &format!("The editor did not accept the connection in time: {http_error}"),
        ),
        HttpError::TimedOut { .. } => timeout_failure(
            WorkAfterTimeout::StillRunning,
            &unconfirmed_outcome_text(&describe_lost_answer(http_error)),
        ),
        HttpError::Connect { .. } => {
            editor_unreachable_failure(&format!("Connection error: {http_error}"))
        }
        HttpError::Status { status, .. } => status_failure(*status, http_error),
        _ => lost_answer_failure(http_error, restart),
    }
}

/// The failure for a connection lost after the request was sent.
fn lost_answer_failure(http_error: &HttpError, restart: &RestartAcrossRequest) -> Value {
    let gone_detail = describe_editor_gone(http_error);
    let mut extra = Map::new();
    match restart {
        RestartAcrossRequest::NotApplicable => {
            extra.insert(
                RECOMMENDED_ACTION_KEY.to_owned(),
                json!(CHECK_OUTCOME_ACTION),
            );
            bridge_failure_with(
                EXECUTION_FAILED_CODE,
                &unconfirmed_outcome_text(&describe_lost_answer(http_error)),
                extra,
            )
        }
        RestartAcrossRequest::EditorEnded => {
            extra.insert(
                RECOMMENDED_ACTION_KEY.to_owned(),
                json!(RETRY_AFTER_EDITOR_ENDED_ACTION),
            );
            bridge_failure_with(
                EXECUTION_FAILED_CODE,
                &format!(
                    "The editor ended while the request was running. This bridge did not launch \
                    that editor, so it did not restart it, and the request was not sent again. \
                    {gone_detail}"
                ),
                extra,
            )
        }
        RestartAcrossRequest::Restarted => {
            extra.insert(
                RECOMMENDED_ACTION_KEY.to_owned(),
                json!(RETRY_AFTER_RESTART_ACTION),
            );
            let mut result = Map::new();
            result.insert(EDITOR_RESTARTED_KEY.to_owned(), Value::Bool(true));
            extra.insert(RESULT_KEY.to_owned(), Value::Object(result));
            bridge_failure_with(
                EXECUTION_FAILED_CODE,
                &format!(
                    "The editor went away while the request was running and was restarted by \
                    this bridge. The request was not sent again. {gone_detail}"
                ),
                extra,
            )
        }
        RestartAcrossRequest::NotRestarted { state } => {
            extra.insert(
                RECOMMENDED_ACTION_KEY.to_owned(),
                json!(CHECK_RESTART_ACTION),
            );
            let mut result = Map::new();
            result.insert(EDITOR_RESTARTED_KEY.to_owned(), Value::Bool(false));
            result.insert(EDITOR_STATE_KEY.to_owned(), json!(state));
            extra.insert(RESULT_KEY.to_owned(), Value::Object(result));
            bridge_failure_with(
                EXECUTION_FAILED_CODE,
                &format!(
                    "The editor went away while the request was running and could not be \
                    brought back. The request was not sent again. {gone_detail}"
                ),
                extra,
            )
        }
    }
}

/// The failure for an HTTP status the editor answered with: 401 is `Unauthenticated`, 403 is
/// `NotAllowed`, the editor's own timeout statuses are `Timeout` with the work still running,
/// and any other status is an internal failure.
pub(crate) fn status_failure(status: u16, http_error: &HttpError) -> Value {
    match status {
        STATUS_UNAUTHORIZED => bridge_failure_with(
            UNAUTHENTICATED_CODE,
            &format!("The editor refused the request's credentials: {http_error}"),
            Map::new(),
        ),
        STATUS_FORBIDDEN => bridge_failure_with(
            NOT_ALLOWED_CODE,
            &format!("The editor refused the request: {http_error}"),
            Map::new(),
        ),
        crate::http::client::STATUS_REQUEST_TIMEOUT
        | crate::http::client::STATUS_GATEWAY_TIMEOUT => timeout_failure(
            WorkAfterTimeout::StillRunning,
            &unconfirmed_outcome_text(&format!("The editor timed out: {http_error}.")),
        ),
        _ => bridge_failure_with(
            INTERNAL_ERROR_CODE,
            &format!("Internal proxy error: {http_error}"),
            Map::new(),
        ),
    }
}

/// The failure for a failed `ensure_editor`.
pub(crate) fn launch_error_failure(launch_error: &LaunchError) -> Value {
    let message = launch_failure_text(launch_error);
    match launch_error.kind {
        LaunchErrorKind::Configuration => match launch_error.refusal {
            Some(LaunchRefusalReason::Check(LaunchRefusalKind::BatchArgument)) => {
                policy_violation(&message, "CmdMetacharacter")
            }
            Some(LaunchRefusalReason::Check(LaunchRefusalKind::ScriptChanged)) => {
                policy_violation(&message, "ScriptChanged")
            }
            Some(LaunchRefusalReason::Check(LaunchRefusalKind::ScriptUnheld)) => {
                policy_violation(&message, "ScriptUnheld")
            }
            _ => bridge_failure_with(CONFIG_VALIDATION_ERROR_CODE, &message, Map::new()),
        },
        LaunchErrorKind::GuestMode => bridge_failure_with(NOT_ALLOWED_CODE, &message, Map::new()),
        LaunchErrorKind::ProjectLockedByAnotherBridge
        | LaunchErrorKind::PreviousLaunchStillRunning
        | LaunchErrorKind::ReloadInProgress
        | LaunchErrorKind::RestartRateLimited => {
            bridge_failure_with(TOO_MANY_REQUESTS_CODE, &message, Map::new())
        }
        LaunchErrorKind::PortRefused => {
            bridge_failure_with(PORT_OCCUPIED_CODE, &message, Map::new())
        }
        LaunchErrorKind::StartupTimeout => timeout_failure(WorkAfterTimeout::NotStarted, &message),
        LaunchErrorKind::Internal => lifecycle_stopped_failure(&launch_error.message),
        _ => editor_unreachable_failure(&message),
    }
}

/// A `PolicyViolation` that names the check that refused in `Result.DeclineReason`.
fn policy_violation(message: &str, decline_reason: &str) -> Value {
    let mut result = Map::new();
    result.insert(DECLINE_REASON_KEY.to_owned(), json!(decline_reason));
    bridge_failure_with_result(POLICY_VIOLATION_CODE, message, result)
}

/// The failure for a version check that found the editor or the bridge unsupported.
pub(crate) fn version_failure(compatibility_error: &CompatibilityError) -> Value {
    let decline_reason = match compatibility_error {
        CompatibilityError::BridgeBelowMinimum { .. } => "BridgeVersionUnsupported",
        _ => "UaipVersionUnsupported",
    };
    let recommended_action = match compatibility_error {
        CompatibilityError::UaipMajorTooNew { .. }
        | CompatibilityError::BridgeBelowMinimum { .. } => UPDATE_BRIDGE_ACTION,
        CompatibilityError::ManifestBroken => REINSTALL_BRIDGE_ACTION,
        CompatibilityError::UaipBelowMinimum { .. }
        | CompatibilityError::EmptyVersion { .. }
        | CompatibilityError::UnparseableVersion { .. } => UPGRADE_UAIP_ACTION,
    };
    let mut result = Map::new();
    result.insert(DECLINE_REASON_KEY.to_owned(), json!(decline_reason));
    let mut extra = Map::new();
    extra.insert(RESULT_KEY.to_owned(), Value::Object(result));
    extra.insert(RECOMMENDED_ACTION_KEY.to_owned(), json!(recommended_action));
    bridge_failure_with(
        PRECONDITION_FAILED_CODE,
        &format!(
            "UAIP version incompatible with this MCP Bridge (version {}): {compatibility_error}",
            bridge_version()
        ),
        extra,
    )
}

/// `Error <code>: <message>` for a JSON-RPC error object.
pub(crate) fn jsonrpc_error_text(error: &Value) -> String {
    let code = match error.get("code") {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => "None".to_owned(),
    };
    let message = match error.get("message") {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => "None".to_owned(),
    };
    format!("Error {code}: {message}")
}

/// The failure envelope for a JSON-RPC `error` the editor answered with: the editor's own
/// execution timeout is `Timeout` with the work still running, an invalid-params error keeps
/// that meaning, a rate limit is `TooManyRequests`, and anything else is internal.
pub(crate) fn jsonrpc_error_failure(error: &Value) -> Value {
    let text = jsonrpc_error_text(error);
    if is_execution_timeout_error(error) {
        return timeout_failure(
            WorkAfterTimeout::StillRunning,
            &unconfirmed_outcome_text(&text),
        );
    }
    let message_text = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    let error_code = if error.get("code").and_then(Value::as_i64) == Some(JSONRPC_INVALID_PARAMS) {
        INVALID_PARAMS_CODE
    } else if message_text.contains(RATE_LIMIT_MARKER) {
        TOO_MANY_REQUESTS_CODE
    } else {
        INTERNAL_ERROR_CODE
    };
    bridge_failure_with(error_code, &text, Map::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::client::RequestPhase;

    fn connect() -> HttpError {
        HttpError::Connect {
            message: "refused".to_owned(),
        }
    }

    fn disconnected() -> HttpError {
        HttpError::Disconnected {
            message: "reset".to_owned(),
        }
    }

    #[test]
    fn a_timeout_is_never_retried() {
        let timeout = HttpError::TimedOut {
            phase: RequestPhase::AfterSend,
        };
        assert_eq!(
            classify_transport_error(&timeout),
            RetryDecision::FailNoRestart
        );
    }

    #[test]
    fn a_refused_connection_is_retried() {
        assert_eq!(
            classify_transport_error(&connect()),
            RetryDecision::RestartAndRetry
        );
    }

    #[test]
    fn a_lost_connection_is_never_sent_again() {
        assert_eq!(
            classify_transport_error(&disconnected()),
            RetryDecision::FailNoRestart
        );
    }

    #[test]
    fn the_execution_timeout_is_found_case_insensitively() {
        let rpc_error = serde_json::json!({"message": "Command Execution Timeout after 30s"});
        assert!(is_execution_timeout_error(&rpc_error));
        assert!(!is_execution_timeout_error(
            &serde_json::json!({"message": "other"})
        ));
    }

    #[test]
    fn the_retry_text_says_whether_the_editor_was_restarted() {
        assert!(describe_connection_error_on_retry(&connect(), true)
            .starts_with("Connection error after restart"));
        assert!(
            describe_connection_error_on_retry(&connect(), false).contains(
                "without a \
            restart"
            )
        );
    }

    #[test]
    fn a_lost_answer_is_worded_by_its_cause() {
        assert!(describe_lost_answer(&disconnected()).contains("was lost"));
        let timeout = HttpError::TimedOut {
            phase: RequestPhase::AfterSend,
        };
        assert!(describe_lost_answer(&timeout).starts_with("The editor did not answer"));
    }

    #[test]
    fn launch_failures_are_prefixed_only_when_a_launch_was_tried() {
        let refusal = LaunchError::new(LaunchErrorKind::GuestMode, "guest");
        assert_eq!(launch_failure_text(&refusal), "guest");
        let failed = LaunchError::new(LaunchErrorKind::StartupTimeout, "slow");
        assert_eq!(launch_failure_text(&failed), "Failed to start editor: slow");
    }

    fn body_of(failure: &Value) -> Value {
        serde_json::from_str(failure["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[test]
    fn a_timeout_after_the_send_says_the_work_is_still_running() {
        let timeout = HttpError::TimedOut {
            phase: RequestPhase::AfterSend,
        };
        let failure = transport_failure(&timeout, &RestartAcrossRequest::NotApplicable);
        let body = body_of(&failure);
        assert_eq!(failure["isError"], true);
        assert_eq!(body["ErrorCode"], "Timeout");
        assert_eq!(body["Result"]["WorkAfterTimeout"], "StillRunning");
    }

    #[test]
    fn a_timeout_before_the_send_says_nothing_started() {
        let timeout = HttpError::TimedOut {
            phase: RequestPhase::BeforeSend,
        };
        let body = body_of(&transport_failure(
            &timeout,
            &RestartAcrossRequest::NotApplicable,
        ));
        assert_eq!(body["ErrorCode"], "Timeout");
        assert_eq!(body["Result"]["WorkAfterTimeout"], "NotStarted");
    }

    #[test]
    fn the_editors_gateway_timeout_status_is_a_timeout_with_the_work_running() {
        let status = HttpError::Status {
            status: 504,
            body: Vec::new(),
        };
        let body = body_of(&transport_failure(
            &status,
            &RestartAcrossRequest::NotApplicable,
        ));
        assert_eq!(body["ErrorCode"], "Timeout");
        assert_eq!(body["Result"]["WorkAfterTimeout"], "StillRunning");
    }

    #[test]
    fn statuses_401_and_403_get_their_own_codes() {
        let unauthorized = HttpError::Status {
            status: 401,
            body: Vec::new(),
        };
        let forbidden = HttpError::Status {
            status: 403,
            body: Vec::new(),
        };
        let none = RestartAcrossRequest::NotApplicable;
        assert_eq!(
            body_of(&transport_failure(&unauthorized, &none))["ErrorCode"],
            "Unauthenticated"
        );
        assert_eq!(
            body_of(&transport_failure(&forbidden, &none))["ErrorCode"],
            "NotAllowed"
        );
    }

    #[test]
    fn a_refused_connection_is_a_precondition_failure_that_may_be_sent_again() {
        let body = body_of(&transport_failure(
            &connect(),
            &RestartAcrossRequest::NotApplicable,
        ));
        assert_eq!(body["ErrorCode"], "PreconditionFailed");
        assert!(body["RecommendedAction"]
            .as_str()
            .unwrap()
            .starts_with("RETRY:"));
        assert_eq!(body["Result"], json!({}));
    }

    #[test]
    fn a_lost_answer_carries_the_restart_mark_only_when_one_applies() {
        let plain = body_of(&transport_failure(
            &disconnected(),
            &RestartAcrossRequest::NotApplicable,
        ));
        assert_eq!(plain["ErrorCode"], "ExecutionFailed");
        assert_eq!(plain["Result"], json!({}));
        let restarted = body_of(&transport_failure(
            &disconnected(),
            &RestartAcrossRequest::Restarted,
        ));
        assert_eq!(restarted["Result"]["EditorRestarted"], true);
        assert!(!restarted["ErrorMessage"]
            .as_str()
            .unwrap()
            .contains("still"));
        let failed = body_of(&transport_failure(
            &disconnected(),
            &RestartAcrossRequest::NotRestarted {
                state: "CRASHED".to_owned(),
            },
        ));
        assert_eq!(failed["Result"]["EditorRestarted"], false);
        assert_eq!(failed["Result"]["EditorState"], "CRASHED");
    }

    #[test]
    fn an_ended_editor_the_bridge_did_not_launch_is_named_without_a_mark() {
        let ended = body_of(&transport_failure(
            &disconnected(),
            &RestartAcrossRequest::EditorEnded,
        ));
        let message = ended["ErrorMessage"].as_str().unwrap();
        assert_eq!(ended["ErrorCode"], "ExecutionFailed");
        assert_eq!(ended["Result"], json!({}));
        assert!(message.starts_with("The editor ended while the request was running."));
        assert!(!message.contains("still"), "{message}");
    }

    #[test]
    fn launch_failures_map_to_the_codes_of_the_table() {
        let guest = LaunchError::new(LaunchErrorKind::GuestMode, "guest");
        assert_eq!(
            body_of(&launch_error_failure(&guest))["ErrorCode"],
            "NotAllowed"
        );
        let locked = LaunchError::new(LaunchErrorKind::ProjectLockedByAnotherBridge, "locked");
        assert_eq!(
            body_of(&launch_error_failure(&locked))["ErrorCode"],
            "TooManyRequests"
        );
        let slow = LaunchError::new(LaunchErrorKind::StartupTimeout, "slow");
        let slow_body = body_of(&launch_error_failure(&slow));
        assert_eq!(slow_body["ErrorCode"], "Timeout");
        assert_eq!(slow_body["Result"]["WorkAfterTimeout"], "NotStarted");
        let metacharacter = LaunchError::new(LaunchErrorKind::Configuration, "meta")
            .refused_by(LaunchRefusalKind::BatchArgument);
        let metacharacter_body = body_of(&launch_error_failure(&metacharacter));
        assert_eq!(metacharacter_body["ErrorCode"], "PolicyViolation");
        assert_eq!(
            metacharacter_body["Result"]["DeclineReason"],
            "CmdMetacharacter"
        );
        let bad_path = LaunchError::new(LaunchErrorKind::Configuration, "path")
            .refused_by(LaunchRefusalKind::ProjectPathArgument);
        assert_eq!(
            body_of(&launch_error_failure(&bad_path))["ErrorCode"],
            "ConfigValidationError"
        );
    }

    #[test]
    fn a_jsonrpc_error_is_mapped_by_its_meaning() {
        let invalid = serde_json::json!({"code": -32602, "message": "bad"});
        assert_eq!(
            body_of(&jsonrpc_error_failure(&invalid))["ErrorCode"],
            "InvalidParams"
        );
        let limited = serde_json::json!({"code": -32000, "message": "Rate limit exceeded"});
        assert_eq!(
            body_of(&jsonrpc_error_failure(&limited))["ErrorCode"],
            "TooManyRequests"
        );
        let timed_out = serde_json::json!({"code": -32000, "message": "Command execution timeout"});
        let timed_out_body = body_of(&jsonrpc_error_failure(&timed_out));
        assert_eq!(timed_out_body["ErrorCode"], "Timeout");
        assert_eq!(timed_out_body["Result"]["WorkAfterTimeout"], "StillRunning");
        let other = serde_json::json!({"code": -32000, "message": "boom"});
        assert_eq!(
            body_of(&jsonrpc_error_failure(&other))["ErrorCode"],
            "InternalError"
        );
    }

    #[test]
    fn a_version_failure_names_which_side_is_unsupported() {
        let compatibility_error = CompatibilityError::BridgeBelowMinimum {
            actual: "2.0.0".to_owned(),
            minimum: "2.1.0".to_owned(),
        };
        let body = body_of(&version_failure(&compatibility_error));
        assert_eq!(body["ErrorCode"], "PreconditionFailed");
        assert_eq!(body["Result"]["DeclineReason"], "BridgeVersionUnsupported");
        assert_eq!(body["RecommendedAction"], UPDATE_BRIDGE_ACTION);
    }

    #[test]
    fn an_old_editor_is_refused_with_both_versions_and_the_bridge_to_use_instead() {
        let compatibility_error = CompatibilityError::UaipBelowMinimum {
            actual: "1.2.0".to_owned(),
            minimum: "2.0.0".to_owned(),
        };
        let body = body_of(&version_failure(&compatibility_error));
        let message = body["ErrorMessage"].as_str().expect("a message");
        assert!(message.contains("1.2.0"), "{message}");
        assert!(message.contains(bridge_version()), "{message}");
        assert_eq!(body["Result"]["DeclineReason"], "UaipVersionUnsupported");
        assert!(body["RecommendedAction"]
            .as_str()
            .is_some_and(|action| action.contains("v1.3.1")));
    }
}
