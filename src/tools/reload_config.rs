//! `uaip_reload_config`: read `config.json` and the environment again and apply the result.
//!
//! A reload never changes what was fixed at startup (the pinned keys). It may replace the
//! editor path, the project and the extra launch arguments, when the startup configuration
//! allowed it. The editor the bridge launched is asked to exit first, so the next call starts
//! one with the new settings; the reload is applied only when the assessment says it may be.
//!
//! Every refusal happens before anything is changed. The order of the checks is part of the
//! contract: an earlier refusal hides a later one, so a caller always sees the same answer for
//! the same input.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::config::launch_args::{
    find_agent_launch_argument_refusal, find_reload_only_refusals, is_uaip_ini_override_argument,
    validate_editor_extra_arguments, EngineCommandCategory, LaunchArgumentError,
    LaunchArgumentRefusal, ReloadOnlyRefusal,
};
use crate::config::load::{
    config_keys, load_config_from_process_environment, Config, ConfigErrorKind,
    ConfigValidationError,
};
use crate::http::client::HttpClient;
use crate::lifecycle::actor::{LifecycleHandle, LifecycleStatus, ReloadCheck, ReloadPreparation};
use crate::lifecycle::identity::lexical_project_path_key;
use crate::lifecycle::state::{ConfigReloadAssessment, ReloadDeclineKind};
use crate::lifecycle::version_cache::VersionCache;
use crate::log;
use crate::log::redact::register_secret;
use crate::log::untrusted::describe_untrusted_text;
use crate::tools::credentials::next_credentials;
use crate::tools::envelope::{
    bridge_failure, bridge_failure_with, bridge_success, read_uaip_payload, CONTENT_KEY,
    ERROR_CODE_KEY, ERROR_MESSAGE_KEY, INTERNAL_ERROR_CODE, IS_ERROR_KEY, RESULT_KEY, SUCCESS_KEY,
};
use crate::tools::errors::{
    lifecycle_stopped_failure, CONFIG_VALIDATION_ERROR_CODE, NOT_ALLOWED_CODE,
    TOO_MANY_REQUESTS_CODE,
};
use crate::tools::execute::is_modal_dialog_refusal;
use crate::tools::get_editor_status::redact_arguments;
use crate::tools::{lock, Shared};

/// Tool name.
pub(crate) const NAME: &str = "uaip_reload_config";

/// Name the log lines of this tool carry.
const LOGGER: &str = "thin_proxy";

/// Error code of a request whose arguments are invalid.
const INVALID_PARAMS_CODE: &str = "InvalidParams";

/// Error code of a request a policy forbids.
const POLICY_VIOLATION_CODE: &str = "PolicyViolation";

/// Key of the reason a reload was declined: the state of an editor launch, or the category
/// of the argument screening that refused.
const DECLINE_REASON_KEY: &str = "DeclineReason";

/// Request and answer key of the editor path.
const EDITOR_PATH_KEY: &str = "EditorPath";

/// Request and answer key of the project path.
const UPROJECT_PATH_KEY: &str = "UProjectPath";

/// Request and answer key of the extra editor launch arguments.
const EDITOR_EXTRA_ARGUMENTS_KEY: &str = "EditorExtraArgs";

/// Answer key of the message that says what the reload did.
const MESSAGE_KEY: &str = "Message";

/// Answer key of the HTTP port.
const HTTP_PORT_KEY: &str = "HttpPort";

/// Answer key that says whether an editor launch was scheduled.
const EDITOR_RESTART_SCHEDULED_KEY: &str = "EditorRestartScheduled";

/// Key of the result object of a JSON-RPC reply.
const REPLY_RESULT_KEY: &str = "result";

/// Key that names the type of a content item.
const CONTENT_TYPE_KEY: &str = "type";

/// Key of the text of a text content item.
const CONTENT_TEXT_KEY: &str = "text";

/// Type of a content item that carries text.
const TEXT_CONTENT_TYPE: &str = "text";

/// Key of the JSON-RPC version of a request.
const JSONRPC_KEY: &str = "jsonrpc";

/// JSON-RPC version the bridge speaks.
const JSONRPC_VERSION: &str = "2.0";

/// Key of the id of a JSON-RPC request.
const REQUEST_ID_KEY: &str = "id";

/// Key of the method of a JSON-RPC request.
const METHOD_KEY: &str = "method";

/// Method that calls a tool.
const TOOLS_CALL_METHOD: &str = "tools/call";

/// Key of the parameters of a JSON-RPC request.
const PARAMS_KEY: &str = "params";

/// Key of the tool name inside the parameters of a tool call.
const TOOL_NAME_KEY: &str = "name";

/// Key of the arguments inside the parameters of a tool call.
const ARGUMENTS_KEY: &str = "arguments";

/// Name of the tool that executes an editor command.
const EXECUTE_TOOL_NAME: &str = "uaip_execute";

/// Argument key of the command to execute.
const COMMAND_NAME_KEY: &str = "CommandName";

/// Argument key of the parameters of the command.
const COMMAND_PARAMS_KEY: &str = "Params";

/// Argument key of the session id.
const SESSION_ID_KEY: &str = "SessionId";

/// Name of the editor path setting in `config.json`.
const EDITOR_PATH_SETTING: &str = "editor_path";

/// Name of the project path setting in `config.json`.
const UPROJECT_PATH_SETTING: &str = "uproject_path";

/// Name of the scenario setting in `config.json`.
const ENABLE_SCENARIO_SETTING: &str = "enable_scenario";

/// Name of the attended launch setting in `config.json`.
const LAUNCH_ATTENDED_SETTING: &str = "launch_attended";

/// Text of the error that answers a request when the lifecycle is not running.
const LIFECYCLE_STOPPED_TEXT: &str = "The editor lifecycle is not running.";

/// Text of the refusal while another call is running and no editor launch is going on.
const RELOAD_BUSY_TEXT: &str = "Configuration not reloaded; nothing was changed. \
    Another command is still running. Retry once it has finished.";

/// The command that asks the editor to exit.
const SHUTDOWN_EDITOR_COMMAND: &str = "UAIP.Editor.Workspace.ShutdownEditor";

/// Opening shared by every refusal of the reload.
const REFUSAL_OPENER: &str = "Configuration not reloaded; nothing was changed.";

/// Closing of a refusal that is answered as invalid input.
const UNCHANGED_TRAILER: &str = "The configuration already in effect is unchanged.";

/// Advice for an editor this bridge did not launch.
const MANUAL_SHUTDOWN_ADVICE: &str = "If you know an AI-side operation started or restarted that \
    editor, send UAIP.Editor.Workspace.ShutdownEditor with uaip_execute and call \
    uaip_reload_config again once it has succeeded. Otherwise ask whoever owns the editor to close \
    it, or leave the configuration as it is. Calling uaip_reload_config again without that step \
    returns the same refusal.";

/// Appended after the editor's own answer when it refused `ShutdownEditor`.
const EDITOR_REFUSED_NOTE: &str =
    "Configuration not reloaded; the editor refused ShutdownEditor, so nothing was changed.";

/// The launch command is pinned and an argument tried to change it.
const LAUNCH_COMMAND_OVERRIDE_REFUSAL: &str = "editor_path and the extra launch arguments are \
    fixed when the bridge starts. Restart the bridge (reconnect the MCP client) to change them, or \
    set allow_reload_launch_command to true in config.json before starting the bridge.";

/// The project path is pinned and an argument tried to change it.
const PROJECT_SWITCH_OVERRIDE_REFUSAL: &str = "uproject_path is fixed when the bridge starts. To \
    switch projects, set uproject_path in config.json (or UAIP_UPROJECT_PATH) and restart the \
    bridge (reconnect the MCP client), or set allow_reload_project_switch to true in config.json \
    before starting the bridge.";

/// Note added when an extra argument carries a UAIP ini override that was accepted.
const UAIP_INI_OVERRIDE_ACCEPTED_NOTE: &str = "EditorExtraArgs carries a -ini:UAIP: override, \
    accepted because allow_reload_uaip_ini_override was true when the bridge started; the next \
    editor launch reads those UAIP ini settings, including [UAIP.SafetyPolicy] keys.";

/// Note added when the project path carries a UAIP ini override that was accepted.
const UAIP_INI_OVERRIDE_ACCEPTED_UPROJECT_NOTE: &str = "UProjectPath carries a -ini:UAIP: \
    override, accepted because allow_reload_uaip_ini_override was true when the bridge started; \
    the next editor launch reads those UAIP ini settings, including [UAIP.SafetyPolicy] keys.";

/// Note added when a change of the project path was accepted.
const PROJECT_PATH_CHANGE_ACCEPTED_NOTE: &str = "The project path was changed, accepted because \
    allow_reload_project_switch was true when the bridge started; the editor this bridge launches \
    or attaches to next reads the Config/DefaultUAIP.ini of the project that path names, including \
    [UAIP.SafetyPolicy] keys.";

/// Note added when an argument that makes the engine run commands was accepted.
const ENGINE_COMMAND_ARGUMENTS_ACCEPTED_NOTE: &str = "EditorExtraArgs carries an argument that \
    makes the engine run commands or load code at startup (-ExecCmds=, -run=, \
    -ExecutePythonScript=, -ini:..., -Plugin=, -messaging ...), accepted because \
    allow_reload_engine_command_arguments was true when the bridge started; the next editor launch \
    acts on it.";

/// Sentence appended when the new extra arguments apply to the next launch.
const EXTRA_ARGUMENTS_NOTE: &str = " The new EditorExtraArgs apply to that launch.";

/// Sentence appended when the extra arguments changed but this bridge never launches.
const GUEST_EXTRA_ARGUMENTS_NOTE: &str =
    " EditorExtraArgs changed, but this bridge never launches \
    the editor, so they have no effect here.";

/// Message of a reload that stopped the editor.
const EDITOR_STOPPED_MESSAGE: &str =
    "Configuration reloaded. Editor will relaunch on the next tool call.";

/// Message of a reload that found no editor to stop.
const NOTHING_TO_STOP_MESSAGE: &str = "Configuration reloaded. The new launch settings apply when \
    the editor is launched on the next tool call.";

/// Message of a reload that detached a bridge which only attaches.
const GUEST_DETACHED_MESSAGE: &str = "Configuration reloaded. This bridge does not launch or stop \
    the editor. This reload did not stop the editor it was attached to; it only dropped the \
    connection. The next tool call is refused once, and the call after that attaches to the editor \
    answering on its port.";

/// Message of a reload that changed the settings of a bridge which only attaches.
const GUEST_CONFIG_ONLY_MESSAGE: &str = "Configuration reloaded. The new settings apply to the \
    editor this bridge attaches to on the next tool call. If an earlier reload dropped the \
    connection and no tool call has been made since, that call is refused once and the call after \
    it attaches.";

/// Message of a reload that turned attach-only off.
const GUEST_MODE_LEFT_MESSAGE: &str = "Configuration reloaded. attach_only is now off, so this \
    bridge launches the editor with the new settings on the next tool call. This reload did not \
    stop any editor; close one that is still answering on the port first, or the next tool call \
    does not launch a new one.";

/// Message of a reload that turned attach-only on.
const GUEST_MODE_ENTERED_MESSAGE: &str = "Configuration reloaded. attach_only is now on, so this \
    bridge does not launch the editor. The next tool call is refused once, and the call after that \
    attaches to an editor you started yourself.";

/// Message of a reload that only turned attach-only on.
const ATTACH_ONLY_ENABLED_MESSAGE: &str = "Configuration reloaded. attach_only is now on, so this \
    bridge no longer launches the editor. This reload did not stop any editor. The next tool call \
    connects to the editor answering on the port once it is confirmed to be this project's; if \
    none is answering, or that cannot be confirmed, the call is refused and gives the reason.";

/// Message of a reload that only turned attach-only off.
const ATTACH_ONLY_DISABLED_MESSAGE: &str = "Configuration reloaded. attach_only is now off, so \
    this bridge launches the editor again. This reload did not stop any editor. The next tool call \
    uses the editor answering on the port if it is this project's, and launches one only when \
    nothing is answering; if the answerer cannot be confirmed to be this project's editor, the \
    call is refused and gives the reason.";

/// Message of a reload that only changed the extra arguments.
const EXTRA_ARGUMENTS_ONLY_MESSAGE: &str = "Configuration reloaded. EditorExtraArgs changed; they \
    take effect the next time the bridge launches the editor, not in an editor that is already \
    running. To apply them now, run UAIP.Editor.Workspace.ShutdownEditor; the next tool call that \
    needs the editor launches it with them.";

/// What the bridge executable's replacement is answered with. The bridge runs the code it
/// started with, so a configuration can only be judged by that code; a newer executable has
/// to be started before its rules apply.
const EXECUTABLE_REPLACED_REFUSAL: &str = "Bridge files that cannot be reloaded in place have \
    changed on disk (the bridge executable). Restart the MCP bridge (reconnect the MCP server) to \
    apply them. Nothing was changed.";

/// The refusal and the apply failure the latest reload left behind.
static RECORDS: Mutex<ReloadRecords> = Mutex::new(ReloadRecords {
    refusal: None,
    apply_failure: None,
});

/// Where a refused reload's cause lay, which decides what the status answer recommends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefusalSource {
    /// The bridge would not start from `config.json` (and the environment) as it is now.
    ConfigFileContent,

    /// `config.json` changes nothing about the next start; the request's arguments were at
    /// fault.
    RequestArguments,

    /// `config.json` names pinned or startup-only values that differ; they apply on reconnect.
    ConfigFileLaunchChange,

    /// The bridge executable changed on disk since the bridge started.
    BridgeFiles,
}

/// The last refused reload: its text and where the refusal came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReloadRefusal {
    /// The refusal text.
    pub(crate) text: String,

    /// The kind of cause, judged when the reload was refused.
    pub(crate) source: RefusalSource,
}

/// What the status answer reports about reloads.
#[derive(Debug, Default)]
struct ReloadRecords {
    /// The latest refused reload.
    refusal: Option<ReloadRefusal>,

    /// Why the latest reload failed while being applied.
    apply_failure: Option<String>,
}

/// Lock the records of the latest reload, taking the data even from a poisoned lock.
fn records() -> std::sync::MutexGuard<'static, ReloadRecords> {
    RECORDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The latest refused reload, until a reload succeeds.
pub(crate) fn last_reload_refusal() -> Option<ReloadRefusal> {
    records().refusal.clone()
}

/// Why the latest reload failed while being applied, until a reload succeeds.
pub(crate) fn last_reload_apply_failure() -> Option<String> {
    records().apply_failure.clone()
}

/// Remember a refused reload so the status answer can report it.
fn record_refusal(text: &str, refusal_source: RefusalSource) {
    records().refusal = Some(ReloadRefusal {
        text: text.to_owned(),
        source: refusal_source,
    });
}

/// What the caller asked to override.
#[derive(Debug, Default)]
struct Overrides {
    /// The editor path to use, when given.
    editor_path: Option<String>,

    /// The project path to use, when given.
    uproject_path: Option<String>,

    /// The extra launch arguments to use, when given.
    editor_extra_arguments: Option<Vec<String>>,
}

/// A refusal: the error code and the text.
type Refusal = (&'static str, String);

/// Read the override arguments of the request, refusing a value of the wrong type.
fn parse_overrides(arguments: &Value) -> Result<Overrides, Refusal> {
    let invalid = |text: &str| (INVALID_PARAMS_CODE, text.to_owned());
    let mut requested_overrides = Overrides::default();

    if let Some(argument_value) = arguments
        .get(EDITOR_PATH_KEY)
        .filter(|argument_value| !argument_value.is_null())
    {
        let Some(text) = argument_value.as_str() else {
            return Err(invalid("EditorPath must be a string."));
        };
        requested_overrides.editor_path = Some(text.to_owned());
    }

    if let Some(argument_value) = arguments
        .get(UPROJECT_PATH_KEY)
        .filter(|argument_value| !argument_value.is_null())
    {
        let Some(text) = argument_value.as_str() else {
            return Err(invalid("UProjectPath must be a string."));
        };
        requested_overrides.uproject_path = Some(text.to_owned());
    }

    if let Some(argument_value) = arguments
        .get(EDITOR_EXTRA_ARGUMENTS_KEY)
        .filter(|argument_value| !argument_value.is_null())
    {
        let Some(items) = argument_value.as_array() else {
            return Err(invalid("EditorExtraArgs must be an array of strings."));
        };
        let mut extra_arguments = Vec::with_capacity(items.len());
        for item in items {
            let Some(text) = item.as_str() else {
                return Err(invalid("EditorExtraArgs must be an array of strings."));
            };
            extra_arguments.push(text.to_owned());
        }
        requested_overrides.editor_extra_arguments = Some(extra_arguments);
    }
    Ok(requested_overrides)
}

// ----- path comparison ------------------------------------------------------------------

/// What Windows' normal form of a path looks like when only the text is used: separators
/// unified, `.` and `..` folded, case folded. The file system is never touched.
fn windows_normal_form(path: &str) -> String {
    let text = path.replace('/', "\\");
    let characters: Vec<char> = text.chars().collect();
    let has_prefix = text.starts_with("\\\\") || (characters.len() >= 2 && characters[1] == ':');
    let prefix_length = if has_prefix { 2 } else { 0 };
    let prefix: String = characters[..prefix_length].iter().collect();
    let rest: String = characters[prefix_length..].iter().collect();
    let is_rooted = rest.starts_with('\\') && !prefix.starts_with("\\\\");
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('\\') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !is_rooted {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let mut normal = prefix;
    if is_rooted {
        normal.push('\\');
    }
    normal.push_str(&parts.join("\\"));
    if normal.is_empty() {
        normal.push('.');
    }
    normal.to_lowercase()
}

/// Whether two editor paths are the same, comparing the text only.
fn is_same_editor_path(first: &str, second: &str) -> bool {
    windows_normal_form(first) == windows_normal_form(second)
}

/// Whether two project paths count as the same project for the reload's gates: identical
/// texts, or both with a lexical key and the keys match. The value that is adopted is always
/// the spelling already in effect, never the one the caller supplied.
fn is_same_project_path(first: &str, second: &str) -> bool {
    if first == second {
        return true;
    }
    match (
        lexical_project_path_key(first),
        lexical_project_path_key(second),
    ) {
        (Some(first_key), Some(second_key)) => first_key == second_key,
        _ => false,
    }
}

/// The stricter comparison used to report a difference in `config.json`: a report that errs
/// towards "different" never hides a switch of projects.
fn is_same_project_path_strictly(first: &str, second: &str) -> bool {
    first == second || windows_normal_form(first) == windows_normal_form(second)
}

// ----- the state of config.json ---------------------------------------------------------

/// What the next bridge start would do with `config.json` (and the environment) as they are
/// now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct ConfigFileState {
    /// Keys of the required values the next start lacks.
    missing_required: Vec<&'static str>,

    /// The required-values message on one line; `None` when nothing is missing.
    start_problem: Option<String>,

    /// One `<name> (<value>)` item per pinned launch value the file sets differently.
    launch_differences: Vec<String>,

    /// Whether the file names a different, non-empty editor path.
    should_launch_new_executable: bool,

    /// `uproject_path (<value>)` when the file names a different project.
    project_difference: Option<String>,

    /// Startup-only settings the file sets differently from their startup value.
    startup_knob_differences: Vec<&'static str>,
}

impl ConfigFileState {
    /// Whether the file would change anything the next bridge start reads.
    fn has_next_start_change(&self) -> bool {
        !self.launch_differences.is_empty()
            || self.project_difference.is_some()
            || !self.startup_knob_differences.is_empty()
    }
}

/// `<name> (<value>)`; an empty value reads `(not set)`. The value was written by whoever
/// wrote the file, so it is escaped and cut.
fn describe_config_file_value(name: &str, value: &str) -> String {
    if value.is_empty() {
        format!("{name} (not set)")
    } else {
        format!("{name} ({})", describe_untrusted_text(value))
    }
}

/// Work out what the next bridge start would do with `config.json` as it is now.
/// `file_config` is the configuration freshly loaded, with the startup-only settings put back
/// and before any override is applied.
fn assess_config_file_state(
    current_config: &Config,
    file_config: &Config,
    startup_knob_names: &[&'static str],
) -> ConfigFileState {
    let missing_required = file_config.find_missing_required_values();
    let mut start_problem = None;
    if !missing_required.is_empty() {
        if let Err(validation_error) = file_config.validate_required_paths() {
            let collapsed = validation_error
                .message
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !collapsed.is_empty() {
                start_problem = Some(collapsed);
            }
        }
        if start_problem.is_none() {
            start_problem = Some(format!(
                "Required values are not set: {}.",
                missing_required.join(", ")
            ));
        }
    }

    let mut launch_differences = Vec::new();
    let is_editor_path_different = !missing_required.contains(&EDITOR_PATH_SETTING)
        && !is_same_editor_path(&file_config.editor_path, &current_config.editor_path);
    if is_editor_path_different {
        launch_differences.push(describe_config_file_value(
            EDITOR_PATH_SETTING,
            &file_config.editor_path,
        ));
    }
    if file_config.is_scenario_enabled != current_config.is_scenario_enabled {
        launch_differences.push(describe_config_file_value(
            ENABLE_SCENARIO_SETTING,
            &file_config.is_scenario_enabled.to_string(),
        ));
    }
    if file_config.is_launch_attended != current_config.is_launch_attended {
        launch_differences.push(describe_config_file_value(
            LAUNCH_ATTENDED_SETTING,
            &file_config.is_launch_attended.to_string(),
        ));
    }

    let project_difference = (!missing_required.contains(&UPROJECT_PATH_SETTING)
        && !is_same_project_path_strictly(
            &file_config.uproject_path,
            &current_config.uproject_path,
        ))
    .then(|| describe_config_file_value(UPROJECT_PATH_SETTING, &file_config.uproject_path));

    ConfigFileState {
        missing_required,
        start_problem,
        launch_differences,
        should_launch_new_executable: is_editor_path_different
            && !file_config.editor_path.is_empty(),
        project_difference,
        startup_knob_differences: startup_knob_names.to_vec(),
    }
}

/// The sentence about startup-only settings that `config.json` now sets differently.
fn startup_knob_note(names: &[&str]) -> String {
    format!(
        "config.json now sets {} differently from the value the bridge started with; that takes \
            effect only when the bridge restarts (reconnect the MCP client).",
        names.join(", ")
    )
}

/// Which parts of the file state a sentence covers, and whether it belongs to a refusal.
#[derive(Debug, Clone, Copy)]
struct StateTextScope {
    /// Whether the differing launch values are covered.
    should_include_launch: bool,

    /// Whether the differing project path is covered.
    should_include_project: bool,

    /// Whether the differing startup-only settings are covered.
    should_include_startup_knobs: bool,

    /// Whether the sentence belongs to a refusal.
    is_refused: bool,
}

/// The sentences about what the next bridge start would do with `config.json`, or `None` when
/// there is nothing to say.
fn build_config_file_state_text(
    file_state: &ConfigFileState,
    text_scope: StateTextScope,
) -> Option<String> {
    let mut sentences: Vec<String> = Vec::new();
    if let Some(problem) = &file_state.start_problem {
        sentences.push(format!(
            "config.json (with the environment) cannot start the bridge on its next launch: \
                {problem} Fix it before reconnecting."
        ));
    }

    let mut differing_items: Vec<&str> = Vec::new();
    if text_scope.should_include_launch {
        differing_items.extend(file_state.launch_differences.iter().map(String::as_str));
    }
    if text_scope.should_include_project {
        if let Some(difference) = &file_state.project_difference {
            differing_items.push(difference);
        }
    }
    if !differing_items.is_empty() {
        let launch_clause =
            if text_scope.should_include_launch && file_state.should_launch_new_executable {
                " (and launch that executable)"
            } else {
                ""
            };
        let kept_sentence = if text_scope.is_refused {
            ""
        } else {
            " This bridge keeps the values in effect."
        };
        sentences.push(format!(
            "config.json now sets a different {} than the values in effect.{kept_sentence} \
                Reconnecting the MCP client will start the bridge with the new \
                values{launch_clause}; check them before reconnecting.",
            differing_items.join(" and ")
        ));
    }

    if text_scope.should_include_startup_knobs && !file_state.startup_knob_differences.is_empty() {
        sentences.push(startup_knob_note(&file_state.startup_knob_differences));
    }
    (!sentences.is_empty()).then(|| sentences.join(" "))
}

/// Append the refusal wording of the file state to a refusal text, when there is any.
/// `should_omit_start_problem` drops the sentence on a file that cannot start the bridge, for a
/// refusal that already says the same thing.
fn append_config_file_state_to_refusal(
    refusal_text: &str,
    file_state: &ConfigFileState,
    should_omit_start_problem: bool,
) -> String {
    let mut for_text = file_state.clone();
    if should_omit_start_problem {
        for_text.start_problem = None;
    }
    let text_scope = StateTextScope {
        should_include_launch: true,
        should_include_project: true,
        should_include_startup_knobs: true,
        is_refused: true,
    };
    match build_config_file_state_text(&for_text, text_scope) {
        Some(state_text) => format!("{refusal_text} {state_text}"),
        None => refusal_text.to_owned(),
    }
}

/// Where a refusal came from, judged from the state of `config.json`.
fn source_from_config_file_state(file_state: &ConfigFileState) -> RefusalSource {
    if file_state.start_problem.is_some() {
        RefusalSource::ConfigFileContent
    } else if file_state.has_next_start_change() {
        RefusalSource::ConfigFileLaunchChange
    } else {
        RefusalSource::RequestArguments
    }
}

// ----- the pinned values ----------------------------------------------------------------

/// The pinned launch settings as `config.json` sets them now, before any override.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LaunchCommandValues {
    /// The editor path.
    editor_path: String,

    /// Whether the scenario command set is enabled.
    is_scenario_enabled: bool,

    /// Whether the editor is launched attended.
    is_launch_attended: bool,
}

/// What a reload's change to a pinned value means while that value is pinned.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PinnedValueReview {
    /// Whether the value the reload would apply differs from the one in effect.
    is_effective_change: bool,

    /// The sentence about the override arguments, when they name a different value. It never
    /// repeats the argument.
    override_refusal_text: Option<&'static str>,
}

/// Decide whether a reload changes the project path in effect. An empty effective value is
/// not a change here: the required-values check refuses it with its own error.
fn review_project_path_change(
    current_uproject_path: &str,
    file_uproject_path: &str,
    override_uproject_path: &str,
) -> PinnedValueReview {
    let has_override = !override_uproject_path.is_empty();
    let effective = if has_override {
        override_uproject_path
    } else {
        file_uproject_path
    };
    if effective.is_empty() {
        return PinnedValueReview {
            is_effective_change: false,
            override_refusal_text: None,
        };
    }
    let is_override_change =
        has_override && !is_same_project_path(override_uproject_path, current_uproject_path);
    PinnedValueReview {
        is_effective_change: !is_same_project_path(effective, current_uproject_path),
        override_refusal_text: is_override_change.then_some(PROJECT_SWITCH_OVERRIDE_REFUSAL),
    }
}

/// Decide whether a reload changes the pinned launch command. The effective values (an
/// override where one was given, the file's value otherwise) are compared with the
/// configuration in effect. The extra arguments can only come from an override: their other
/// source is the environment, fixed when the process started.
fn review_launch_command_change(
    current_config: &Config,
    file_launch_values: &LaunchCommandValues,
    override_editor_path: &str,
    override_extra_arguments: Option<&[String]>,
) -> PinnedValueReview {
    let effective_editor_path = if override_editor_path.is_empty() {
        file_launch_values.editor_path.as_str()
    } else {
        override_editor_path
    };
    let effective_extra_arguments =
        override_extra_arguments.unwrap_or(&current_config.editor_extra_arguments);
    let has_extra_arguments_changed =
        effective_extra_arguments != current_config.editor_extra_arguments.as_slice();
    let is_effective_change =
        !is_same_editor_path(effective_editor_path, &current_config.editor_path)
            || has_extra_arguments_changed
            || file_launch_values.is_scenario_enabled != current_config.is_scenario_enabled
            || file_launch_values.is_launch_attended != current_config.is_launch_attended;
    let has_override_editor_path_changed = !override_editor_path.is_empty()
        && !is_same_editor_path(override_editor_path, &current_config.editor_path);
    PinnedValueReview {
        is_effective_change,
        override_refusal_text: (has_override_editor_path_changed || has_extra_arguments_changed)
            .then_some(LAUNCH_COMMAND_OVERRIDE_REFUSAL),
    }
}

// ----- screening a project path ---------------------------------------------------------

/// The characters the engine's whitespace test answers true for on Windows. The engine cuts
/// an unquoted command line at them, and the bridge's launcher quotes a value only when it
/// holds an ASCII space or tab.
fn is_engine_whitespace(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{85}' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{180e}'
    )
}

/// Why a project path that could smuggle an argument onto the editor's command line is
/// refused.
struct ProjectPathLaunchRefusal {
    /// The error code of the answer.
    code: &'static str,

    /// The screening category answered as the decline reason, or `None` when no category
    /// names the rule.
    category_name: Option<&'static str>,

    /// The fixed reason. It never contains the path.
    reason: &'static str,
}

/// The refusal of a project path that could smuggle an argument onto the editor's command
/// line, or `None`.
fn find_uproject_path_launch_refusal(path: &str) -> Option<ProjectPathLaunchRefusal> {
    if path.contains('"') {
        return Some(ProjectPathLaunchRefusal {
            code: INVALID_PARAMS_CODE,
            category_name: None,
            reason: "it contains a double quote, which a Windows path cannot hold",
        });
    }
    let characters: Vec<char> = path.chars().collect();
    let has_switch_after_whitespace = characters
        .windows(2)
        .any(|pair| is_engine_whitespace(pair[0]) && (pair[1] == '-' || pair[1] == '/'));
    if has_switch_after_whitespace {
        return Some(ProjectPathLaunchRefusal {
            code: POLICY_VIOLATION_CODE,
            category_name: None,
            reason: "a whitespace character is followed by \"-\" or \"/\", which the engine can \
                read as a switch inside the path",
        });
    }
    let mut pieces = path.split(is_engine_whitespace);
    pieces.next();
    if pieces.any(|word| word.to_lowercase().ends_with("commandlet")) {
        return Some(ProjectPathLaunchRefusal {
            code: POLICY_VIOLATION_CODE,
            category_name: Some(EngineCommandCategory::CommandletLaunch.name()),
            reason: "a word after the first whitespace ends with Commandlet, which the engine can \
                read as the name of a commandlet to run",
        });
    }
    None
}

/// Why a reload's project path did not pass the screening an extra argument gets.
struct ProjectPathScreeningRefusal {
    /// The screening rule that matched, or `None` when the value itself is malformed.
    category: Option<LaunchArgumentRefusal>,

    /// The fixed reason. It never contains the path.
    reason: String,
}

/// Why a reload's project path must not reach the editor's command line, or `None`. The path
/// gets the screening an extra argument gets, with the file-reading switches always refused.
fn find_uproject_path_screening_refusal(
    path: &str,
    should_refuse_uaip_ini_override: bool,
) -> Option<ProjectPathScreeningRefusal> {
    if path.chars().any(char::is_control) {
        return Some(ProjectPathScreeningRefusal {
            category: None,
            reason: "it contains a control character, which cannot be passed on the editor's \
                command line intact"
                .to_owned(),
        });
    }
    find_agent_launch_argument_refusal(path, should_refuse_uaip_ini_override, true).map(
        |(category, reason)| ProjectPathScreeningRefusal {
            category: Some(category),
            reason,
        },
    )
}

/// The one sentence that names every element the reload-only screening refused, and why. It
/// never contains the elements themselves.
fn build_reload_only_refusal_text(refusals: &[ReloadOnlyRefusal]) -> String {
    let element_sentences: Vec<String> = refusals
        .iter()
        .map(|reload_only_refusal| {
            let mut reasons: Vec<String> = Vec::new();
            if let Some(reason) = reload_only_refusal.config_redirect_reason {
                reasons.push(format!("{reason} (no setting allows it)"));
            }
            if let Some(reason) = &reload_only_refusal.engine_command_reason {
                reasons.push(reason.clone());
            }
            format!(
                "element {} was refused: {}",
                reload_only_refusal.element_index,
                reasons.join("; and ")
            )
        })
        .collect();
    format!(
        "EditorExtraArgs was refused: {}.",
        element_sentences.join(". ")
    )
}

/// The refusal of a project switch while the editor this bridge started still runs.
fn build_project_switch_refusal(current_uproject_path: &str) -> String {
    format!(
        "The editor for {} that this bridge started is still running. Call ShutdownEditor (or \
            close it), wait until it has exited, then reload to switch the project.",
        describe_untrusted_text(current_uproject_path)
    )
}

// ----- the answers ----------------------------------------------------------------------

/// The error code and the text of the refusal of an assessment that stops the reload, or
/// `None` for one that proceeds or that is answered with the editor's own answer. A state the
/// caller has to change is `NotAllowed`; one that passes by itself is `TooManyRequests`.
fn describe_assessment_refusal(
    reload_assessment: ConfigReloadAssessment,
) -> Option<(&'static str, String)> {
    let refusal = match reload_assessment {
        ConfigReloadAssessment::NotOwnedResponsive => (
            NOT_ALLOWED_CODE,
            format!(
                "{REFUSAL_OPENER} The running editor was not launched by this bridge, so a \
                    configuration change does not stop it. {MANUAL_SHUTDOWN_ADVICE}"
            ),
        ),
        ConfigReloadAssessment::NotOwnedUnresponsive => (
            NOT_ALLOWED_CODE,
            format!(
                "{REFUSAL_OPENER} The editor is not answering and was not launched by this \
                    bridge, so this bridge cannot stop it. Once whoever owns it has closed it and \
                    the port is free, call uaip_reload_config again. Calling it again before that \
                    returns the same refusal."
            ),
        ),
        ConfigReloadAssessment::UntrackedListener => (
            NOT_ALLOWED_CODE,
            format!(
                "{REFUSAL_OPENER} Something answers on the port of the current configuration, but \
                    this bridge is not connected to it. uaip_get_editor_status shows what the \
                    bridge knows. {MANUAL_SHUTDOWN_ADVICE}"
            ),
        ),
        // A restart is under way and has a deadline, so the same request passes later.
        ConfigReloadAssessment::SelfRestartPending => (
            TOO_MANY_REQUESTS_CODE,
            format!(
                "{REFUSAL_OPENER} The editor is in the middle of a restart and its successor has \
                    not been confirmed yet. The next command checks for the successor. Retry after \
                    a command has reached the restarted editor."
            ),
        ),
        // Waiting alone does not clear this: another command has to verify the process first.
        ConfigReloadAssessment::PeerReplacementUnverified => (
            NOT_ALLOWED_CODE,
            format!(
                "{REFUSAL_OPENER} The process behind the editor port was reported as replaced and \
                    has not been verified yet. The next command verifies it. Retry after a command \
                    has reached the editor."
            ),
        ),
        ConfigReloadAssessment::GuestDetached
        | ConfigReloadAssessment::GuestConfigOnly
        | ConfigReloadAssessment::EditorStopped
        | ConfigReloadAssessment::EditorRefused
        | ConfigReloadAssessment::NothingToStop => return None,
    };
    Some(refusal)
}

/// The answer for an assessment that stopped the reload. `editor_reply` is the editor's own
/// answer to `ShutdownEditor`, forwarded when it refused.
fn build_reload_refusal(
    reload_assessment: ConfigReloadAssessment,
    editor_reply: Option<&Value>,
) -> Value {
    if reload_assessment == ConfigReloadAssessment::EditorRefused {
        return editor_refusal_result(editor_reply);
    }
    match describe_assessment_refusal(reload_assessment) {
        Some((code, text)) => bridge_failure(code, &text),
        // Only an assessment that lets the reload proceed has no refusal, and the caller does
        // not ask for one then.
        None => bridge_failure(INTERNAL_ERROR_CODE, REFUSAL_OPENER),
    }
}

/// The editor's own refusal with the bridge's note appended. The editor's content stays
/// first, so a client that reads the first part sees the editor's JSON unchanged.
fn editor_refusal_result(editor_reply: Option<&Value>) -> Value {
    let mut content: Vec<Value> = editor_reply
        .and_then(|reply| reply.get(REPLY_RESULT_KEY))
        .and_then(|result| result.get(CONTENT_KEY))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    content.push(json!({
        (CONTENT_TYPE_KEY): TEXT_CONTENT_TYPE,
        (CONTENT_TEXT_KEY): EDITOR_REFUSED_NOTE,
    }));
    json!({(CONTENT_KEY): content, (IS_ERROR_KEY): true})
}

/// The message of a reload that stopped the editor, found none to stop, or ran as a guest.
/// `is_attach_only` belongs to the configuration the reload applied, while the assessment was
/// made under the one before it; the message says what the next tool call does.
fn build_reload_success_message(
    reload_assessment: ConfigReloadAssessment,
    has_extra_arguments_changed: bool,
    is_attach_only: bool,
) -> Option<String> {
    if !reload_assessment.should_proceed() {
        return None;
    }
    let is_guest_assessment = matches!(
        reload_assessment,
        ConfigReloadAssessment::GuestDetached | ConfigReloadAssessment::GuestConfigOnly
    );
    let mut message = if is_guest_assessment && is_attach_only {
        if reload_assessment == ConfigReloadAssessment::GuestDetached {
            GUEST_DETACHED_MESSAGE
        } else {
            GUEST_CONFIG_ONLY_MESSAGE
        }
    } else if is_guest_assessment {
        GUEST_MODE_LEFT_MESSAGE
    } else if is_attach_only {
        GUEST_MODE_ENTERED_MESSAGE
    } else if reload_assessment == ConfigReloadAssessment::EditorStopped {
        EDITOR_STOPPED_MESSAGE
    } else {
        NOTHING_TO_STOP_MESSAGE
    }
    .to_owned();
    if has_extra_arguments_changed {
        message.push_str(if is_attach_only {
            GUEST_EXTRA_ARGUMENTS_NOTE
        } else {
            EXTRA_ARGUMENTS_NOTE
        });
    }
    Some(message)
}

/// What the reload decided, for the answer.
#[derive(Debug, Clone, Copy)]
struct ReloadOutcome {
    /// `None` for a reload that needed no fresh editor.
    reload_assessment: Option<ConfigReloadAssessment>,

    /// Whether the new settings need a fresh editor.
    is_editor_restart_needed: bool,

    /// Whether the extra launch arguments changed.
    has_extra_arguments_changed: bool,

    /// Whether `attach_only` changed.
    has_attach_only_changed: bool,
}

/// The message of an applied reload that says what the next tool call does.
fn build_reload_message(applied_config: &Config, reload_outcome: ReloadOutcome) -> String {
    if let Some(reload_assessment) = reload_outcome.reload_assessment {
        if let Some(message) = build_reload_success_message(
            reload_assessment,
            reload_outcome.has_extra_arguments_changed,
            applied_config.is_attach_only,
        ) {
            return message;
        }
    }
    let args_note = if applied_config.is_attach_only {
        GUEST_EXTRA_ARGUMENTS_NOTE
    } else {
        EXTRA_ARGUMENTS_NOTE
    };
    if reload_outcome.has_attach_only_changed && !reload_outcome.is_editor_restart_needed {
        let mut message = if applied_config.is_attach_only {
            ATTACH_ONLY_ENABLED_MESSAGE
        } else {
            ATTACH_ONLY_DISABLED_MESSAGE
        }
        .to_owned();
        if reload_outcome.has_extra_arguments_changed {
            message.push_str(args_note);
        }
        message
    } else if reload_outcome.is_editor_restart_needed {
        let mut message = EDITOR_STOPPED_MESSAGE.to_owned();
        if reload_outcome.has_extra_arguments_changed {
            message.push_str(EXTRA_ARGUMENTS_NOTE);
        }
        message
    } else if reload_outcome.has_extra_arguments_changed && applied_config.is_attach_only {
        format!("Configuration reloaded.{GUEST_EXTRA_ARGUMENTS_NOTE}")
    } else if reload_outcome.has_extra_arguments_changed {
        EXTRA_ARGUMENTS_ONLY_MESSAGE.to_owned()
    } else {
        "Configuration reloaded. Launch parameters unchanged; no restart needed.".to_owned()
    }
}

/// The answer of a reload that was applied. `applied_config` is the configuration that was
/// applied.
fn build_reload_response(
    applied_config: &Config,
    reload_outcome: ReloadOutcome,
    notes: &[String],
) -> Value {
    let mut message = build_reload_message(applied_config, reload_outcome);
    for note in notes {
        message.push(' ');
        message.push_str(note);
    }
    let is_restart_scheduled = match reload_outcome.reload_assessment {
        Some(reload_assessment) if reload_assessment.should_proceed() => {
            !applied_config.is_attach_only
        }
        _ => reload_outcome.is_editor_restart_needed,
    };
    bridge_success(json!({
        (MESSAGE_KEY): message,
        (EDITOR_PATH_KEY): applied_config.editor_path,
        (UPROJECT_PATH_KEY): applied_config.uproject_path,
        (HTTP_PORT_KEY): applied_config.http_port,
        (EDITOR_EXTRA_ARGUMENTS_KEY): redact_arguments(&applied_config.editor_extra_arguments),
        (EDITOR_RESTART_SCHEDULED_KEY): is_restart_scheduled,
    }))
}

// ----- the editor's exit ----------------------------------------------------------------

/// Whether a `ShutdownEditor` answer is the editor's own refusal that the reload must give
/// up on. Only a readable payload with `Success` false counts, and a refusal caused by a
/// modal dialog does not: the editor cannot exit while a dialog holds its game thread, so the
/// reload stops the process it owns instead, as it does when the editor never answers. A
/// dropped connection, a timeout and an unreadable answer are not refusals either.
fn is_exit_refusal(reply: &Value) -> bool {
    let Some(payload) = read_uaip_payload(reply) else {
        return false;
    };
    if payload.get(SUCCESS_KEY).is_none() {
        return false;
    }

    if is_modal_dialog_refusal(Some(&payload)) {
        log::warning(
            LOGGER,
            "ShutdownEditor for a config reload was refused because a modal dialog blocks the \
                editor.",
        );
        return false;
    }

    if payload.get(SUCCESS_KEY) == Some(&Value::Bool(false)) {
        log::warning(
            LOGGER,
            &format!(
                "ShutdownEditor for a config reload was refused by the editor ({}): {}",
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
        return true;
    }
    false
}

/// How the editor answered the request to exit.
struct ExitAnswer {
    /// Whether it refused.
    is_refused: bool,

    /// Its answer, kept only when it refused.
    refusal_reply: Option<Value>,
}

/// Ask the editor the bridge launched to exit. The lifecycle records the intentional
/// shutdown itself once the answer says the editor did not refuse.
async fn request_editor_exit(shared_state: &Shared, current_config: &Config) -> ExitAnswer {
    let http_client = HttpClient::new(current_config.http_port, shared_state.session_id.clone());
    let call_id = shared_state
        .next_call_id
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let body = json!({
        (JSONRPC_KEY): JSONRPC_VERSION,
        (REQUEST_ID_KEY): call_id,
        (METHOD_KEY): TOOLS_CALL_METHOD,
        (PARAMS_KEY): {
            (TOOL_NAME_KEY): EXECUTE_TOOL_NAME,
            (ARGUMENTS_KEY): {
                (COMMAND_NAME_KEY): SHUTDOWN_EDITOR_COMMAND,
                (COMMAND_PARAMS_KEY): {},
                (SESSION_ID_KEY): shared_state.session_id,
            },
        },
    });
    let bridge_credentials = next_credentials(current_config).await;
    // The handshake budget: an editor asked to exit answers within a tick or drops the
    // connection.
    let timeout = Duration::from_secs(current_config.handshake_timeout_seconds);
    match http_client
        .post_mcp(&body, bridge_credentials, timeout)
        .await
    {
        Ok(reply) => {
            let is_refused = is_exit_refusal(&reply);
            ExitAnswer {
                is_refused,
                refusal_reply: is_refused.then_some(reply),
            }
        }
        // A dropped connection is the editor going away; any other failure leaves the
        // reload to stop the process it owns by handle.
        Err(_) => ExitAnswer {
            is_refused: false,
            refusal_reply: None,
        },
    }
}

// ----- the reload -----------------------------------------------------------------------

/// An answer that declines the request with `code` and `text`; nothing is recorded.
fn decline(code: &str, text: &str) -> Value {
    bridge_failure(code, text)
}

/// The editor path a reload adopts. Omitting `EditorPath` keeps the value in effect; a
/// different value in the file is reported by the file-state notes and takes effect only when
/// the bridge restarts. Only when no value is in effect (the bridge started without one) does
/// the file's value stand.
fn resolve_editor_path(override_path: &str, current_path: &str, file_path: &str) -> String {
    if !override_path.is_empty() {
        return override_path.to_owned();
    }
    if !current_path.is_empty() {
        return current_path.to_owned();
    }
    file_path.to_owned()
}

/// The configuration whose launch command and project path count as the ones in effect.
///
/// A bridge that could not load its configuration at startup runs on stand-in defaults, which
/// nobody chose. Compared with those, every repaired configuration would be a change the
/// startup settings do not allow, so the first configuration that loads (`loaded_config`, with
/// the startup-only settings put back) is the base instead: the values a restart would read.
/// The arguments of the request are still compared with it.
///
/// A bridge whose configuration loaded but lacked a required path did start with values somebody
/// chose. Those stay the base, and only the missing paths are taken from the file, so that
/// supplying them is not a change while everything else is still held to its startup value.
fn select_comparison_base(
    running_config: &Config,
    loaded_config: &Config,
    config_error: Option<&ConfigValidationError>,
) -> Config {
    match config_error.map(|validation_error| validation_error.kind) {
        None => running_config.clone(),
        Some(ConfigErrorKind::MissingRequired) => {
            let mut comparison_base = running_config.clone();
            for missing_key in running_config.find_missing_required_values() {
                match missing_key {
                    config_keys::EDITOR_PATH => {
                        comparison_base.editor_path = loaded_config.editor_path.clone();
                    }
                    _ => comparison_base.uproject_path = loaded_config.uproject_path.clone(),
                }
            }
            comparison_base
        }
        Some(_) => loaded_config.clone(),
    }
}

/// The refusal of a reload while an editor launch is going on. It carries its own
/// `Result.DeclineReason` and is not recorded: it is a state of the editor, not a problem
/// with the configuration.
fn decline_for_launch(decline_kind: ReloadDeclineKind) -> Value {
    let mut extra = Map::new();
    extra.insert(
        RESULT_KEY.to_owned(),
        json!({ (DECLINE_REASON_KEY): decline_kind.name() }),
    );
    bridge_failure_with(decline_kind.error_code(), decline_kind.message(), extra)
}

/// The refusal of a reload while another call is running. A launch or restart that call waits
/// for is named; anything else is only busy. Not recorded, like [`decline_for_launch`].
async fn decline_while_busy(shared_state: &Shared) -> Value {
    match shared_state.lifecycle.check_reload().await {
        None => lifecycle_stopped_failure(LIFECYCLE_STOPPED_TEXT),
        Some(ReloadCheck::Declined(decline_kind)) => decline_for_launch(decline_kind),
        Some(ReloadCheck::Allowed) => bridge_failure(TOO_MANY_REQUESTS_CODE, RELOAD_BUSY_TEXT),
    }
}

/// A refusal that changed nothing: recorded, then answered with `code`.
fn refuse_without_changes(code: &str, text: &str, refusal_source: RefusalSource) -> Value {
    record_refusal(text, refusal_source);
    bridge_failure(code, text)
}

/// A refusal of values that did not pass validation (`code` says whose values they are):
/// recorded without the trailer, answered with it.
fn reject_as_invalid(code: &str, text: &str, refusal_source: RefusalSource) -> Value {
    record_refusal(text, refusal_source);
    bridge_failure(code, &format!("{text} {UNCHANGED_TRAILER}"))
}

/// A refusal by the argument screening, which is a policy of the bridge: recorded as
/// `recorded_text`, answered with `answered_text` and the refusing category in
/// `Result.DeclineReason`.
fn refuse_by_screening(
    recorded_text: &str,
    answered_text: &str,
    category_name: &str,
    refusal_source: RefusalSource,
) -> Value {
    record_refusal(recorded_text, refusal_source);
    let mut extra = Map::new();
    extra.insert(
        RESULT_KEY.to_owned(),
        json!({ (DECLINE_REASON_KEY): category_name }),
    );
    bridge_failure_with(POLICY_VIOLATION_CODE, answered_text, extra)
}

/// Whether a project switch may go on: the project lock is kept while a process this bridge
/// launched (or took over from an earlier bridge's record) may still run. A record read from
/// another bridge that holds the lock does not count.
fn can_change_project(lifecycle_status: &LifecycleStatus) -> bool {
    !(lifecycle_status.has_live_owned_process || lifecycle_status.survivors.is_any_running)
}

/// The configuration passed its checks but the lifecycle could not take it, so the failure is
/// recorded as an apply failure (replacing an earlier refusal) and answered as an internal
/// error.
fn decline_apply_failure() -> Value {
    {
        let mut recorded = records();
        recorded.refusal = None;
        recorded.apply_failure = Some(LIFECYCLE_STOPPED_TEXT.to_owned());
    }
    lifecycle_stopped_failure(LIFECYCLE_STOPPED_TEXT)
}

/// While alive, keeps the health poll from running: it takes a request's place, so an editor
/// asked to exit is not mistaken for a crash.
struct PollSuspension<'a> {
    /// The lifecycle whose poll is suspended.
    lifecycle: &'a LifecycleHandle,
}

impl<'a> PollSuspension<'a> {
    /// Suspend the poll of `lifecycle` until the returned guard is dropped.
    fn begin(lifecycle: &'a LifecycleHandle) -> Self {
        lifecycle.request_started();
        Self { lifecycle }
    }
}

impl Drop for PollSuspension<'_> {
    fn drop(&mut self) {
        self.lifecycle.request_finished();
    }
}

/// Answer `uaip_reload_config`.
pub(crate) async fn run(shared_state: &Arc<Shared>, arguments: &Value) -> Value {
    let requested_overrides = match parse_overrides(arguments) {
        Ok(requested_overrides) => requested_overrides,
        Err((code, text)) => return decline(code, &text),
    };
    let gate = shared_state.reload_gate.try_write().ok();
    reload(shared_state, requested_overrides, gate.is_some()).await
}

/// Apply a reload: read the configuration again, judge it, and adopt it when every check
/// passes.
///
/// Without exclusive access (`is_exclusive` is false) another call is still running: the
/// configuration is judged all the same, so that its own refusals come first, and the reload
/// is then declined instead of waiting for that call.
async fn reload(
    shared_state: &Shared,
    requested_overrides: Overrides,
    is_exclusive: bool,
) -> Value {
    let pinned = &shared_state.startup.pinned;
    let running = shared_state.configured_snapshot();

    // Checked before the file is read: the running code judges the file, and an executable
    // that was replaced may judge it differently once it runs.
    if shared_state.exe.is_replaced() {
        return refuse_without_changes(
            NOT_ALLOWED_CODE,
            EXECUTABLE_REPLACED_REFUSAL,
            RefusalSource::BridgeFiles,
        );
    }

    let loaded = match load_config_from_process_environment(&shared_state.config_path) {
        Ok(loaded) => loaded,
        Err(config_error) => {
            // The configuration in effect (or the fail-closed state) stays as it is.
            return reject_as_invalid(
                CONFIG_VALIDATION_ERROR_CODE,
                &config_error.message,
                RefusalSource::ConfigFileContent,
            );
        }
    };
    let mut new_config = loaded.config;
    register_secret(new_config.role_token.expose());

    // The settings read only at startup are put back at once, so nothing below can see what
    // the file says now.
    let changed_startup_knobs = pinned.apply(&mut new_config);
    let mut notes: Vec<String> = Vec::new();
    if !changed_startup_knobs.is_empty() {
        notes.push(startup_knob_note(&changed_startup_knobs));
    }

    let config_error = shared_state.current_config_error();
    let has_config_error = config_error.is_some();
    let current = select_comparison_base(&running, &new_config, config_error.as_ref());

    // Assessed before the overrides, so the values the file itself holds are compared.
    let file_state = assess_config_file_state(&current, &new_config, &changed_startup_knobs);
    let file_launch = LaunchCommandValues {
        editor_path: new_config.editor_path.clone(),
        is_scenario_enabled: new_config.is_scenario_enabled,
        is_launch_attended: new_config.is_launch_attended,
    };
    let file_uproject_path = new_config.uproject_path.clone();
    let state_source = source_from_config_file_state(&file_state);

    let override_editor_path = requested_overrides.editor_path.as_deref().unwrap_or("");
    let override_uproject_path = requested_overrides.uproject_path.as_deref().unwrap_or("");
    let has_override_uproject_path = !override_uproject_path.is_empty();
    new_config.editor_path = resolve_editor_path(
        override_editor_path,
        &current.editor_path,
        &new_config.editor_path,
    );
    if has_override_uproject_path {
        if let Some(screening_refusal) = find_uproject_path_screening_refusal(
            override_uproject_path,
            !pinned.is_reload_uaip_ini_override_allowed,
        ) {
            let message = append_config_file_state_to_refusal(
                &format!("UProjectPath was refused: {}.", screening_refusal.reason),
                &file_state,
                false,
            );
            // A screening rule is a policy. A malformed value is only invalid input.
            if let Some(category) = screening_refusal.category {
                return refuse_by_screening(
                    &message,
                    &format!("{message} {UNCHANGED_TRAILER}"),
                    category.name(),
                    state_source,
                );
            }
            return reject_as_invalid(INVALID_PARAMS_CODE, &message, state_source);
        }
        new_config.uproject_path = override_uproject_path.to_owned();
    }

    // Replaces the extra arguments wholesale; omitting it keeps the ones in effect, since
    // their only other source is the environment and falling back would undo an earlier reload.
    match &requested_overrides.editor_extra_arguments {
        Some(requested_extra_arguments) => {
            if let Err(validation_error) = validate_editor_extra_arguments(
                requested_extra_arguments,
                !pinned.is_reload_uaip_ini_override_allowed,
                true,
            ) {
                let message = append_config_file_state_to_refusal(
                    &format!("EditorExtraArgs was refused: {validation_error}."),
                    &file_state,
                    false,
                );
                // A screening rule is a policy. A malformed value, or a repeated flag the
                // bridge passes itself, is only invalid input.
                if let LaunchArgumentError::Refused { category, .. } = validation_error {
                    return refuse_by_screening(
                        &message,
                        &format!("{message} {UNCHANGED_TRAILER}"),
                        category.name(),
                        state_source,
                    );
                }
                return reject_as_invalid(INVALID_PARAMS_CODE, &message, state_source);
            }
            if pinned.is_reload_uaip_ini_override_allowed
                && requested_extra_arguments
                    .iter()
                    .any(|argument| is_uaip_ini_override_argument(argument))
            {
                notes.push(UAIP_INI_OVERRIDE_ACCEPTED_NOTE.to_owned());
            }
            new_config.editor_extra_arguments = requested_extra_arguments.clone();
        }
        None => new_config.editor_extra_arguments = current.editor_extra_arguments.clone(),
    }

    // The pinned launch command and project path are judged here, before anything decides on
    // a restart: past that point the refusal could no longer say that nothing was changed.
    let launch_review = (!pinned.is_reload_launch_command_allowed).then(|| {
        review_launch_command_change(
            &current,
            &file_launch,
            override_editor_path,
            requested_overrides.editor_extra_arguments.as_deref(),
        )
    });
    let project_review = (!pinned.is_reload_project_switch_allowed).then(|| {
        review_project_path_change(
            &current.uproject_path,
            &file_uproject_path,
            override_uproject_path,
        )
    });
    let reviews: Vec<&PinnedValueReview> =
        launch_review.iter().chain(project_review.iter()).collect();
    if reviews
        .iter()
        .any(|pinned_review| pinned_review.is_effective_change)
    {
        let mut parts = vec![REFUSAL_OPENER];
        parts.extend(
            reviews
                .iter()
                .filter_map(|pinned_review| pinned_review.override_refusal_text),
        );
        return refuse_without_changes(
            POLICY_VIOLATION_CODE,
            &append_config_file_state_to_refusal(&parts.join(" "), &file_state, false),
            state_source,
        );
    }

    // What only a reload refuses, judged after the launch-command gate so that the answer of
    // a reload that gate refuses never changes.
    if let Some(requested_extra_arguments) = &requested_overrides.editor_extra_arguments {
        let mut unchanged: HashMap<String, usize> = HashMap::new();
        for editor_extra_argument in &current.editor_extra_arguments {
            *unchanged.entry(editor_extra_argument.clone()).or_insert(0) += 1;
        }
        let screening = find_reload_only_refusals(
            requested_extra_arguments,
            &unchanged,
            &current.editor_extra_arguments,
            pinned.is_reload_engine_command_arguments_allowed,
        );
        if let Some(first_refusal) = screening.refusals.first() {
            let text = format!(
                "{REFUSAL_OPENER} {}",
                build_reload_only_refusal_text(&screening.refusals)
            );
            let message = append_config_file_state_to_refusal(&text, &file_state, false);
            return refuse_by_screening(
                &message,
                &message,
                first_refusal.category_name(),
                state_source,
            );
        }
        if !screening.accepted_engine_command_indexes.is_empty() {
            notes.push(ENGINE_COMMAND_ARGUMENTS_ACCEPTED_NOTE.to_owned());
        }
    }

    if has_override_uproject_path
        && !is_same_project_path(override_uproject_path, &current.uproject_path)
    {
        if let Some(launch_refusal) = find_uproject_path_launch_refusal(override_uproject_path) {
            let text = format!(
                "{REFUSAL_OPENER} UProjectPath was refused: {}.",
                launch_refusal.reason
            );
            let message = append_config_file_state_to_refusal(&text, &file_state, false);
            if let Some(category_name) = launch_refusal.category_name {
                return refuse_by_screening(&message, &message, category_name, state_source);
            }
            return refuse_without_changes(launch_refusal.code, &message, state_source);
        }
    }

    // A reload that goes through still says when the file cannot start the bridge, and warns
    // about the pinned values it sets differently, for the groups whose setting is false.
    let warning_scope = StateTextScope {
        should_include_launch: !pinned.is_reload_launch_command_allowed,
        should_include_project: !pinned.is_reload_project_switch_allowed,
        should_include_startup_knobs: false,
        is_refused: false,
    };
    if let Some(warning) = build_config_file_state_text(&file_state, warning_scope) {
        notes.push(warning);
    }

    if launch_review.is_some() {
        // Equal values may still differ in spelling, and the launch keeps the spelling it
        // started with.
        new_config.editor_path = current.editor_path.clone();
        new_config.editor_extra_arguments = current.editor_extra_arguments.clone();
        new_config.is_scenario_enabled = current.is_scenario_enabled;
        new_config.is_launch_attended = current.is_launch_attended;
    }

    // An empty effective value is left empty for the required-values check to refuse. A value
    // judged the same project as the one in effect takes the spelling in effect, so the
    // comparison's leniency can never adopt a different name.
    let effective_uproject_path = if has_override_uproject_path {
        override_uproject_path
    } else {
        file_uproject_path.as_str()
    };
    let mut is_project_path_switched = false;
    if !effective_uproject_path.is_empty() {
        if is_same_project_path(effective_uproject_path, &current.uproject_path) {
            new_config.uproject_path = current.uproject_path.clone();
        } else {
            new_config.uproject_path = effective_uproject_path.to_owned();
            is_project_path_switched = true;
        }
    }
    if is_project_path_switched
        && has_override_uproject_path
        && pinned.is_reload_uaip_ini_override_allowed
        && is_uaip_ini_override_argument(override_uproject_path)
    {
        notes.push(UAIP_INI_OVERRIDE_ACCEPTED_UPROJECT_NOTE.to_owned());
    }
    if is_project_path_switched {
        notes.push(PROJECT_PATH_CHANGE_ACCEPTED_NOTE.to_owned());
    }

    // The same check a start makes: what is checked is what would be adopted.
    if let Err(required_paths_error) = new_config.validate_required_paths() {
        let is_missing_set_same_as_file = {
            let mut final_missing = new_config.find_missing_required_values();
            let mut file_missing = file_state.missing_required.clone();
            final_missing.sort_unstable();
            file_missing.sort_unstable();
            final_missing == file_missing
        };
        let message = append_config_file_state_to_refusal(
            &required_paths_error.message,
            &file_state,
            is_missing_set_same_as_file,
        );
        // An empty argument counts as omitted, so a missing value is always the configuration's.
        return reject_as_invalid(CONFIG_VALIDATION_ERROR_CODE, &message, state_source);
    }
    // The per-project files (token files, endpoint descriptor) are derived from the project
    // path and the role name each time they are read, so they follow the values adopted here.

    // The project lock is per project. Switching while the process this bridge launched may
    // still run would keep the old project's lock and leave the new one's held by nobody.
    if new_config.uproject_path != current.uproject_path {
        let Some(lifecycle_status) = shared_state.lifecycle.status().await else {
            return lifecycle_stopped_failure(LIFECYCLE_STOPPED_TEXT);
        };
        if !can_change_project(&lifecycle_status) {
            let text = format!(
                "{REFUSAL_OPENER} {}",
                build_project_switch_refusal(&current.uproject_path)
            );
            return refuse_without_changes(
                POLICY_VIOLATION_CODE,
                &append_config_file_state_to_refusal(&text, &file_state, false),
                state_source,
            );
        }
    }

    if !is_exclusive {
        return decline_while_busy(shared_state).await;
    }

    let is_editor_restart_needed = running.editor_path != new_config.editor_path
        || running.uproject_path != new_config.uproject_path
        || running.configured_http_port != new_config.configured_http_port
        || running.is_scenario_enabled != new_config.is_scenario_enabled
        || running.is_launch_attended != new_config.is_launch_attended;
    // Not part of the restart decision: extra arguments are typically changed to prepare the
    // next launch, and stopping a running editor would discard the session open in it.
    let has_extra_arguments_changed =
        running.editor_extra_arguments != new_config.editor_extra_arguments;
    // Switching it stops nothing; kept so the answer can say what it means for the next call.
    let has_attach_only_changed = running.is_attach_only != new_config.is_attach_only;

    // Declared before anything is asked of the lifecycle, and dropped after the new
    // configuration is handed over.
    let _launch_hold = shared_state.lifecycle.release_launches_on_drop();
    let mut reload_assessment: Option<ConfigReloadAssessment> = None;
    let mut editor_reply: Option<Value> = None;
    // Without a usable configuration no call was forwarded and nothing was launched, so there is
    // no editor to stop. The port of the stand-in defaults was chosen by nobody: whatever
    // listens there says nothing about this reload.
    if is_editor_restart_needed && !has_config_error {
        // Held until the reload is over, so the poll does not take the exit for a crash.
        let _suspension = PollSuspension::begin(&shared_state.lifecycle);
        let Some(preparation) = shared_state.lifecycle.prepare_config_reload().await else {
            return decline_apply_failure();
        };
        let assessed = match preparation {
            ReloadPreparation::Declined(decline_kind) => {
                return decline_for_launch(decline_kind);
            }
            ReloadPreparation::Assessed(assessed) => assessed,
            ReloadPreparation::NeedsEditorExit => {
                let answer = request_editor_exit(shared_state, &running).await;
                editor_reply = answer.refusal_reply;
                match shared_state
                    .lifecycle
                    .finish_reload_exit(answer.is_refused)
                    .await
                {
                    Some(assessed) => assessed,
                    None => return decline_apply_failure(),
                }
            }
        };
        if !assessed.should_proceed() {
            // The last refusal is not changed: the assessment is a state of the editor, not a
            // problem with the configuration.
            return build_reload_refusal(assessed, editor_reply.as_ref());
        }
        reload_assessment = Some(assessed);
    } else {
        match shared_state.lifecycle.check_reload().await {
            None => return decline_apply_failure(),
            Some(ReloadCheck::Declined(decline_kind)) => {
                return decline_for_launch(decline_kind);
            }
            Some(ReloadCheck::Allowed) => {}
        }
        if is_editor_restart_needed {
            reload_assessment = Some(ConfigReloadAssessment::NothingToStop);
        }
    }

    shared_state.lifecycle.reload_applied(new_config.clone());
    log::info(LOGGER, "The configuration was reloaded.");
    *lock(&shared_state.config) = new_config.clone();
    *lock(&shared_state.config_error) = None;
    *lock(&shared_state.version_cache) = VersionCache::new();
    {
        let mut recorded = records();
        recorded.refusal = None;
        recorded.apply_failure = None;
    }
    // The level applies exactly as it does at a start.
    log::set_level(log::Level::from_setting(&new_config.log_level));

    build_reload_response(
        &new_config,
        ReloadOutcome {
            reload_assessment,
            is_editor_restart_needed,
            has_extra_arguments_changed,
            has_attach_only_changed,
        },
        &notes,
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::config::pinned::StartupSettings;
    use crate::lifecycle::actor::{LifecycleActor, SurvivorStatus};
    use crate::lifecycle::state::{EditorState, Ownership};
    use crate::tools::executable::ExeFingerprint;

    /// A reply of the editor whose single text content is `payload`.
    fn reply_with(payload: &Value) -> Value {
        json!({"result": {"content": [{"type": "text", "text": payload.to_string()}]}})
    }

    /// Held by the tests that write or read the records of the latest reload, which are shared
    /// by the whole process.
    static RECORDS_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// An extra argument value that no answer may repeat.
    const ARGUMENT_VALUE: &str = "screened-argument-value";

    /// A bridge that allows a reload to change the launch command and the project, so that the
    /// screening of the arguments is what decides.
    fn reloadable_bridge() -> Shared {
        let mut current_config = base_config();
        current_config.is_reload_launch_command_allowed = true;
        current_config.is_reload_project_switch_allowed = true;
        let (_actor, lifecycle) = LifecycleActor::new(current_config.clone());
        let startup = StartupSettings::capture(Some(&current_config), &|_: &str| None);
        Shared::new(
            lifecycle,
            current_config,
            None,
            startup,
            PathBuf::from("no-such-config-file.json"),
        )
    }

    /// The payload answered to a reload that carries `extra_arguments`.
    fn reload_with_arguments(shared_state: &Shared, extra_arguments: &[&str]) -> Value {
        let requested_overrides = Overrides {
            editor_extra_arguments: Some(
                extra_arguments
                    .iter()
                    .map(|extra_argument| (*extra_argument).to_owned())
                    .collect(),
            ),
            ..Overrides::default()
        };
        reload_with_overrides(shared_state, requested_overrides)
    }

    /// The payload answered to a reload that carries `uproject_path`.
    fn reload_with_uproject_path(shared_state: &Shared, uproject_path: &str) -> Value {
        let requested_overrides = Overrides {
            uproject_path: Some(uproject_path.to_owned()),
            ..Overrides::default()
        };
        reload_with_overrides(shared_state, requested_overrides)
    }

    /// The payload answered to a reload that carries `requested_overrides`.
    fn reload_with_overrides(shared_state: &Shared, requested_overrides: Overrides) -> Value {
        let answer = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a current-thread runtime is built")
            .block_on(reload(shared_state, requested_overrides, true));
        read_uaip_payload(&json!({"result": answer})).expect("payload")
    }

    /// A file state that differs from nothing.
    fn state() -> ConfigFileState {
        ConfigFileState::default()
    }

    /// A scope covering every part of the file state, as a refusal would.
    const ALL: StateTextScope = StateTextScope {
        should_include_launch: true,
        should_include_project: true,
        should_include_startup_knobs: true,
        is_refused: true,
    };

    #[test]
    fn omitting_the_editor_path_keeps_the_value_in_effect() {
        assert_eq!(
            resolve_editor_path("", "C:\\UE\\Editor.exe", "D:\\Other.exe"),
            "C:\\UE\\Editor.exe"
        );
        assert_eq!(
            resolve_editor_path("E:\\New.exe", "C:\\UE\\Editor.exe", "D:\\Other.exe"),
            "E:\\New.exe"
        );
        assert_eq!(
            resolve_editor_path("", "", "D:\\Other.exe"),
            "D:\\Other.exe"
        );
    }

    #[test]
    fn a_decline_during_a_launch_carries_its_own_reason_and_code() {
        for (decline_kind, code) in [
            (ReloadDeclineKind::EditorLaunchInProgress, "TooManyRequests"),
            (ReloadDeclineKind::EditorLaunchUnverified, "NotAllowed"),
        ] {
            let answer = decline_for_launch(decline_kind);
            let payload = read_uaip_payload(&json!({"result": answer})).expect("payload");
            assert_eq!(payload["ErrorCode"], code);
            assert_eq!(payload["Result"]["DeclineReason"], decline_kind.name());
            assert_eq!(payload["ErrorMessage"], decline_kind.message());
        }
    }

    #[test]
    fn only_a_readable_failure_payload_is_a_refusal() {
        let refused = reply_with(&json!({"Success": false, "ErrorCode": "PolicyViolation"}));
        assert!(is_exit_refusal(&refused));
        let accepted = reply_with(&json!({"Success": true}));
        assert!(!is_exit_refusal(&accepted));
        assert!(!is_exit_refusal(&json!({"result": {"content": []}})));
        let unmarked = reply_with(&json!({"Result": {}}));
        assert!(!is_exit_refusal(&unmarked));
    }

    #[test]
    fn a_modal_dialog_refusal_is_not_given_up_on() {
        let blocked = reply_with(&json!({
            "Success": false,
            "ErrorCode": "NotAllowed",
            "Result": {"ModalDialogBlocking": true},
        }));
        assert!(!is_exit_refusal(&blocked));
    }

    #[test]
    fn editor_paths_compare_without_case_separators_or_dot_segments() {
        assert!(is_same_editor_path(
            "C:/Program Files/UE/Bin/Editor.exe",
            "c:\\program files\\ue\\x\\..\\bin\\.\\editor.EXE"
        ));
        assert!(!is_same_editor_path("C:\\a\\b.exe", "C:\\a\\c.exe"));
        assert_eq!(windows_normal_form(""), ".");
        assert_eq!(windows_normal_form("..\\a"), "..\\a");
    }

    #[test]
    fn project_paths_are_the_same_when_their_keys_match() {
        assert!(is_same_project_path(
            "D:/P/a.uproject",
            "d:\\p\\.\\a.uproject"
        ));
        assert!(!is_same_project_path("D:/P/a.uproject", "D:/P/b.uproject"));
        // Without a key only identical texts match.
        assert!(is_same_project_path("rel/a.uproject", "rel/a.uproject"));
        assert!(!is_same_project_path("rel/a.uproject", "REL/a.uproject"));
        // The strict comparison also folds relative spellings.
        assert!(is_same_project_path_strictly(
            "rel/a.uproject",
            "REL\\a.uproject"
        ));
    }

    #[test]
    fn the_pinned_project_review_ignores_an_empty_value() {
        let review = review_project_path_change("D:/P/a.uproject", "", "");
        assert!(!review.is_effective_change);
        assert!(review.override_refusal_text.is_none());
    }

    #[test]
    fn the_pinned_project_review_names_only_a_differing_override() {
        let same =
            review_project_path_change("D:/P/a.uproject", "D:/Q/b.uproject", "d:/p/a.uproject");
        assert!(same.is_effective_change.eq(&false));
        assert!(same.override_refusal_text.is_none());
        let other = review_project_path_change("D:/P/a.uproject", "", "D:/Q/b.uproject");
        assert!(other.is_effective_change);
        assert_eq!(
            other.override_refusal_text,
            Some(PROJECT_SWITCH_OVERRIDE_REFUSAL)
        );
        // A different file value changes the project without any override sentence.
        let from_file = review_project_path_change("D:/P/a.uproject", "D:/Q/b.uproject", "");
        assert!(from_file.is_effective_change);
        assert!(from_file.override_refusal_text.is_none());
    }

    /// The configuration the defaults give, read from no file and no environment.
    fn base_config() -> Config {
        crate::config::load::load_config(
            std::path::Path::new("no-such-config-file.json"),
            &|_: &str| None,
        )
        .expect("defaults load")
        .config
    }

    #[test]
    fn the_first_usable_configuration_is_its_own_comparison_base() {
        let running_config = base_config();
        let mut loaded_config = base_config();
        loaded_config.editor_path = "C:\\UE\\Editor.exe".to_owned();
        let damaged = ConfigValidationError {
            kind: ConfigErrorKind::NotJson,
            key: None,
            message: "damaged".to_owned(),
        };
        let recovered = select_comparison_base(&running_config, &loaded_config, Some(&damaged));
        assert_eq!(recovered.editor_path, loaded_config.editor_path);
        let usual = select_comparison_base(&running_config, &loaded_config, None);
        assert_eq!(usual.editor_path, running_config.editor_path);
    }

    #[test]
    fn only_the_missing_paths_are_taken_from_the_repaired_file() {
        let mut running_config = base_config();
        running_config.editor_path = "C:/UE/Editor.exe".to_owned();
        let missing_paths = running_config
            .validate_required_paths()
            .expect_err("the project path is missing");
        let mut loaded_config = base_config();
        loaded_config.editor_path = "D:/Other.exe".to_owned();
        loaded_config.uproject_path = "D:/P/a.uproject".to_owned();
        loaded_config.is_scenario_enabled = !running_config.is_scenario_enabled;

        let base = select_comparison_base(&running_config, &loaded_config, Some(&missing_paths));

        assert_eq!(base.uproject_path, "D:/P/a.uproject");
        assert_eq!(base.editor_path, "C:/UE/Editor.exe");
        assert_eq!(base.is_scenario_enabled, running_config.is_scenario_enabled);
    }

    #[test]
    fn the_pinned_launch_review_compares_the_effective_values() {
        let mut current = base_config();
        current.editor_path = "C:\\UE\\Editor.exe".to_owned();
        current.editor_extra_arguments = vec!["-a".to_owned()];
        let file = LaunchCommandValues {
            editor_path: "c:/ue/editor.exe".to_owned(),
            is_scenario_enabled: current.is_scenario_enabled,
            is_launch_attended: current.is_launch_attended,
        };
        let unchanged = review_launch_command_change(&current, &file, "", None);
        assert!(!unchanged.is_effective_change);
        assert!(unchanged.override_refusal_text.is_none());

        let new_args = vec!["-b".to_owned()];
        let changed = review_launch_command_change(&current, &file, "", Some(&new_args));
        assert!(changed.is_effective_change);
        assert_eq!(
            changed.override_refusal_text,
            Some(LAUNCH_COMMAND_OVERRIDE_REFUSAL)
        );

        let moved = review_launch_command_change(&current, &file, "C:\\Other\\Editor.exe", None);
        assert!(moved.is_effective_change);
        assert!(moved.override_refusal_text.is_some());

        let file_only = LaunchCommandValues {
            is_scenario_enabled: !current.is_scenario_enabled,
            ..file
        };
        let from_file = review_launch_command_change(&current, &file_only, "", None);
        assert!(from_file.is_effective_change);
        assert!(from_file.override_refusal_text.is_none());
    }

    #[test]
    fn a_file_state_assessment_lists_what_differs() {
        let mut current = base_config();
        current.editor_path = "C:\\UE\\Editor.exe".to_owned();
        current.uproject_path = "D:\\P\\a.uproject".to_owned();
        let mut file = current.clone();
        file.editor_path = "C:\\UE2\\Editor.exe".to_owned();
        file.is_scenario_enabled = !current.is_scenario_enabled;
        file.uproject_path = "D:\\Q\\b.uproject".to_owned();
        let assessed = assess_config_file_state(&current, &file, &["log_to_file"]);
        assert!(assessed.start_problem.is_none());
        assert_eq!(assessed.launch_differences.len(), 2);
        assert!(assessed.launch_differences[0].starts_with("editor_path ("));
        assert!(assessed.should_launch_new_executable);
        assert!(assessed
            .project_difference
            .as_deref()
            .is_some_and(|item| item.starts_with("uproject_path (")));
        assert_eq!(assessed.startup_knob_differences, vec!["log_to_file"]);
        assert_eq!(
            source_from_config_file_state(&assessed),
            RefusalSource::ConfigFileLaunchChange
        );
    }

    #[test]
    fn a_file_without_required_values_is_a_start_problem() {
        let mut current = base_config();
        current.editor_path = "C:\\UE\\Editor.exe".to_owned();
        current.uproject_path = "D:\\P\\a.uproject".to_owned();
        let mut file = current.clone();
        file.editor_path = String::new();
        let assessed = assess_config_file_state(&current, &file, &[]);
        assert_eq!(assessed.missing_required, vec!["editor_path"]);
        let problem = assessed.start_problem.expect("a problem");
        assert!(!problem.contains('\n'));
        // A missing path is not reported as a launch difference.
        assert!(assessed.launch_differences.is_empty());
        assert!(!assessed.should_launch_new_executable);
    }

    #[test]
    fn an_empty_file_state_says_nothing_and_comes_from_the_request() {
        assert_eq!(build_config_file_state_text(&state(), ALL), None);
        assert_eq!(
            append_config_file_state_to_refusal("Refused.", &state(), false),
            "Refused."
        );
        assert_eq!(
            source_from_config_file_state(&state()),
            RefusalSource::RequestArguments
        );
    }

    #[test]
    fn a_state_text_differs_between_a_refusal_and_an_applied_reload() {
        let differing = ConfigFileState {
            launch_differences: vec!["editor_path (x)".to_owned()],
            should_launch_new_executable: true,
            project_difference: Some("uproject_path (y)".to_owned()),
            ..ConfigFileState::default()
        };
        let refused = build_config_file_state_text(&differing, ALL).unwrap();
        assert_eq!(
            refused,
            "config.json now sets a different editor_path (x) and uproject_path (y) than the \
                values in effect. Reconnecting the MCP client will start the bridge with the new \
                values (and launch that executable); check them before reconnecting."
        );
        let applied = build_config_file_state_text(
            &differing,
            StateTextScope {
                should_include_project: false,
                is_refused: false,
                ..ALL
            },
        )
        .unwrap();
        assert!(applied.contains("a different editor_path (x) than"));
        assert!(applied.contains("This bridge keeps the values in effect."));
        assert!(!applied.contains("uproject_path"));
    }

    #[test]
    fn a_start_problem_can_be_left_out_of_a_refusal_that_repeats_it() {
        let problem = ConfigFileState {
            start_problem: Some("Required values are not set: editor_path.".to_owned()),
            ..ConfigFileState::default()
        };
        let full = append_config_file_state_to_refusal("R.", &problem, false);
        assert!(full.starts_with("R. config.json (with the environment) cannot start the bridge"));
        assert_eq!(
            append_config_file_state_to_refusal("R.", &problem, true),
            "R."
        );
        assert_eq!(
            source_from_config_file_state(&problem),
            RefusalSource::ConfigFileContent
        );
    }

    #[test]
    fn startup_only_differences_get_their_own_note() {
        let knobs = ConfigFileState {
            startup_knob_differences: vec!["log_to_file", "role_name"],
            ..ConfigFileState::default()
        };
        let text = append_config_file_state_to_refusal("R.", &knobs, false);
        assert!(text.contains("config.json now sets log_to_file, role_name differently"));
    }

    #[test]
    fn a_project_path_is_screened_before_it_reaches_the_command_line() {
        let control_refusal =
            find_uproject_path_screening_refusal("D:\\P\\a\nb.uproject", true).expect("refused");
        assert!(control_refusal.category.is_none());
        assert_eq!(
            control_refusal.reason,
            "it contains a control character, which cannot be passed on the editor's command line \
                intact"
        );
        assert!(find_uproject_path_screening_refusal("D:\\P\\-uaip-x.uproject", true).is_some());
        assert!(find_uproject_path_screening_refusal("D:\\P\\a.uproject", true).is_none());
        // A UAIP ini override is refused unless the startup setting allowed it.
        assert!(find_uproject_path_screening_refusal("-ini:UAIP:[A]:B=C", true).is_some());
        assert!(find_uproject_path_screening_refusal("-ini:UAIP:[A]:B=C", false).is_none());
    }

    #[test]
    fn a_project_path_that_could_carry_an_argument_is_refused() {
        assert_eq!(
            find_uproject_path_launch_refusal("D:\\a\"b.uproject").map(|found| found.code),
            Some("InvalidParams")
        );
        assert_eq!(
            find_uproject_path_launch_refusal("D:\\a -x\\b.uproject").map(|found| found.code),
            Some("PolicyViolation")
        );
        // The ideographic space is engine whitespace, and is not quoted by the launcher.
        assert!(find_uproject_path_launch_refusal("D:\\a\u{3000}/x").is_some());
        assert!(find_uproject_path_launch_refusal("D:\\a\u{180e}-x").is_some());
        assert!(find_uproject_path_launch_refusal("D:\\a b\\MyCommandlet").is_some());
        assert!(find_uproject_path_launch_refusal("D:\\My Commandlet\\a.uproject").is_none());
        assert!(find_uproject_path_launch_refusal("D:\\My Projects\\a.uproject").is_none());
    }

    #[test]
    fn the_reload_only_refusal_names_every_element_without_quoting_it() {
        let refusals = vec![
            ReloadOnlyRefusal {
                element_index: 1,
                config_redirect_reason: Some("it reads a file"),
                engine_commands: Vec::new(),
                engine_command_reason: Some("it runs commands".to_owned()),
            },
            ReloadOnlyRefusal {
                element_index: 3,
                config_redirect_reason: None,
                engine_commands: Vec::new(),
                engine_command_reason: Some("it loads code".to_owned()),
            },
        ];
        assert_eq!(
            build_reload_only_refusal_text(&refusals),
            "EditorExtraArgs was refused: element 1 was refused: it reads a file (no setting \
                allows it); and it runs commands. element 3 was refused: it loads code."
        );
    }

    #[test]
    fn a_refused_assessment_has_its_own_code_and_text() {
        for (reload_assessment, expected_code) in [
            (ConfigReloadAssessment::NotOwnedResponsive, "NotAllowed"),
            (ConfigReloadAssessment::NotOwnedUnresponsive, "NotAllowed"),
            (ConfigReloadAssessment::UntrackedListener, "NotAllowed"),
            (
                ConfigReloadAssessment::SelfRestartPending,
                "TooManyRequests",
            ),
            (
                ConfigReloadAssessment::PeerReplacementUnverified,
                "NotAllowed",
            ),
        ] {
            let (_, text) = describe_assessment_refusal(reload_assessment).expect("a refusal");
            assert!(text.starts_with(REFUSAL_OPENER));
            let answer = build_reload_refusal(reload_assessment, None);
            let payload = read_uaip_payload(&json!({"result": answer})).expect("payload");
            assert_eq!(payload["ErrorCode"], expected_code);
            assert_eq!(payload["ErrorMessage"], text);
        }
        assert!(describe_assessment_refusal(ConfigReloadAssessment::EditorRefused).is_none());
        assert!(describe_assessment_refusal(ConfigReloadAssessment::EditorStopped).is_none());
    }

    #[test]
    fn a_screened_argument_is_a_policy_violation_that_names_its_category() {
        let _records_guard = RECORDS_TEST_LOCK.lock().expect("no test panicked");
        for (argument_prefix, expected_reason) in [
            ("-uaip-policy-x=", "SafetyPolicyFlag"),
            ("-uaip-x=", "UaipFlag"),
            ("-ini:UAIP:[A]:B=", "UaipIniOverride"),
            ("-CmdLineFile=", "ConfigRedirect"),
            // Refused only by the screening a reload adds.
            ("-OtherIni=", "ConfigRedirect"),
            ("-ExecCmds=", "ConsoleCommandExecution"),
            ("-run=", "CommandletLaunch"),
            ("-ExecutePythonScript=", "PythonExecution"),
            ("-DPCVars=", "ConsoleVariableOverride"),
            ("-ini:Engine:[A]:B=", "EngineIniOverride"),
            ("-Plugin=", "PluginLoading"),
            ("-SessionOwner=", "ExternalCommandEndpoint"),
        ] {
            let shared_state = reloadable_bridge();
            let extra_argument = format!("{argument_prefix}{ARGUMENT_VALUE}");

            let payload = reload_with_arguments(&shared_state, &[&extra_argument]);

            assert_eq!(payload["ErrorCode"], "PolicyViolation", "{argument_prefix}");
            assert_eq!(
                payload["Result"]["DeclineReason"], expected_reason,
                "{argument_prefix}"
            );
            assert!(!payload.to_string().contains(ARGUMENT_VALUE));
            assert!(shared_state
                .configured_snapshot()
                .editor_extra_arguments
                .is_empty());
            let recorded = last_reload_refusal().expect("recorded");
            assert!(!recorded.text.contains(ARGUMENT_VALUE));
        }
    }

    #[test]
    fn a_malformed_or_repeated_argument_stays_invalid_input() {
        let _records_guard = RECORDS_TEST_LOCK.lock().expect("no test panicked");
        for extra_argument in ["  ", "-a\tb", "-unattended", "-nopause"] {
            let shared_state = reloadable_bridge();

            let payload = reload_with_arguments(&shared_state, &[extra_argument]);

            assert_eq!(payload["ErrorCode"], "InvalidParams", "{extra_argument:?}");
            assert!(payload["Result"].get("DeclineReason").is_none());
            assert!(shared_state
                .configured_snapshot()
                .editor_extra_arguments
                .is_empty());
        }
    }

    #[test]
    fn a_screened_project_path_is_a_policy_violation_that_names_its_category() {
        let _records_guard = RECORDS_TEST_LOCK.lock().expect("no test panicked");
        for (uproject_path, expected_reason) in [
            (
                format!("D:\\P\\-uaip-policy-{ARGUMENT_VALUE}.uproject"),
                "SafetyPolicyFlag",
            ),
            (
                format!("D:\\P\\-uaip-{ARGUMENT_VALUE}.uproject"),
                "UaipFlag",
            ),
            (
                format!("-ini:UAIP:[A]:B={ARGUMENT_VALUE}"),
                "UaipIniOverride",
            ),
            (
                format!("D:\\P\\-CmdLineFile={ARGUMENT_VALUE}"),
                "ConfigRedirect",
            ),
            // Refused only by the screening of a path that differs from the one in effect.
            (
                format!("D:\\{ARGUMENT_VALUE} x\\MyCommandlet"),
                "CommandletLaunch",
            ),
        ] {
            let shared_state = reloadable_bridge();
            let path_in_effect = shared_state.configured_snapshot().uproject_path;

            let payload = reload_with_uproject_path(&shared_state, &uproject_path);

            assert_eq!(payload["ErrorCode"], "PolicyViolation", "{expected_reason}");
            assert_eq!(payload["Result"]["DeclineReason"], expected_reason);
            assert!(!payload.to_string().contains(ARGUMENT_VALUE));
            assert_eq!(
                shared_state.configured_snapshot().uproject_path,
                path_in_effect
            );
            let recorded = last_reload_refusal().expect("recorded");
            assert!(!recorded.text.contains(ARGUMENT_VALUE));
        }
    }

    #[test]
    fn a_project_path_refusal_without_a_category_keeps_its_code() {
        let _records_guard = RECORDS_TEST_LOCK.lock().expect("no test panicked");
        for (uproject_path, expected_code) in [
            (
                format!("D:\\P\\{ARGUMENT_VALUE}\n.uproject"),
                "InvalidParams",
            ),
            (
                format!("D:\\P\\{ARGUMENT_VALUE}\".uproject"),
                "InvalidParams",
            ),
            (
                format!("D:\\{ARGUMENT_VALUE} -x\\a.uproject"),
                "PolicyViolation",
            ),
        ] {
            let shared_state = reloadable_bridge();
            let path_in_effect = shared_state.configured_snapshot().uproject_path;

            let payload = reload_with_uproject_path(&shared_state, &uproject_path);

            assert_eq!(payload["ErrorCode"], expected_code, "{uproject_path:?}");
            assert!(payload["Result"].get("DeclineReason").is_none());
            assert!(!payload.to_string().contains(ARGUMENT_VALUE));
            assert_eq!(
                shared_state.configured_snapshot().uproject_path,
                path_in_effect
            );
        }
    }

    #[test]
    fn a_replaced_executable_is_not_allowed() {
        let _records_guard = RECORDS_TEST_LOCK.lock().expect("no test panicked");
        let mut shared_state = reloadable_bridge();
        shared_state.exe = ExeFingerprint::replaced_for_tests();

        let payload = reload_with_arguments(&shared_state, &["-a"]);

        assert_eq!(payload["ErrorCode"], "NotAllowed");
        assert_eq!(payload["ErrorMessage"], EXECUTABLE_REPLACED_REFUSAL);
        assert!(shared_state
            .configured_snapshot()
            .editor_extra_arguments
            .is_empty());
    }

    #[test]
    fn the_editors_own_refusal_keeps_its_content_first() {
        let reply = reply_with(&json!({"Success": false, "ErrorCode": "NotAllowed"}));
        let answer = build_reload_refusal(ConfigReloadAssessment::EditorRefused, Some(&reply));
        let content = answer["content"].as_array().expect("content");
        assert_eq!(content.len(), 2);
        assert!(content[0]["text"].as_str().unwrap().contains("NotAllowed"));
        assert_eq!(content[1]["text"], EDITOR_REFUSED_NOTE);
        assert_eq!(answer["isError"], true);
        // Without the editor's answer the note stands alone.
        let alone = build_reload_refusal(ConfigReloadAssessment::EditorRefused, None);
        assert_eq!(alone["content"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn the_success_message_follows_the_applied_attach_only_setting() {
        use ConfigReloadAssessment as Assessed;
        assert_eq!(
            build_reload_success_message(Assessed::EditorStopped, false, false).as_deref(),
            Some(EDITOR_STOPPED_MESSAGE)
        );
        assert_eq!(
            build_reload_success_message(Assessed::NothingToStop, true, false).as_deref(),
            Some(format!("{NOTHING_TO_STOP_MESSAGE}{EXTRA_ARGUMENTS_NOTE}").as_str())
        );
        assert_eq!(
            build_reload_success_message(Assessed::GuestDetached, false, true).as_deref(),
            Some(GUEST_DETACHED_MESSAGE)
        );
        assert_eq!(
            build_reload_success_message(Assessed::GuestConfigOnly, false, true).as_deref(),
            Some(GUEST_CONFIG_ONLY_MESSAGE)
        );
        assert_eq!(
            build_reload_success_message(Assessed::GuestConfigOnly, false, false).as_deref(),
            Some(GUEST_MODE_LEFT_MESSAGE)
        );
        assert_eq!(
            build_reload_success_message(Assessed::EditorStopped, true, true).as_deref(),
            Some(format!("{GUEST_MODE_ENTERED_MESSAGE}{GUEST_EXTRA_ARGUMENTS_NOTE}").as_str())
        );
        assert!(build_reload_success_message(Assessed::EditorRefused, false, false).is_none());
    }

    /// An outcome that stops nothing and changes nothing, with the given assessment.
    fn build_outcome(reload_assessment: Option<ConfigReloadAssessment>) -> ReloadOutcome {
        ReloadOutcome {
            reload_assessment,
            is_editor_restart_needed: false,
            has_extra_arguments_changed: false,
            has_attach_only_changed: false,
        }
    }

    #[test]
    fn a_reload_without_an_assessment_says_what_changed() {
        let mut applied_config = base_config();
        applied_config.is_attach_only = false;
        assert_eq!(
            build_reload_message(&applied_config, build_outcome(None)),
            "Configuration reloaded. Launch parameters unchanged; no restart needed."
        );
        let restart = ReloadOutcome {
            is_editor_restart_needed: true,
            has_extra_arguments_changed: true,
            ..build_outcome(None)
        };
        assert_eq!(
            build_reload_message(&applied_config, restart),
            format!("{EDITOR_STOPPED_MESSAGE}{EXTRA_ARGUMENTS_NOTE}")
        );
        let args_only = ReloadOutcome {
            has_extra_arguments_changed: true,
            ..build_outcome(None)
        };
        assert_eq!(
            build_reload_message(&applied_config, args_only),
            EXTRA_ARGUMENTS_ONLY_MESSAGE
        );
        let switched = ReloadOutcome {
            has_attach_only_changed: true,
            ..build_outcome(None)
        };
        assert_eq!(
            build_reload_message(&applied_config, switched),
            ATTACH_ONLY_DISABLED_MESSAGE
        );
        applied_config.is_attach_only = true;
        assert_eq!(
            build_reload_message(&applied_config, switched),
            ATTACH_ONLY_ENABLED_MESSAGE
        );
        assert_eq!(
            build_reload_message(&applied_config, args_only),
            format!("Configuration reloaded.{GUEST_EXTRA_ARGUMENTS_NOTE}")
        );
    }

    #[test]
    fn the_answer_reports_the_applied_values_and_appends_notes() {
        let mut applied_config = base_config();
        applied_config.is_attach_only = false;
        applied_config.editor_extra_arguments = vec!["-a".to_owned()];
        let answer = build_reload_response(
            &applied_config,
            build_outcome(Some(ConfigReloadAssessment::EditorStopped)),
            &["First note.".to_owned(), "Second note.".to_owned()],
        );
        let payload = read_uaip_payload(&json!({"result": answer})).expect("payload");
        let data = &payload["Result"];
        assert_eq!(
            data["Message"],
            format!("{EDITOR_STOPPED_MESSAGE} First note. Second note.")
        );
        assert_eq!(data["EditorExtraArgs"], json!(["-a"]));
        assert_eq!(data["EditorRestartScheduled"], true);
        assert!(data.get("EditorPath").is_some());
        assert!(data.get("UProjectPath").is_some());
        assert!(data.get("HttpPort").is_some());

        // A guest applies the reload and schedules no launch; no assessment follows the
        // restart decision.
        applied_config.is_attach_only = true;
        let guest = build_reload_response(
            &applied_config,
            build_outcome(Some(ConfigReloadAssessment::GuestDetached)),
            &[],
        );
        let guest_payload = read_uaip_payload(&json!({"result": guest})).expect("payload");
        assert_eq!(guest_payload["Result"]["EditorRestartScheduled"], false);
        applied_config.is_attach_only = false;
        let restart = ReloadOutcome {
            is_editor_restart_needed: true,
            ..build_outcome(None)
        };
        let scheduled = build_reload_response(&applied_config, restart, &[]);
        let scheduled_payload = read_uaip_payload(&json!({"result": scheduled})).expect("payload");
        assert_eq!(scheduled_payload["Result"]["EditorRestartScheduled"], true);
    }

    #[test]
    fn the_answer_masks_the_secrets_in_the_applied_arguments() {
        let secret = "reload-answer-secret-value";
        register_secret(secret);
        let mut applied_config = base_config();
        applied_config.editor_extra_arguments = vec![format!("-Token={secret}")];
        let answer = build_reload_response(&applied_config, build_outcome(None), &[]);
        let payload = read_uaip_payload(&json!({"result": answer})).expect("payload");
        assert_eq!(
            payload["Result"]["EditorExtraArgs"],
            json!(["-Token=<redacted>"])
        );
    }

    #[test]
    fn a_refusal_is_recorded_with_its_source() {
        let _records_guard = RECORDS_TEST_LOCK.lock().expect("no test panicked");
        let answer = reject_as_invalid(
            CONFIG_VALIDATION_ERROR_CODE,
            "Refused.",
            RefusalSource::ConfigFileContent,
        );
        let payload = read_uaip_payload(&json!({"result": answer})).expect("payload");
        assert_eq!(payload["ErrorCode"], "ConfigValidationError");
        assert_eq!(
            payload["ErrorMessage"],
            format!("Refused. {UNCHANGED_TRAILER}")
        );
        let recorded = last_reload_refusal().expect("recorded");
        assert_eq!(recorded.text, "Refused.");
        assert_eq!(recorded.source, RefusalSource::ConfigFileContent);
        let policy =
            refuse_without_changes("PolicyViolation", "Policy.", RefusalSource::BridgeFiles);
        let policy_payload = read_uaip_payload(&json!({"result": policy})).expect("payload");
        assert_eq!(policy_payload["ErrorMessage"], "Policy.");
    }

    #[test]
    fn overrides_of_the_wrong_type_are_refused() {
        assert!(parse_overrides(&json!({"EditorPath": 3})).is_err());
        assert!(parse_overrides(&json!({"EditorExtraArgs": ["a", 1]})).is_err());
        let parsed =
            parse_overrides(&json!({"UProjectPath": null, "EditorExtraArgs": []})).expect("parsed");
        assert!(parsed.uproject_path.is_none());
        assert_eq!(parsed.editor_extra_arguments, Some(Vec::new()));
    }

    /// A lifecycle status that differs from the default only in what the tests vary.
    fn status_with(has_live_owned_process: bool, survivors: SurvivorStatus) -> LifecycleStatus {
        LifecycleStatus {
            launched_extra_arguments: None,
            state: EditorState::Stopped,
            ownership: Ownership::None,
            port_occupied_reason: None,
            refusal_kind: None,
            lost_port_outcome: None,
            is_launch_unverified: false,
            launch_generation: 0,
            http_port: 0,
            peer_generation: 0,
            has_launch_wait_expired: false,
            launch_refusal: None,
            has_live_owned_process,
            survivors,
        }
    }

    #[test]
    fn a_project_switch_waits_for_a_live_owned_process() {
        assert!(can_change_project(&status_with(
            false,
            SurvivorStatus::default()
        )));
        assert!(!can_change_project(&status_with(
            true,
            SurvivorStatus::default()
        )));
    }

    #[test]
    fn a_project_switch_waits_for_a_running_survivor_only_when_it_is_ours() {
        let own = SurvivorStatus {
            is_any_running: true,
            ..SurvivorStatus::default()
        };
        assert!(!can_change_project(&status_with(false, own)));
        let another_bridges = SurvivorStatus {
            is_another_bridges_running: true,
            ..SurvivorStatus::default()
        };
        assert!(can_change_project(&status_with(false, another_bridges)));
    }

    #[test]
    fn an_owned_ownership_alone_no_longer_blocks_a_project_switch() {
        let mut lifecycle_status = status_with(false, SurvivorStatus::default());
        lifecycle_status.ownership = Ownership::Owned;
        assert!(can_change_project(&lifecycle_status));
    }

    #[test]
    fn a_stopped_lifecycle_is_recorded_as_an_apply_failure() {
        let _records_guard = RECORDS_TEST_LOCK.lock().expect("no test panicked");
        record_refusal("Earlier refusal.", RefusalSource::BridgeFiles);
        let answer = decline_apply_failure();
        let payload = read_uaip_payload(&json!({"result": answer})).expect("payload");
        assert_eq!(payload["ErrorCode"], "InternalError");
        assert_eq!(payload["ErrorMessage"], LIFECYCLE_STOPPED_TEXT);
        assert_eq!(
            last_reload_apply_failure().as_deref(),
            Some(LIFECYCLE_STOPPED_TEXT)
        );
        assert!(last_reload_refusal().is_none());
    }
}
