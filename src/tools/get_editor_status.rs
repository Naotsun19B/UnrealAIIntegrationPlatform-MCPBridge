//! `uaip_get_editor_status`: what the bridge can see of the editor, answered without launching
//! one. It answers even while the configuration is unusable.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::config::load::{Config, ConfigLoadStatus};
use crate::http::probe::{EditorProbe, TransportProbeResult};
use crate::lifecycle::actor::LifecycleStatus;
use crate::lifecycle::launch::LaunchRefusalReason;
use crate::lifecycle::lock_record::{lock_path, parse_lock_record};
use crate::lifecycle::state::{
    EditorState, LostPortOutcome, Ownership, PortOccupiedReason, RefusalKind,
};
use crate::log::redact::redact;
use crate::platform::LaunchRefusalKind;
use crate::tools::credentials::project_directory;
use crate::tools::envelope::bridge_success;
use crate::tools::errors::lifecycle_stopped_action;
use crate::tools::executable::REPLACED_NOTE;
use crate::tools::reload_config::{
    last_reload_apply_failure, last_reload_refusal, RefusalSource, ReloadRefusal,
};
use crate::tools::{fail_closed_message, Shared};

/// Tool name.
pub(crate) const NAME: &str = "uaip_get_editor_status";

/// Status codes of the ping response that mean the request was rejected by the editor.
const PING_REJECTED_STATUS_CODES: Range<u16> = 400..500;

/// Status code excluded from the rejected range: the probe never carries a role token.
const UNAUTHORIZED_STATUS_CODE: u16 = 401;

/// Label reported when the lifecycle is not running.
const UNKNOWN_LABEL: &str = "UNKNOWN";

/// Key of the connection flag in the answer.
const IS_CONNECTED_KEY: &str = "IsConnected";

/// Key of the port-listening flag in the answer.
const IS_PORT_LISTENING_KEY: &str = "IsPortListening";

/// Key of the editor state in the answer.
const STATE_KEY: &str = "State";

/// Key of the editor ownership in the answer.
const OWNERSHIP_KEY: &str = "Ownership";

/// Key of the attach-only flag in the answer.
const IS_ATTACH_ONLY_KEY: &str = "IsAttachOnly";

/// Key of the next-step advice in the answer.
const RECOMMENDED_ACTION_KEY: &str = "RecommendedAction";

/// Key of the lock block in the answer.
const LOCK_KEY: &str = "Lock";

/// Key of the configuration block in the answer.
const CONFIG_KEY: &str = "Config";

/// Key of the flag that says the bridge executable was replaced on disk.
const EXECUTABLE_REPLACED_KEY: &str = "BridgeExecutableReplaced";

/// Key of the note that explains a replaced bridge executable.
const EXECUTABLE_NOTE_KEY: &str = "ExecutableNote";

/// Key of the extra arguments the running editor was actually launched with.
const LAUNCHED_EXTRA_ARGUMENTS_KEY: &str = "LaunchedEditorExtraArgs";

/// Key of the flag that says the launched arguments differ from the ones for the next launch.
const LAUNCHED_EXTRA_ARGUMENTS_DIFFER_KEY: &str = "LaunchedEditorExtraArgsDiffer";

/// Key of the settings that were given but have no effect.
const IGNORED_SETTINGS_KEY: &str = "IgnoredSettings";

/// Key of the flag that says the version compatibility check is skipped.
const VERSION_CHECK_SKIPPED_KEY: &str = "VersionCheckSkipped";

/// Key of the lock-file presence flag in the lock block.
const LOCK_PRESENT_KEY: &str = "Present";

/// Key of the flag in the lock block that says this bridge holds the lock.
const LOCK_HELD_BY_THIS_BRIDGE_KEY: &str = "HeldByThisBridge";

/// Key of the recorded port in the lock block.
const LOCK_RECORDED_PORT_KEY: &str = "RecordedPort";

/// Key of the recorded project in the lock block.
const LOCK_RECORDED_PROJECT_KEY: &str = "RecordedProject";

/// Key of the recording time in the lock block.
const LOCK_RECORDED_AT_KEY: &str = "RecordedAt";

/// Key of the observation of the recorded port in the lock block.
const LOCK_RECORDED_PORT_LISTENING_KEY: &str = "RecordedPortListening";

/// Key of the configuration file path in the configuration block.
const CONFIG_PATH_KEY: &str = "Path";

/// Key of the load status in the configuration block.
const CONFIG_STATUS_KEY: &str = "Status";

/// Key of the loaded key count in the configuration block.
const CONFIG_KEY_COUNT_KEY: &str = "KeyCount";

/// Key of the loaded key names in the configuration block.
const CONFIG_KEYS_KEY: &str = "Keys";

/// Key of the last reload refusal text in the configuration block.
const CONFIG_LAST_RELOAD_ERROR_KEY: &str = "LastReloadError";

/// Key of the last reload apply failure text in the configuration block.
const CONFIG_LAST_RELOAD_APPLY_FAILURE_KEY: &str = "LastReloadApplyFailure";

/// Key of the extra editor arguments in the configuration block.
const CONFIG_EDITOR_EXTRA_ARGUMENTS_KEY: &str = "EditorExtraArgs";

/// Key of the bridge log file path in the configuration block.
const CONFIG_LOG_FILE_KEY: &str = "LogFile";

/// Key of the validation error message in the configuration block.
const CONFIG_ERROR_KEY: &str = "Error";

/// Key of the HTTP port in the lock record file.
const RECORD_HTTP_PORT_KEY: &str = "http_port";

/// Key of the owning bridge's process id in the lock record file.
const RECORD_BRIDGE_PID_KEY: &str = "bridge_pid";

/// Key of the project path in the lock record file.
const RECORD_UPROJECT_PATH_KEY: &str = "uproject_path";

/// Key of the creation time in the lock record file.
const RECORD_CREATED_AT_KEY: &str = "created_at";

/// Advice while the editor port is open but the game thread does not answer.
const ADVICE_UNRESPONSIVE: &str = concat!(
    "WAIT: the editor port is open but the game thread is not responding. Do not ",
    "restart or kill the process; a long-running command is likely in progress."
);

/// Advice while the editor does not answer and nothing listens on the port.
const ADVICE_UNRESPONSIVE_PORT_DOWN: &str = concat!(
    "PROCEED: nothing is listening on the editor port. This bridge draws no conclusion ",
    "from that on its own -- the next tool call decides whether to attach to whatever ",
    "answers or launch a replacement. Nothing has to be cleaned up first."
);

/// Advice when another process holds the port.
const ADVICE_PORT_OCCUPIED: &str = concat!(
    "CHECK CONFIGURATION: the port is held by a process that is not this project's ",
    "editor. Close the other editor, or give each project its own 'http_port' in ",
    "config.json, or stop whatever holds the port."
);

/// Advice when the holder of the port did not prove it is this project's editor.
const ADVICE_PORT_OCCUPIED_UNCONFIRMED: &str = concat!(
    "WAIT OR CHECK CONFIGURATION: the port is open but whatever holds it did not prove ",
    "it is this project's editor. If this project's editor is running, it may be busy ",
    "or blocked; retry shortly. If it is not, close the other editor, or give each ",
    "project its own 'http_port' in config.json, or stop whatever holds the port."
);

/// Advice while the launched editor is still being confirmed as the holder of the port.
const ADVICE_PORT_OCCUPIED_UNCONFIRMED_OWN_EDITOR: &str = concat!(
    "WAIT: this bridge is still confirming that the editor it launched is the process ",
    "listening on port {port}. Retry shortly. Do not stop the process on the port: it is ",
    "most likely that editor."
);

/// Advice when the launched editor lost the port and was closed.
const ADVICE_LOST_PORT_CLOSED: &str = concat!(
    "CHECK CONFIGURATION: the editor this bridge launched could not take port {port} ",
    "because another process is listening on it, and it was closed. Nothing was sent to ",
    "that process. Close the other editor, or give each project its own 'http_port' in ",
    "config.json."
);

/// Advice when the launched editor lost the port and could not be closed at first.
const ADVICE_LOST_PORT_CLOSE_FAILED: &str = concat!(
    "CHECK CONFIGURATION: the editor this bridge launched could not take port {port} ",
    "because another process is listening on it, and it could not be closed at first. ",
    "If the editor for '{uproject}' is still open, close it manually. Then close the ",
    "other editor, or give each project its own 'http_port' in config.json."
);

/// Advice when the launched editor lost the port and was left running on purpose.
const ADVICE_LOST_PORT_LEFT_RUNNING: &str = concat!(
    "CHECK CONFIGURATION: the editor for '{uproject}' that this bridge launched no ",
    "longer holds port {port}; another process is listening on it, and nothing was sent ",
    "to that process. The editor was left running so that unsaved work is not lost: save ",
    "and close it, then close the other process, or give each project its own ",
    "'http_port' in config.json."
);

/// Advice when the launched editor lost the port and the outcome is unknown.
const ADVICE_LOST_PORT: &str = concat!(
    "CHECK CONFIGURATION: the editor this bridge launched does not hold port {port}; ",
    "another process is listening on it, and nothing was sent to that process. Close the ",
    "other editor, or give each project its own 'http_port' in config.json."
);

/// Advice when the launched editor lost the port and the next tool call closes it again.
const ADVICE_LOST_PORT_CLOSE_RETRY: &str = concat!(
    "CLOSE THE EDITOR: the editor for '{uproject}' that this bridge launched could not ",
    "take port {port} and could not be closed. The next tool call tries to close it ",
    "again; if it stays open, close it manually. The tool call after it has exited ",
    "launches a new one."
);

/// Advice when the launched editor failed the project's instance proof.
const ADVICE_CONFIG_PROOF_MISMATCH: &str = concat!(
    "CHECK CONFIGURATION: the editor on port {port} is the process this bridge launched, ",
    "but it failed this project's instance proof, so the secret it wrote is not where ",
    "this bridge reads it. Check that the editor was not started with an argument that ",
    "moves its Saved folder, then restart it. No other process needs to be stopped."
);

/// Advice when the launched editor reports a different project file than the configured one.
const ADVICE_PATH_MISMATCH: &str = concat!(
    "CHECK CONFIGURATION: the editor on port {port} is the process this bridge launched, ",
    "but it reports a different project file than 'uproject_path' in config.json. Check ",
    "that both name the same project; the error of the refused tool call shows the two ",
    "paths. No other process needs to be stopped."
);

/// Advice when the editor reported its project as a path that cannot be compared.
const ADVICE_UNCOMPARABLE_PATH: &str = concat!(
    "CHECK CONFIGURATION: the editor on port {port} reported its project as a UNC or ",
    "device path, which cannot be compared without touching the file system. Open the ",
    "project through a drive-letter path."
);

/// Advice when the launched editor is still starting after the startup time limit.
const ADVICE_STARTING_PAST_DEADLINE: &str = concat!(
    "WAIT: the editor this bridge launched has not answered on port {port} within the ",
    "startup time limit and is still running. This bridge keeps waiting for it instead of ",
    "launching another one, and the next tool call waits for it again. If it is stuck, ",
    "close it manually."
);

/// Advice when an editor launched by an earlier bridge is still running.
const ADVICE_SURVIVOR_RUNNING: &str = concat!(
    "CLOSE THE EDITOR: the editor for '{uproject}' that a UAIP bridge launched earlier is ",
    "still running, so no new editor is launched. If it answers on port {port}, the next ",
    "tool call connects to it; if it does not, close it manually. The tool call after it ",
    "has exited launches a new one."
);

/// Note appended when it could not be confirmed that the earlier editor still runs.
const ADVICE_SURVIVOR_UNCONFIRMED_NOTE: &str = concat!(
    " Whether it is still running could not be confirmed; once you have made sure that ",
    "editor is gone, delete {record_file_path} and retry."
);

/// Advice when an editor launched by another bridge for the same project is still running.
const ADVICE_OTHER_BRIDGES_SURVIVOR_RUNNING: &str = concat!(
    "CHECK OTHER SESSIONS: an editor for '{uproject}' that another UAIP bridge launched ",
    "for the same project is still running. If that bridge is not using it, close it ",
    "manually."
);

/// Advice when the last launch was refused because of the editor path or a launch argument.
const ADVICE_STOPPED_LAUNCH_COMMAND_REFUSED: &str = concat!(
    "CHECK CONFIGURATION: the last launch was refused before any editor was started, ",
    "because of 'editor_path' or a launch argument. Fix them, then restart the bridge ",
    "(reconnect the MCP client); by default a reload does not change them. Until then ",
    "every launch is refused the same way."
);

/// Advice when the last launch was refused because of the project path.
const ADVICE_STOPPED_PROJECT_PATH_REFUSED: &str = concat!(
    "CHECK CONFIGURATION: the last launch was refused before any editor was started, ",
    "because of the project path. Fix 'uproject_path' in config.json and apply it with ",
    "uaip_reload_config, then retry."
);

/// Advice when the last launch was refused because the launch script changed.
const ADVICE_STOPPED_LAUNCH_SCRIPT_REFUSED: &str = concat!(
    "CHECK CONFIGURATION: the last launch was refused because the file 'editor_path' ",
    "names changed after the bridge started, or could not be held open. Check that file, ",
    "then restart the bridge (reconnect the MCP client)."
);

/// Advice when the last launch was refused because the launch record could not be written.
const ADVICE_STOPPED_RECORD_UNWRITABLE: &str = concat!(
    "CHECK CONFIGURATION: the last launch was refused because {record_file_path}, the ",
    "record of the editors UAIP bridges launched, could not be written. Make sure its ",
    "folder is writable, then retry."
);

/// Advice when another bridge's lock file is present and nothing answers on the recorded port.
const ADVICE_LOCK_HELD_ELSEWHERE: &str = concat!(
    "CHECK OTHER SESSIONS: this bridge does not hold the project lock, another ",
    "bridge's lock file is present, and nothing is answering on the recorded ",
    "port. The file's mere existence does not prove that bridge is still ",
    "running -- if it is, disconnect or stop that session; the OS releases the ",
    "lock the instant its process ends, so deleting the file is neither the fix ",
    "nor ever necessary."
);

/// Advice when the editor rejected the health ping with a client error.
const ADVICE_PING_REJECTED: &str = concat!(
    "CHECK TRANSPORT SETTINGS: the editor rejected the health ping with a client ",
    "error, so the request never reached the command layer. Verify the transport ",
    "and authorisation configuration."
);

/// Advice while the editor is answering and ready.
const ADVICE_RUNNING: &str = "PROCEED: the editor is answering and ready to accept commands.";

/// Advice while the editor is still starting.
const ADVICE_STARTING: &str =
    "WAIT: the editor is still coming up. Launching a second one is never necessary.";

/// Advice after the previous editor died.
const ADVICE_CRASHED: &str = concat!(
    "RETRY: the previous editor died. The next tool call launches a fresh one ",
    "automatically, so no manual cleanup is needed."
);

/// Advice while no editor is running.
const ADVICE_STOPPED: &str =
    "PROCEED: no editor is running. The next tool call launches one automatically.";

/// Advice while no editor is connected but something answers on the port.
const ADVICE_STOPPED_BUT_ANSWERING: &str = concat!(
    "PROCEED: something is answering on the port, but this bridge has not connected ",
    "to it yet. The next tool call checks whether it is this project's UAIP editor. ",
    "If it is, the bridge connects to it instead of launching a new one; if that ",
    "cannot be confirmed, the call fails with PORT_OCCUPIED and gives the reason."
);

/// Advice while a guest bridge has no editor to attach to.
const ADVICE_STOPPED_ATTACH_ONLY: &str = concat!(
    "CHECK CONFIGURATION: this bridge is configured not to launch the editor, and ",
    "no editor for this project is answering. Start the editor, then retry."
);

/// Advice while a guest bridge is not connected but something answers on the port.
const ADVICE_STOPPED_ATTACH_ONLY_BUT_ANSWERING: &str = concat!(
    "PROCEED: something is answering on the port, but this bridge has not connected ",
    "to it yet. The next tool call checks whether it is this project's UAIP editor and ",
    "connects to it if it is. This bridge never launches the editor; if that cannot be ",
    "confirmed, the call is refused and gives the reason."
);

/// Advice after the editor a guest bridge attached to died.
const ADVICE_CRASHED_GUEST: &str = concat!(
    "CHECK CONFIGURATION: the editor this bridge attached to is no longer ",
    "answering, and this bridge will not launch a replacement. Ask whoever ",
    "started it to restart it, then retry."
);

/// The verdict put in front of the message of an unusable configuration. Callers parse the
/// leading words of the advice, so every advice starts with a verdict.
const CONFIG_PROBLEM_VERDICT: &str = "CHECK CONFIGURATION: ";

/// Follow-up for a reload refused because of its request arguments.
const REFUSAL_FOLLOW_UP_REQUEST_ARGUMENTS: &str = concat!(
    "As of that reload, config.json was not the cause and nothing was changed; ",
    "config.json did not need fixing then."
);

/// Follow-up for a reload refused because the file changed launch settings.
const REFUSAL_FOLLOW_UP_CONFIG_FILE_LAUNCH_CHANGE: &str = concat!(
    "As of that reload, config.json set launch settings, a project or startup-only settings that ",
    "differ from the ones in effect; reconnecting the MCP client starts the bridge with what ",
    "config.json sets at that time, so check it before reconnecting."
);

/// Follow-up for a reload refused because bridge files changed on disk.
const REFUSAL_FOLLOW_UP_BRIDGE_FILES: &str = concat!(
    "Bridge files changed on disk after the bridge started; reconnecting the MCP client starts ",
    "the bridge with the new files."
);

/// Follow-up for a refused reload of an unusable file that follows an apply failure.
const REFUSAL_FOLLOW_UP_CONFIG_FILE_CONTENT_AFTER_APPLY_FAILURE: &str = concat!(
    "An unfixed config.json refuses to start the bridge on its next launch, so fix it ",
    "before reconnecting."
);

/// Follow-up for a refused reload of an unusable file.
const REFUSAL_FOLLOW_UP_CONFIG_FILE_CONTENT: &str = concat!(
    "An unfixed config.json refuses to start the bridge on its next launch, so ",
    "fix it before the next restart."
);

/// Start of the note about a failed apply; the failure sentence follows it.
const APPLY_FAILURE_NOTE_PREFIX: &str = concat!(
    " NOTE: an earlier uaip_reload_config failed while applying the new configuration, ",
    "and no reload has completed since. The bridge may be running with the old settings, ",
    "the new settings or a mix of both: "
);

/// End of the note about a failed apply.
const APPLY_FAILURE_NOTE_SUFFIX: &str =
    " Fix the cause shown here and reconnect the MCP server (/mcp).";

/// Start of the note about a refusal that followed a failed apply; the refusal text follows it.
const LATER_REFUSAL_NOTE_PREFIX: &str =
    " NOTE: a later uaip_reload_config attempt was refused and changed nothing: ";

/// Start of the note about the last refused reload; the refusal text follows it.
const LAST_REFUSAL_NOTE_PREFIX: &str = concat!(
    " NOTE: the last uaip_reload_config attempt failed and was not applied -- the ",
    "previously loaded configuration is still in effect: "
);

/// Note appended when no configuration file was found.
const CONFIG_ABSENT_NOTE: &str = concat!(
    " NOTE: no config.json was found, so the bridge is running on defaults and ",
    "environment variables only. See Result.Config.Path for where it looked."
);

/// What the status answer knows beyond the state, the ownership and the probe.
#[derive(Debug, Clone, Default)]
struct AdviceFacts {
    /// Port of the configuration in effect.
    http_port: u16,

    /// `uproject_path` in effect.
    uproject_path: String,

    /// Whether the bridge is a guest.
    is_attach_only: bool,

    /// Whether the project lock file is present.
    is_lock_present: bool,

    /// Whether this bridge holds the project lock.
    is_lock_held_by_this_bridge: bool,
}

/// The two lock facts the advice reads.
#[derive(Debug, Clone, Copy, Default)]
struct AdviceLock {
    /// Whether the project lock file is present.
    is_present: bool,

    /// Whether this bridge holds the project lock.
    is_held_by_this_bridge: bool,
}

/// Answer `uaip_get_editor_status`.
pub(crate) async fn run(shared_state: &Arc<Shared>) -> Value {
    let current_config = shared_state.config_snapshot();
    let editor_probe = EditorProbe::new(
        current_config.http_port,
        Duration::from_secs_f64(current_config.probe_tcp_timeout_seconds),
        Duration::from_secs_f64(current_config.probe_ping_timeout_seconds),
    )
    .observe()
    .await;
    let lifecycle_status = shared_state.lifecycle.status().await;
    let config_error = shared_state.current_config_error();
    let config_problem = config_error.as_ref().map(fail_closed_message);

    let (lock_report, advice_lock) = describe_lock(&current_config, editor_probe.is_port_listening);
    let advice_facts = AdviceFacts {
        http_port: current_config.http_port,
        uproject_path: current_config.uproject_path.clone(),
        is_attach_only: current_config.is_attach_only,
        is_lock_present: advice_lock.is_present,
        is_lock_held_by_this_bridge: advice_lock.is_held_by_this_bridge,
    };
    let config_error_message = config_error
        .as_ref()
        .map(|validation_error| validation_error.message.as_str());

    let mut data = json!({
        IS_CONNECTED_KEY: editor_probe.is_ping_ok,
        IS_PORT_LISTENING_KEY: editor_probe.is_port_listening,
        STATE_KEY: lifecycle_status
            .as_ref()
            .map_or(UNKNOWN_LABEL, |lifecycle| lifecycle.state.name()),
        OWNERSHIP_KEY: lifecycle_status
            .as_ref()
            .map_or(UNKNOWN_LABEL, |lifecycle| lifecycle.ownership.name()),
        IS_ATTACH_ONLY_KEY: current_config.is_attach_only,
        RECOMMENDED_ACTION_KEY: recommended_action(
            lifecycle_status.as_ref(),
            &editor_probe,
            &advice_facts,
            config_problem.as_deref(),
            current_config.config_load_status,
        ),
        LOCK_KEY: lock_report,
        CONFIG_KEY: describe_config(&current_config, config_error_message),
    });
    if shared_state.exe.is_replaced() {
        data[EXECUTABLE_REPLACED_KEY] = json!(true);
        data[EXECUTABLE_NOTE_KEY] = json!(REPLACED_NOTE);
    }
    if let Some(launched_arguments) = lifecycle_status
        .as_ref()
        .and_then(|lifecycle| lifecycle.launched_extra_arguments.as_ref())
    {
        data[LAUNCHED_EXTRA_ARGUMENTS_KEY] = json!(redact_arguments(launched_arguments));
        data[LAUNCHED_EXTRA_ARGUMENTS_DIFFER_KEY] =
            json!(launched_arguments != &current_config.editor_extra_arguments);
    }
    if !shared_state.startup.ignored_settings.is_empty() {
        data[IGNORED_SETTINGS_KEY] = json!(shared_state.startup.ignored_settings);
    }
    if shared_state.startup.should_skip_version_check {
        data[VERSION_CHECK_SKIPPED_KEY] = json!(true);
    }
    bridge_success(data)
}

/// The launch arguments with every registered secret replaced, the way the log shows them.
pub(crate) fn redact_arguments(arguments: &[String]) -> Vec<String> {
    arguments.iter().map(|argument| redact(argument)).collect()
}

/// Fill the `{name}` placeholders of an advice template.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut text = template.to_owned();
    for (name, value) in values {
        text = text.replace(&format!("{{{name}}}"), value);
    }
    text
}

/// The sentence that says what to do about the last refused reload, by where it came from.
fn describe_refusal_follow_up(
    refusal_source: RefusalSource,
    is_after_apply_failure: bool,
) -> &'static str {
    match refusal_source {
        RefusalSource::RequestArguments => REFUSAL_FOLLOW_UP_REQUEST_ARGUMENTS,
        RefusalSource::ConfigFileLaunchChange => REFUSAL_FOLLOW_UP_CONFIG_FILE_LAUNCH_CHANGE,
        RefusalSource::BridgeFiles => REFUSAL_FOLLOW_UP_BRIDGE_FILES,
        RefusalSource::ConfigFileContent if is_after_apply_failure => {
            REFUSAL_FOLLOW_UP_CONFIG_FILE_CONTENT_AFTER_APPLY_FAILURE
        }
        RefusalSource::ConfigFileContent => REFUSAL_FOLLOW_UP_CONFIG_FILE_CONTENT,
    }
}

/// Return `text` ending with exactly one sentence terminator.
fn as_sentence(text: &str) -> String {
    let trimmed = text.trim_end();
    if trimmed.ends_with(['.', '!', '?']) {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.")
    }
}

/// The note appended after the state-based advice about the configuration.
fn config_advisory_suffix(
    config_status: ConfigLoadStatus,
    last_reload_refusal: Option<&ReloadRefusal>,
    last_reload_apply_failure: Option<&str>,
) -> String {
    if let Some(failure) = last_reload_apply_failure.filter(|text| !text.is_empty()) {
        let note = format!(
            "{APPLY_FAILURE_NOTE_PREFIX}{}{APPLY_FAILURE_NOTE_SUFFIX}",
            as_sentence(failure)
        );
        let Some(reload_refusal) = last_reload_refusal else {
            return note;
        };
        return format!(
            "{note}{LATER_REFUSAL_NOTE_PREFIX}{} {}",
            as_sentence(&reload_refusal.text),
            describe_refusal_follow_up(reload_refusal.source, true)
        );
    }

    if let Some(reload_refusal) = last_reload_refusal {
        return format!(
            "{LAST_REFUSAL_NOTE_PREFIX}{} {}",
            reload_refusal.text,
            describe_refusal_follow_up(reload_refusal.source, false)
        );
    }

    if config_status == ConfigLoadStatus::Absent {
        return CONFIG_ABSENT_NOTE.to_owned();
    }
    String::new()
}

/// The advice for an editor a bridge launched earlier that still runs, while this bridge is
/// not using an editor.
fn describe_survivor_advice(
    lifecycle_status: &LifecycleStatus,
    advice_facts: &AdviceFacts,
) -> Option<String> {
    if matches!(
        lifecycle_status.state,
        EditorState::Running | EditorState::Unresponsive
    ) {
        return None;
    }

    let port = advice_facts.http_port.to_string();
    if lifecycle_status.survivors.is_any_running {
        let mut advice = fill(
            ADVICE_SURVIVOR_RUNNING,
            &[("uproject", &advice_facts.uproject_path), ("port", &port)],
        );
        if lifecycle_status.survivors.has_unconfirmed {
            advice.push_str(&fill(
                ADVICE_SURVIVOR_UNCONFIRMED_NOTE,
                &[(
                    "record_file_path",
                    &lifecycle_status.survivors.record_file_path,
                )],
            ));
        }
        return Some(advice);
    }

    if lifecycle_status.survivors.is_another_bridges_running {
        return Some(fill(
            ADVICE_OTHER_BRIDGES_SURVIVOR_RUNNING,
            &[("uproject", &advice_facts.uproject_path)],
        ));
    }
    None
}

/// The advice for PORT_OCCUPIED, chosen by its reason.
fn describe_port_occupied_advice(
    lifecycle_status: &LifecycleStatus,
    advice_facts: &AdviceFacts,
) -> String {
    let port = advice_facts.http_port.to_string();
    let values = [
        ("uproject", advice_facts.uproject_path.as_str()),
        ("port", port.as_str()),
    ];
    match lifecycle_status.port_occupied_reason {
        Some(PortOccupiedReason::LaunchedEditorLostPort) => {
            match lifecycle_status.lost_port_outcome {
                Some(LostPortOutcome::Closed) => fill(ADVICE_LOST_PORT_CLOSED, &values),
                Some(LostPortOutcome::CloseFailed) => fill(ADVICE_LOST_PORT_CLOSE_FAILED, &values),
                Some(LostPortOutcome::LeftRunning) => fill(ADVICE_LOST_PORT_LEFT_RUNNING, &values),
                None => fill(ADVICE_LOST_PORT, &values),
            }
        }
        Some(PortOccupiedReason::Unconfirmed) => {
            if lifecycle_status.has_live_owned_process {
                fill(ADVICE_PORT_OCCUPIED_UNCONFIRMED_OWN_EDITOR, &values)
            } else {
                ADVICE_PORT_OCCUPIED_UNCONFIRMED.to_owned()
            }
        }
        _ => match lifecycle_status.refusal_kind {
            Some(RefusalKind::ConfigProofMismatch) => fill(ADVICE_CONFIG_PROOF_MISMATCH, &values),
            Some(RefusalKind::PathMismatch) => fill(ADVICE_PATH_MISMATCH, &values),
            Some(RefusalKind::UncomparablePath) => fill(ADVICE_UNCOMPARABLE_PATH, &values),
            // Another project's editor, an editor that did not report its project, and a
            // snapshot without a kind: another process holds the port.
            _ => ADVICE_PORT_OCCUPIED.to_owned(),
        },
    }
}

/// The advice for STOPPED after a launch refused before any process existed.
fn describe_launch_refusal_advice(
    launch_refusal_reason: LaunchRefusalReason,
    lifecycle_status: &LifecycleStatus,
) -> String {
    match launch_refusal_reason {
        LaunchRefusalReason::Check(
            LaunchRefusalKind::EditorPathInvalid | LaunchRefusalKind::BatchArgument,
        ) => ADVICE_STOPPED_LAUNCH_COMMAND_REFUSED.to_owned(),
        LaunchRefusalReason::Check(LaunchRefusalKind::ProjectPathArgument) => {
            ADVICE_STOPPED_PROJECT_PATH_REFUSED.to_owned()
        }
        LaunchRefusalReason::Check(
            LaunchRefusalKind::ScriptChanged | LaunchRefusalKind::ScriptUnheld,
        ) => ADVICE_STOPPED_LAUNCH_SCRIPT_REFUSED.to_owned(),
        LaunchRefusalReason::RecordUnwritable => fill(
            ADVICE_STOPPED_RECORD_UNWRITABLE,
            &[(
                "record_file_path",
                &lifecycle_status.survivors.record_file_path,
            )],
        ),
    }
}

/// The advice the state, the observation and the details select, before any note about the
/// configuration.
fn base_recommended_action(
    lifecycle_status: &LifecycleStatus,
    probe: &TransportProbeResult,
    advice_facts: &AdviceFacts,
) -> String {
    if let Some(advice) = describe_survivor_advice(lifecycle_status, advice_facts) {
        return advice;
    }

    let port = advice_facts.http_port.to_string();
    if lifecycle_status.state == EditorState::PortOccupied
        && lifecycle_status.port_occupied_reason == Some(PortOccupiedReason::LaunchedEditorLostPort)
        && lifecycle_status.lost_port_outcome == Some(LostPortOutcome::CloseFailed)
        && lifecycle_status.is_launch_unverified
        && lifecycle_status.has_live_owned_process
    {
        // The launched process itself still runs and the next tool call closes it again.
        return fill(
            ADVICE_LOST_PORT_CLOSE_RETRY,
            &[("uproject", &advice_facts.uproject_path), ("port", &port)],
        );
    }

    if lifecycle_status.state == EditorState::PortOccupied {
        // Checked before the ping status: whatever holds the port may reject the ping.
        return describe_port_occupied_advice(lifecycle_status, advice_facts);
    }

    if advice_facts.is_lock_present
        && !advice_facts.is_lock_held_by_this_bridge
        && !probe.is_port_listening
    {
        return ADVICE_LOCK_HELD_ELSEWHERE.to_owned();
    }

    // The unauthorized status is excluded on purpose: the probe never carries a role token, so
    // a role-protected editor answers every ping with it while working perfectly.
    if probe.ping_status_code.is_some_and(|code| {
        PING_REJECTED_STATUS_CODES.contains(&code) && code != UNAUTHORIZED_STATUS_CODE
    }) {
        return ADVICE_PING_REJECTED.to_owned();
    }

    match lifecycle_status.state {
        EditorState::Unresponsive => {
            if probe.is_port_listening {
                ADVICE_UNRESPONSIVE.to_owned()
            } else {
                ADVICE_UNRESPONSIVE_PORT_DOWN.to_owned()
            }
        }
        EditorState::Starting | EditorState::Restarting => {
            if lifecycle_status.state == EditorState::Starting
                && lifecycle_status.has_launch_wait_expired
            {
                fill(ADVICE_STARTING_PAST_DEADLINE, &[("port", &port)])
            } else {
                ADVICE_STARTING.to_owned()
            }
        }
        EditorState::Crashed => {
            if advice_facts.is_attach_only || lifecycle_status.ownership == Ownership::Attached {
                ADVICE_CRASHED_GUEST.to_owned()
            } else {
                ADVICE_CRASHED.to_owned()
            }
        }
        EditorState::Running => {
            // RUNNING is the cached conclusion; the advice follows what was just measured.
            if !probe.is_port_listening {
                ADVICE_UNRESPONSIVE_PORT_DOWN.to_owned()
            } else if !probe.is_ping_ok && probe.ping_status_code.is_none() {
                ADVICE_UNRESPONSIVE.to_owned()
            } else {
                ADVICE_RUNNING.to_owned()
            }
        }
        _ => {
            // STOPPED means "this bridge has not observed an editor", not "no editor exists".
            if probe.is_ping_ok {
                return if advice_facts.is_attach_only {
                    ADVICE_STOPPED_ATTACH_ONLY_BUT_ANSWERING.to_owned()
                } else {
                    ADVICE_STOPPED_BUT_ANSWERING.to_owned()
                };
            }

            if advice_facts.is_attach_only {
                return ADVICE_STOPPED_ATTACH_ONLY.to_owned();
            }

            match lifecycle_status.launch_refusal {
                Some(launch_refusal_reason) => {
                    describe_launch_refusal_advice(launch_refusal_reason, lifecycle_status)
                }
                None => ADVICE_STOPPED.to_owned(),
            }
        }
    }
}

/// The sentence that tells the caller what to do next.
fn recommended_action(
    lifecycle_status: Option<&LifecycleStatus>,
    probe: &TransportProbeResult,
    advice_facts: &AdviceFacts,
    config_problem: Option<&str>,
    config_status: ConfigLoadStatus,
) -> String {
    if let Some(problem) = config_problem {
        return format!("{CONFIG_PROBLEM_VERDICT}{problem}");
    }

    let Some(lifecycle_status) = lifecycle_status else {
        return lifecycle_stopped_action();
    };

    let reload_refusal = last_reload_refusal();
    let apply_failure = last_reload_apply_failure();
    base_recommended_action(lifecycle_status, probe, advice_facts)
        + &config_advisory_suffix(
            config_status,
            reload_refusal.as_ref(),
            apply_failure.as_deref(),
        )
}

/// What the lock file of the project says.
fn describe_lock(current_config: &Config, is_port_listening: bool) -> (Value, AdviceLock) {
    let lock_file_path = lock_path(&project_directory(current_config));
    let record = std::fs::read(&lock_file_path)
        .ok()
        .and_then(|bytes| parse_lock_record(&bytes));
    let Some(record) = record else {
        return (
            json!({LOCK_PRESENT_KEY: false, LOCK_HELD_BY_THIS_BRIDGE_KEY: false}),
            AdviceLock::default(),
        );
    };

    let recorded_port = record
        .get(RECORD_HTTP_PORT_KEY)
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok());
    let is_held_by_this_bridge = record.get(RECORD_BRIDGE_PID_KEY).and_then(Value::as_u64)
        == Some(u64::from(std::process::id()));
    // Only the port the probe just observed can be answered; any other stays unanswered.
    let recorded_port_listening =
        (recorded_port == Some(current_config.http_port)).then_some(is_port_listening);
    (
        json!({
            LOCK_PRESENT_KEY: true,
            LOCK_HELD_BY_THIS_BRIDGE_KEY: is_held_by_this_bridge,
            LOCK_RECORDED_PORT_KEY: recorded_port,
            LOCK_RECORDED_PROJECT_KEY: record
                .get(RECORD_UPROJECT_PATH_KEY)
                .cloned()
                .unwrap_or(Value::Null),
            LOCK_RECORDED_AT_KEY: record
                .get(RECORD_CREATED_AT_KEY)
                .cloned()
                .unwrap_or(Value::Null),
            LOCK_RECORDED_PORT_LISTENING_KEY: recorded_port_listening,
        }),
        AdviceLock {
            is_present: true,
            is_held_by_this_bridge,
        },
    )
}

/// The `Result.Config` block.
fn describe_config(current_config: &Config, config_error: Option<&str>) -> Value {
    let log_file = crate::log::lock_state()
        .file
        .as_ref()
        .map(|file| file.path().display().to_string());
    let refusal_text = last_reload_refusal().map(|reload_refusal| reload_refusal.text);
    let mut report = json!({
        CONFIG_PATH_KEY: current_config.config_source_path.display().to_string(),
        CONFIG_STATUS_KEY: current_config.config_load_status.name(),
        CONFIG_KEY_COUNT_KEY: current_config.config_loaded_keys.len(),
        CONFIG_KEYS_KEY: current_config.config_loaded_keys,
        CONFIG_LAST_RELOAD_ERROR_KEY: refusal_text.unwrap_or_default(),
        CONFIG_LAST_RELOAD_APPLY_FAILURE_KEY: last_reload_apply_failure().unwrap_or_default(),
        CONFIG_EDITOR_EXTRA_ARGUMENTS_KEY: redact_arguments(&current_config.editor_extra_arguments),
        CONFIG_LOG_FILE_KEY: log_file,
    });
    if let Some(error_message) = config_error {
        // The configuration in effect is unusable; Python 1.3.x refuses to start in that case.
        report[CONFIG_ERROR_KEY] = json!(error_message);
    }
    report
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::config::load::load_config;
    use crate::config::pinned::StartupSettings;
    use crate::lifecycle::actor::LifecycleActor;
    use crate::tools::executable::ExeFingerprint;

    /// A probe result with the given listening and ping flags and no ping status code.
    fn probe(is_listening: bool, is_ping_ok: bool) -> TransportProbeResult {
        TransportProbeResult {
            is_port_listening: is_listening,
            is_ping_ok,
            ping_status_code: None,
        }
    }

    /// An owned lifecycle status in the given state with nothing else set.
    fn status(editor_state: EditorState) -> LifecycleStatus {
        LifecycleStatus {
            state: editor_state,
            ownership: Ownership::Owned,
            port_occupied_reason: None,
            refusal_kind: None,
            lost_port_outcome: None,
            is_launch_unverified: false,
            launch_generation: 0,
            http_port: 8080,
            peer_generation: 0,
            has_launch_wait_expired: false,
            launch_refusal: None,
            has_live_owned_process: false,
            survivors: Default::default(),
            launched_extra_arguments: None,
        }
    }

    /// Advice facts for a non-guest bridge without a lock file.
    fn facts() -> AdviceFacts {
        AdviceFacts {
            http_port: 8080,
            uproject_path: "P.uproject".to_owned(),
            ..AdviceFacts::default()
        }
    }

    /// Shorthand for the state-based advice.
    fn base(
        lifecycle_status: &LifecycleStatus,
        probe: &TransportProbeResult,
        advice_facts: &AdviceFacts,
    ) -> String {
        base_recommended_action(lifecycle_status, probe, advice_facts)
    }

    #[test]
    fn launched_arguments_pass_through_the_redaction() {
        let arguments = vec!["-Foo=1".to_owned(), "-Bar".to_owned()];
        assert_eq!(redact_arguments(&arguments), arguments);
        assert!(redact_arguments(&[]).is_empty());
    }

    #[test]
    fn a_config_problem_wins_over_everything() {
        let text = recommended_action(
            None,
            &probe(true, true),
            &facts(),
            Some("fix it"),
            ConfigLoadStatus::Loaded,
        );
        assert_eq!(text, "CHECK CONFIGURATION: fix it");
    }

    #[test]
    fn a_missing_lifecycle_asks_for_a_reconnect() {
        let text = recommended_action(
            None,
            &probe(false, false),
            &facts(),
            None,
            ConfigLoadStatus::Loaded,
        );
        assert!(text.contains("Reconnect"));
    }

    #[test]
    fn stopped_gives_the_matching_advice() {
        let stopped = status(EditorState::Stopped);
        assert_eq!(
            base(&stopped, &probe(false, false), &facts()),
            ADVICE_STOPPED
        );
        assert_eq!(
            base(&stopped, &probe(true, true), &facts()),
            ADVICE_STOPPED_BUT_ANSWERING
        );
        let guest = AdviceFacts {
            is_attach_only: true,
            ..facts()
        };
        assert_eq!(
            base(&stopped, &probe(false, false), &guest),
            ADVICE_STOPPED_ATTACH_ONLY
        );
        assert_eq!(
            base(&stopped, &probe(true, true), &guest),
            ADVICE_STOPPED_ATTACH_ONLY_BUT_ANSWERING
        );
    }

    #[test]
    fn a_lock_held_elsewhere_is_reported_while_the_port_is_down() {
        let elsewhere = AdviceFacts {
            is_lock_present: true,
            is_lock_held_by_this_bridge: false,
            ..facts()
        };
        let stopped = status(EditorState::Stopped);
        assert_eq!(
            base(&stopped, &probe(false, false), &elsewhere),
            ADVICE_LOCK_HELD_ELSEWHERE
        );
        assert_ne!(
            base(&stopped, &probe(true, true), &elsewhere),
            ADVICE_LOCK_HELD_ELSEWHERE
        );
    }

    #[test]
    fn a_rejected_ping_is_reported_except_for_401() {
        let running = status(EditorState::Running);
        let rejected = TransportProbeResult {
            is_port_listening: true,
            is_ping_ok: false,
            ping_status_code: Some(403),
        };
        assert_eq!(base(&running, &rejected, &facts()), ADVICE_PING_REJECTED);
        let unauthorized = TransportProbeResult {
            ping_status_code: Some(401),
            ..rejected
        };
        assert_eq!(base(&running, &unauthorized, &facts()), ADVICE_RUNNING);
    }

    #[test]
    fn unresponsive_depends_on_the_port() {
        let unresponsive = status(EditorState::Unresponsive);
        assert_eq!(
            base(&unresponsive, &probe(true, false), &facts()),
            ADVICE_UNRESPONSIVE
        );
        assert_eq!(
            base(&unresponsive, &probe(false, false), &facts()),
            ADVICE_UNRESPONSIVE_PORT_DOWN
        );
    }

    #[test]
    fn starting_past_its_deadline_has_its_own_advice() {
        let mut starting = status(EditorState::Starting);
        assert_eq!(
            base(&starting, &probe(false, false), &facts()),
            ADVICE_STARTING
        );
        starting.has_launch_wait_expired = true;
        assert_eq!(
            base(&starting, &probe(false, false), &facts()),
            fill(ADVICE_STARTING_PAST_DEADLINE, &[("port", "8080")])
        );
    }

    #[test]
    fn crashed_depends_on_who_owns_the_editor() {
        let mut crashed = status(EditorState::Crashed);
        assert_eq!(
            base(&crashed, &probe(false, false), &facts()),
            ADVICE_CRASHED
        );
        crashed.ownership = Ownership::Attached;
        assert_eq!(
            base(&crashed, &probe(false, false), &facts()),
            ADVICE_CRASHED_GUEST
        );
    }

    #[test]
    fn running_follows_the_measurement() {
        let running = status(EditorState::Running);
        assert_eq!(
            base(&running, &probe(false, false), &facts()),
            ADVICE_UNRESPONSIVE_PORT_DOWN
        );
        assert_eq!(
            base(&running, &probe(true, false), &facts()),
            ADVICE_UNRESPONSIVE
        );
        assert_eq!(base(&running, &probe(true, true), &facts()), ADVICE_RUNNING);
    }

    #[test]
    fn a_launch_refusal_is_explained_while_stopped() {
        let mut stopped = status(EditorState::Stopped);
        stopped.launch_refusal = Some(LaunchRefusalReason::RecordUnwritable);
        let text = base(&stopped, &probe(false, false), &facts());
        assert_ne!(text, ADVICE_STOPPED);
    }

    #[test]
    fn a_survivor_of_this_bridge_is_reported_first() {
        let mut stopped = status(EditorState::Stopped);
        stopped.survivors.is_any_running = true;
        stopped.survivors.record_file_path = "rec.json".to_owned();
        let confirmed_text = base(&stopped, &probe(false, false), &facts());
        assert!(confirmed_text.starts_with("CLOSE THE EDITOR"));
        assert!(!confirmed_text.contains("rec.json"));

        stopped.survivors.has_unconfirmed = true;
        let unconfirmed_text = base(&stopped, &probe(false, false), &facts());
        assert!(unconfirmed_text.starts_with(&confirmed_text));
        assert!(unconfirmed_text.contains("rec.json"));
    }

    /// Answer `uaip_get_editor_status` for a bridge with the default configuration and return
    /// the `Result` object of the envelope. `is_exe_replaced` makes the executable look replaced.
    fn status_result(is_exe_replaced: bool) -> Value {
        let current_config = load_config(Path::new("no-such-config-file.json"), &|_: &str| None)
            .expect("a missing config file loads the defaults")
            .config;
        let (actor, lifecycle) = LifecycleActor::new(current_config.clone());
        let startup = StartupSettings::capture(Some(&current_config), &|_: &str| None);
        let mut shared_state =
            Shared::new(lifecycle, current_config, None, startup, PathBuf::new());
        if is_exe_replaced {
            shared_state.exe = ExeFingerprint::replaced_for_tests();
        }

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a current-thread runtime is built");
        let answer = tokio::task::LocalSet::new().block_on(&runtime, async move {
            // The status query is answered by the actor, so it has to run.
            actor.spawn_local();
            run(&Arc::new(shared_state)).await
        });
        let envelope: Value = serde_json::from_str(
            answer["content"][0]["text"]
                .as_str()
                .expect("the answer carries one text content"),
        )
        .expect("the text content is the JSON envelope");
        envelope["Result"].clone()
    }

    #[test]
    fn a_replaced_executable_is_reported_under_its_new_key() {
        let replaced = status_result(true);
        assert_eq!(replaced[EXECUTABLE_REPLACED_KEY], true);
        assert_eq!(replaced[EXECUTABLE_NOTE_KEY], REPLACED_NOTE);
        assert!(replaced.get("ExecutableReplaced").is_none());

        let untouched = status_result(false);
        assert!(untouched.get(EXECUTABLE_REPLACED_KEY).is_none());
        assert!(untouched.get(EXECUTABLE_NOTE_KEY).is_none());
    }

    #[test]
    fn the_config_suffix_is_empty_without_a_note() {
        assert_eq!(
            config_advisory_suffix(ConfigLoadStatus::Loaded, None, None),
            ""
        );
    }

    #[test]
    fn an_apply_failure_adds_a_note() {
        let suffix = config_advisory_suffix(ConfigLoadStatus::Loaded, None, Some("boom"));
        assert!(suffix.contains("NOTE"));
        assert!(suffix.contains("boom"));
    }
}
