//! Strict loading of the bridge's configuration.
//!
//! The configuration comes from environment variables and `config.json`; an environment
//! variable wins where both name a setting. The file is read strictly: UTF-8 (a byte order
//! mark is allowed), at most 1 MiB, a JSON object, booleans only as JSON `true` / `false`.
//! A file that exists but cannot be used is an error, never a reason to run on defaults:
//! the symptom of a configuration nobody chose (a tool refusing to work) is far from its
//! cause. No setting's value is ever put into an error message; a message names the key and
//! the JSON type of what it found.

use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::config::extra_arguments_split::split_editor_extra_arguments;
use crate::config::launch_args::validate_editor_extra_arguments;
use crate::log::redact::is_python_space;

/// The keys of `config.json`, shared by every reader of the file and by the messages that
/// name a key.
pub(crate) mod config_keys {
    /// Path of the editor executable.
    pub(crate) const EDITOR_PATH: &str = "editor_path";

    /// Path of the `.uproject` file.
    pub(crate) const UPROJECT_PATH: &str = "uproject_path";

    /// Role name the bridge authenticates as.
    pub(crate) const ROLE_NAME: &str = "role_name";

    /// Role token given directly.
    pub(crate) const ROLE_TOKEN: &str = "role_token";

    /// The editor's HTTP port.
    pub(crate) const HTTP_PORT: &str = "http_port";

    /// Log level name.
    pub(crate) const LOG_LEVEL: &str = "log_level";

    /// Whether the editor is launched with the scenario route enabled.
    pub(crate) const ENABLE_SCENARIO: &str = "enable_scenario";

    /// Whether the editor is launched without `-unattended`.
    pub(crate) const LAUNCH_ATTENDED: &str = "launch_attended";

    /// Whether the bridge only attaches to a running editor.
    pub(crate) const ATTACH_ONLY: &str = "attach_only";

    /// Whether the log is also written to a file.
    pub(crate) const LOG_TO_FILE: &str = "log_to_file";

    /// Whether a reload may change the launch command.
    pub(crate) const ALLOW_RELOAD_LAUNCH_COMMAND: &str = "allow_reload_launch_command";

    /// Whether a reload may carry `-ini:UAIP:` overrides.
    pub(crate) const ALLOW_RELOAD_UAIP_INI_OVERRIDE: &str = "allow_reload_uaip_ini_override";

    /// Whether a reload may carry engine command arguments.
    pub(crate) const ALLOW_RELOAD_ENGINE_COMMAND_ARGUMENTS: &str =
        "allow_reload_engine_command_arguments";

    /// Accepted and ignored setting for re-reading the bridge's own code.
    pub(crate) const ALLOW_RELOAD_BRIDGE_CODE: &str = "allow_reload_bridge_code";

    /// Whether a reload may change `uproject_path`.
    pub(crate) const ALLOW_RELOAD_PROJECT_SWITCH: &str = "allow_reload_project_switch";

    /// Whether a listener whose owner cannot be determined is judged by project identity.
    pub(crate) const ALLOW_UNVERIFIED_PORT_OWNER: &str = "allow_unverified_port_owner";

    /// Whether to attach to an editor whose HealthCheck lacks `ProjectFilePath`.
    pub(crate) const ALLOW_UNVERIFIED_ATTACH: &str = "allow_unverified_attach";

    /// The object that holds the inline-artifact switches.
    pub(crate) const INLINE_ARTIFACTS: &str = "inline_artifacts";

    /// Switch for inlining image artifacts, inside the `inline_artifacts` object.
    pub(crate) const INLINE_IMAGE: &str = "image";

    /// Switch for inlining JSON artifacts, inside the `inline_artifacts` object.
    pub(crate) const INLINE_JSON: &str = "json";

    /// Switch for inlining text artifacts, inside the `inline_artifacts` object.
    pub(crate) const INLINE_TEXT: &str = "text";

    /// Dotted path of the image switch, as a message names it.
    pub(crate) const INLINE_IMAGE_PATH: &str = "inline_artifacts.image";

    /// Dotted path of the JSON switch, as a message names it.
    pub(crate) const INLINE_JSON_PATH: &str = "inline_artifacts.json";

    /// Dotted path of the text switch, as a message names it.
    pub(crate) const INLINE_TEXT_PATH: &str = "inline_artifacts.text";

    /// How long the editor may take to start.
    pub(crate) const HTTP_STARTUP_TIMEOUT_SECONDS: &str = "http_startup_timeout_seconds";

    /// How long a command may take.
    pub(crate) const COMMAND_TIMEOUT_SECONDS: &str = "command_timeout_seconds";

    /// Interval between health polls.
    pub(crate) const HEALTH_POLL_INTERVAL_SECONDS: &str = "health_poll_interval_seconds";

    /// How long a listening-but-unresponsive port is tolerated.
    pub(crate) const UNRESPONSIVE_TIMEOUT_SECONDS: &str = "unresponsive_timeout_seconds";

    /// TCP connect timeout of the probe.
    pub(crate) const PROBE_TCP_TIMEOUT_SECONDS: &str = "probe_tcp_timeout_seconds";

    /// HTTP ping timeout of the probe.
    pub(crate) const PROBE_PING_TIMEOUT_SECONDS: &str = "probe_ping_timeout_seconds";

    /// Timeout of the handshake calls.
    pub(crate) const HANDSHAKE_TIMEOUT_SECONDS: &str = "handshake_timeout_seconds";

    /// Wall-clock cap for scenario submissions.
    pub(crate) const SCENARIO_TIMEOUT_SECONDS: &str = "scenario_timeout_seconds";

    /// Timeout of artifact downloads.
    pub(crate) const ARTIFACT_TIMEOUT_SECONDS: &str = "artifact_timeout_seconds";

    /// How long the bridge waits for a spawned process to exit.
    pub(crate) const PROCESS_EXIT_WAIT_SECONDS: &str = "process_exit_wait_seconds";
}

/// The environment variables that override settings of `config.json`.
mod environment_variables {
    /// Path of the editor executable.
    pub(super) const EDITOR_PATH: &str = "UAIP_UE_EDITOR_PATH";

    /// Path of the `.uproject` file.
    pub(super) const UPROJECT_PATH: &str = "UAIP_UPROJECT_PATH";

    /// Role name the bridge authenticates as.
    pub(super) const ROLE_NAME: &str = "UAIP_ROLE_NAME";

    /// Role token given directly.
    pub(super) const ROLE_TOKEN: &str = "UAIP_ROLE_TOKEN";

    /// The editor's HTTP port.
    pub(super) const HTTP_PORT: &str = "UAIP_HTTP_PORT";

    /// Log level name.
    pub(super) const LOG_LEVEL: &str = "UAIP_LOG_LEVEL";

    /// Whether the editor is launched with the scenario route enabled.
    pub(super) const ENABLE_SCENARIO: &str = "UAIP_ENABLE_SCENARIO";

    /// Whether the editor is launched without `-unattended`.
    pub(super) const LAUNCH_ATTENDED: &str = "UAIP_LAUNCH_ATTENDED";

    /// Whether the bridge only attaches to a running editor.
    pub(super) const ATTACH_ONLY: &str = "UAIP_ATTACH_ONLY";

    /// Whether the log is also written to a file.
    pub(super) const LOG_TO_FILE: &str = "UAIP_LOG_TO_FILE";

    /// Whether a reload may change the launch command.
    pub(super) const ALLOW_RELOAD_LAUNCH_COMMAND: &str = "UAIP_ALLOW_RELOAD_LAUNCH_COMMAND";

    /// Whether a reload may carry `-ini:UAIP:` overrides.
    pub(super) const ALLOW_RELOAD_UAIP_INI_OVERRIDE: &str = "UAIP_ALLOW_RELOAD_UAIP_INI_OVERRIDE";

    /// Whether a reload may carry engine command arguments.
    pub(super) const ALLOW_RELOAD_ENGINE_COMMAND_ARGUMENTS: &str =
        "UAIP_ALLOW_RELOAD_ENGINE_COMMAND_ARGUMENTS";

    /// Accepted and ignored setting for re-reading the bridge's own code.
    pub(super) const ALLOW_RELOAD_BRIDGE_CODE: &str = "UAIP_ALLOW_RELOAD_BRIDGE_CODE";

    /// Whether a reload may change `uproject_path`.
    pub(super) const ALLOW_RELOAD_PROJECT_SWITCH: &str = "UAIP_ALLOW_RELOAD_PROJECT_SWITCH";

    /// Whether a listener whose owner cannot be determined is judged by project identity.
    pub(super) const ALLOW_UNVERIFIED_PORT_OWNER: &str = "UAIP_ALLOW_UNVERIFIED_PORT_OWNER";

    /// Extra editor launch arguments.
    pub(super) const EDITOR_EXTRA_ARGUMENTS: &str = "UAIP_EDITOR_EXTRA_ARGS";
}

/// Upper bound on the size of `config.json`, checked before the file is read.
const MAX_CONFIG_FILE_SIZE_BYTES: u64 = 1024 * 1024;

/// The bytes a UTF-8 byte order mark is written as.
const UTF8_BYTE_ORDER_MARK: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// Largest magnitude (exclusive) of a JSON float that is converted to a whole number; it keeps
/// the conversion exact and inside the `i64` range.
const MAX_FLOAT_MAGNITUDE_FOR_INTEGER: f64 = 9.0e15;

/// Separator that `int()` allows between digits.
const DIGIT_SEPARATOR: char = '_';

/// Spellings of an environment value that turn an opt-in boolean on.
const TRUTHY_WORDS: [&str; 3] = ["1", "true", "yes"];

/// The extra spelling accepted only by the settings that always accepted it.
const TRUTHY_WORD_ON: &str = "on";

/// Name of the configuration file, next to the executable.
const CONFIG_FILE_NAME: &str = "config.json";

/// Name of the project folder under which the editor saves its UAIP files.
const SAVED_DIRECTORY_NAME: &str = "Saved";

/// Name of the UAIP folder inside the project's `Saved` folder.
const UAIP_DIRECTORY_NAME: &str = "UAIP";

/// Name of the folder that holds role token files.
const ROLES_DIRECTORY_NAME: &str = "Roles";

/// File name of the editor's HTTP auth token.
const AUTH_TOKEN_FILE_NAME: &str = "EditorHttpAuthToken.txt";

/// File name of the editor's endpoint descriptor.
const ENDPOINT_DESCRIPTOR_FILE_NAME: &str = "EditorEndpoint.json";

/// File extension of a role token file.
const ROLE_TOKEN_FILE_EXTENSION: &str = "token";

/// Seconds added to the scenario timeout to get the in-flight health-check suppression cap.
const INFLIGHT_SUPPRESSION_MARGIN_SECONDS: u64 = 60;

/// Default HTTP port of the editor.
const DEFAULT_HTTP_PORT: u16 = 8765;

/// Default for how long the editor may take to start, in seconds.
const DEFAULT_STARTUP_TIMEOUT_SECONDS: u64 = 120;

/// Default for how long a command may take, in seconds.
const DEFAULT_COMMAND_TIMEOUT_SECONDS: u64 = 180;

/// Default log level name.
const DEFAULT_LOG_LEVEL: &str = "INFO";

/// Default interval between health polls, in seconds.
const DEFAULT_HEALTH_POLL_INTERVAL_SECONDS: u64 = 15;

/// Default for how long an unresponsive port is tolerated, in seconds.
const DEFAULT_UNRESPONSIVE_TIMEOUT_SECONDS: u64 = 30;

/// Default TCP connect timeout of the probe, in seconds.
const DEFAULT_PROBE_TCP_TIMEOUT_SECONDS: f64 = 1.0;

/// Default HTTP ping timeout of the probe, in seconds.
const DEFAULT_PROBE_PING_TIMEOUT_SECONDS: f64 = 5.0;

/// Default timeout of the handshake calls, in seconds.
const DEFAULT_HANDSHAKE_TIMEOUT_SECONDS: u64 = 10;

/// Default wall-clock cap for scenario submissions, in seconds.
const DEFAULT_SCENARIO_TIMEOUT_SECONDS: u64 = 1800;

/// Default timeout of artifact downloads, in seconds.
const DEFAULT_ARTIFACT_TIMEOUT_SECONDS: u64 = 60;

/// Default for how long the bridge waits for a spawned process to exit, in seconds.
const DEFAULT_PROCESS_EXIT_WAIT_SECONDS: u64 = 10;

/// Every boolean key of `config.json`, by the dotted path a message names it with.
#[cfg(test)]
const CONFIG_BOOL_KEYS: [&str; 14] = [
    config_keys::ENABLE_SCENARIO,
    config_keys::LAUNCH_ATTENDED,
    config_keys::ATTACH_ONLY,
    config_keys::LOG_TO_FILE,
    config_keys::ALLOW_RELOAD_LAUNCH_COMMAND,
    config_keys::ALLOW_RELOAD_UAIP_INI_OVERRIDE,
    config_keys::ALLOW_RELOAD_ENGINE_COMMAND_ARGUMENTS,
    config_keys::ALLOW_RELOAD_BRIDGE_CODE,
    config_keys::ALLOW_RELOAD_PROJECT_SWITCH,
    config_keys::ALLOW_UNVERIFIED_PORT_OWNER,
    config_keys::ALLOW_UNVERIFIED_ATTACH,
    config_keys::INLINE_IMAGE_PATH,
    config_keys::INLINE_JSON_PATH,
    config_keys::INLINE_TEXT_PATH,
];

/// The kind of a configuration error. It tells the caller which recovery to recommend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigErrorKind {
    /// `config.json` has 0 bytes.
    Empty,

    /// `config.json` is over the size limit.
    TooLarge,

    /// `config.json` is not valid JSON.
    NotJson,

    /// `config.json` is not valid UTF-8.
    InvalidEncoding,

    /// `config.json` exists but could not be read (permissions, a directory, ...).
    Unreadable,

    /// `config.json` holds JSON that is not an object.
    NotAnObject,

    /// A key holds a value of the wrong JSON type. The message names the key.
    WrongType,

    /// A key holds a value that is not acceptable. The message names the key.
    InvalidValue,

    /// `UAIP_EDITOR_EXTRA_ARGUMENTS` cannot be split or fails the screening.
    InvalidExtraArguments,

    /// A required path is not set.
    MissingRequired,
}

/// A configuration that cannot be used. The message never contains a setting's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigValidationError {
    /// What went wrong, for choosing the recovery to recommend.
    pub(crate) kind: ConfigErrorKind,

    /// The key (or environment variable) at fault, when one is.
    pub(crate) key: Option<String>,

    /// The message.
    pub(crate) message: String,
}

impl ConfigValidationError {
    /// Build an error of `error_kind`, naming `key` when one is at fault.
    fn new(error_kind: ConfigErrorKind, key: Option<&str>, message: String) -> Self {
        Self {
            kind: error_kind,
            key: key.map(str::to_owned),
            message,
        }
    }

    /// Whether the file itself is damaged (0 bytes, too large, not JSON, not UTF-8), so that
    /// the recovery is to set it aside and recreate it rather than to edit one key.
    pub(crate) fn is_file_damaged(&self) -> bool {
        matches!(
            self.kind,
            ConfigErrorKind::Empty
                | ConfigErrorKind::TooLarge
                | ConfigErrorKind::NotJson
                | ConfigErrorKind::InvalidEncoding
        )
    }
}

impl fmt::Display for ConfigValidationError {
    fn fmt(&self, output_formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        output_formatter.write_str(&self.message)
    }
}

impl std::error::Error for ConfigValidationError {}

/// A value that must not reach a log or a debug print.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Secret(
    /// The wrapped value.
    String,
);

impl Secret {
    /// Wrap a value.
    pub(crate) fn new(value: String) -> Self {
        Self(value)
    }

    /// The value. Call this only where the value is used.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    /// Whether there is no value.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, output_formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        output_formatter.write_str(if self.0.is_empty() {
            "Secret(<empty>)"
        } else {
            "Secret(<redacted>)"
        })
    }
}

/// What became of `config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigLoadStatus {
    /// The file existed and was parsed.
    Loaded,

    /// The file did not exist.
    Absent,

    /// The configuration could not be used, and the defaults stand in for it.
    Invalid,
}

impl ConfigLoadStatus {
    /// The name reported to callers.
    pub(crate) fn name(self) -> &'static str {
        match self {
            ConfigLoadStatus::Loaded => "Loaded",
            ConfigLoadStatus::Absent => "Absent",
            ConfigLoadStatus::Invalid => "Invalid",
        }
    }
}

/// The longest role name the editor accepts, in UTF-16 code units.
const MAX_ROLE_NAME_LENGTH: usize = 64;

/// The per-project file paths derived from `uproject_path` and `role_name`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProjectDerivedPaths {
    /// The editor's HTTP auth token file under the project's `Saved/UAIP` folder.
    auth_token_file: PathBuf,

    /// The editor's endpoint descriptor file under the project's `Saved/UAIP` folder.
    endpoint_descriptor_file: PathBuf,

    /// The role token file; `None` when no role name is set.
    role_token_file: Option<PathBuf>,
}

/// Derive the per-project file paths. Pure path arithmetic: the filesystem is not touched.
/// An empty `uproject_path` resolves against the current directory.
fn derive_project_paths(uproject_path: &str, role_name: &str) -> ProjectDerivedPaths {
    let project_directory = if uproject_path.is_empty() {
        std::env::current_dir().unwrap_or_default()
    } else {
        Path::new(uproject_path)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    };
    let saved_directory = project_directory
        .join(SAVED_DIRECTORY_NAME)
        .join(UAIP_DIRECTORY_NAME);

    ProjectDerivedPaths {
        auth_token_file: saved_directory.join(AUTH_TOKEN_FILE_NAME),
        endpoint_descriptor_file: saved_directory.join(ENDPOINT_DESCRIPTOR_FILE_NAME),
        role_token_file: if role_name.is_empty() {
            None
        } else {
            Some(
                saved_directory
                    .join(ROLES_DIRECTORY_NAME)
                    .join(format!("{role_name}.{ROLE_TOKEN_FILE_EXTENSION}")),
            )
        },
    }
}

/// The runtime configuration.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Config {
    /// Path of the editor executable.
    pub(crate) editor_path: String,

    /// Path of the `.uproject` file.
    pub(crate) uproject_path: String,

    /// The editor's HTTP port.
    pub(crate) http_port: u16,

    /// How long the editor may take to start.
    pub(crate) http_startup_timeout_seconds: u64,

    /// How long a command may take.
    pub(crate) command_timeout_seconds: u64,

    /// Log level name, upper-case.
    pub(crate) log_level: String,

    /// Interval between health polls of the running editor.
    pub(crate) health_poll_interval_seconds: u64,

    /// How long a listening-but-unresponsive port is tolerated.
    pub(crate) unresponsive_timeout_seconds: u64,

    /// TCP connect timeout of the probe.
    pub(crate) probe_tcp_timeout_seconds: f64,

    /// HTTP ping timeout of the probe.
    pub(crate) probe_ping_timeout_seconds: f64,

    /// Timeout of the handshake calls (HealthCheck, version verification, shutdown).
    pub(crate) handshake_timeout_seconds: u64,

    /// Wall-clock cap for scenario submissions.
    pub(crate) scenario_timeout_seconds: u64,

    /// Timeout of artifact downloads.
    pub(crate) artifact_timeout_seconds: u64,

    /// How long the bridge waits for a spawned process to exit.
    pub(crate) process_exit_wait_seconds: u64,

    /// Whether to attach to an editor whose HealthCheck lacks `ProjectFilePath`.
    pub(crate) is_unverified_attach_allowed: bool,

    /// The auth token file as set (empty when the setting is absent). The path used is
    /// `resolved_auth_token_file()`, which derives it from the project when this is empty.
    pub(crate) auth_token_file: String,

    /// The role name the bridge authenticates as; empty for no role.
    pub(crate) role_name: String,

    /// A role token given directly, bypassing the token file.
    pub(crate) role_token: Secret,

    /// The role token file as set (empty when the setting is absent). See
    /// `resolved_role_token_file()`.
    pub(crate) role_token_file: String,

    /// Whether the editor is launched with the scenario route enabled.
    pub(crate) is_scenario_enabled: bool,

    /// Whether the editor is launched without `-unattended`.
    pub(crate) is_launch_attended: bool,

    /// Extra arguments appended, in order, after the ones the bridge passes itself.
    pub(crate) editor_extra_arguments: Vec<String>,

    /// Whether the bridge only attaches to a running editor (guest mode).
    pub(crate) is_attach_only: bool,

    /// The port the bridge was configured with. `http_port` can change at run time.
    pub(crate) configured_http_port: u16,

    /// Whether to inline image artifacts.
    pub(crate) should_inline_image_artifacts: bool,

    /// Whether to inline JSON artifacts.
    pub(crate) should_inline_json_artifacts: bool,

    /// Whether to inline text artifacts.
    pub(crate) should_inline_text_artifacts: bool,

    /// Whether the log is also written to a file.
    pub(crate) should_log_to_file: bool,

    /// Whether a reload may change the launch command.
    pub(crate) is_reload_launch_command_allowed: bool,

    /// Whether a reload may carry `-ini:UAIP:` overrides.
    pub(crate) is_reload_uaip_ini_override_allowed: bool,

    /// Whether a reload may carry engine command arguments.
    pub(crate) is_reload_engine_command_arguments_allowed: bool,

    /// Accepted and ignored: the Python bridge's setting for re-reading its own code.
    pub(crate) is_reload_bridge_code_allowed: bool,

    /// Whether a reload may change `uproject_path`.
    pub(crate) is_reload_project_switch_allowed: bool,

    /// Whether a listener whose owner cannot be determined is judged by project identity.
    pub(crate) is_unverified_port_owner_allowed: bool,

    /// The path the load attempted to read.
    pub(crate) config_source_path: PathBuf,

    /// Whether the file existed.
    pub(crate) config_load_status: ConfigLoadStatus,

    /// Key names present in the file, sorted. Names only, never values.
    pub(crate) config_loaded_keys: Vec<String>,
}

impl Config {
    /// Fallback floor for in-flight health-check suppression: the scenario timeout plus a
    /// minute. Deliberately not an independent key.
    pub(crate) fn inflight_suppression_max_seconds(&self) -> u64 {
        self.scenario_timeout_seconds + INFLIGHT_SUPPRESSION_MARGIN_SECONDS
    }

    /// The role token file to use, or `None` when there is no role name.
    pub(crate) fn resolved_role_token_file(&self) -> Option<PathBuf> {
        if !self.role_token_file.is_empty() {
            return Some(PathBuf::from(&self.role_token_file));
        }
        self.derived_paths().role_token_file
    }

    /// The endpoint descriptor file derived from the project.
    pub(crate) fn endpoint_descriptor_file(&self) -> PathBuf {
        self.derived_paths().endpoint_descriptor_file
    }

    /// The `config.json` keys of the required runtime paths that are not set, in the order
    /// a message reports them. `editor_path` is not required in guest mode.
    pub(crate) fn find_missing_required_values(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if !self.is_attach_only && self.editor_path.is_empty() {
            missing.push(config_keys::EDITOR_PATH);
        }

        if self.uproject_path.is_empty() {
            missing.push(config_keys::UPROJECT_PATH);
        }
        missing
    }

    /// Check that the bridge has the runtime paths it needs.
    pub(crate) fn validate_required_paths(&self) -> Result<(), ConfigValidationError> {
        let missing = self.find_missing_required_values();
        if missing.is_empty() {
            return Ok(());
        }

        let details: Vec<&str> = missing
            .iter()
            .map(|key| match *key {
                config_keys::EDITOR_PATH => "UAIP_UE_EDITOR_PATH (env) / editor_path (config.json)",
                _ => "UAIP_UPROJECT_PATH (env) / uproject_path (config.json)",
            })
            .collect();
        Err(ConfigValidationError::new(
            ConfigErrorKind::MissingRequired,
            missing.first().copied(),
            format!(
                "The MCP bridge cannot start because the following required values are not \
set:\n  - {}\nSet them in your MCP client's env block (preferred) or in config.json next to \
the bridge executable.",
                details.join("\n  - ")
            ),
        ))
    }

    /// The paths derived from the current `uproject_path` and `role_name`.
    fn derived_paths(&self) -> ProjectDerivedPaths {
        derive_project_paths(&self.uproject_path, &self.role_name)
    }
}

/// The result of a load: the configuration and the warnings the caller should log.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LoadedConfig {
    /// The configuration.
    pub(crate) config: Config,

    /// Warnings about values that were replaced by defaults. They never contain the
    /// ignored value, except for numbers of the timeout profile.
    pub(crate) warnings: Vec<String>,
}

/// Where environment variables come from. A function so that tests need not touch the
/// process environment.
type EnvironmentLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The four timeout values the profile check covers.
type TimeoutProfile = (u64, u64, u64, u64);

/// Read a variable of the process environment.
pub(crate) fn process_environment(name: &str) -> Option<String> {
    std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

/// The default location of `config.json`: next to the running executable.
pub(crate) fn default_config_path() -> PathBuf {
    std::env::current_exe()
        // Without a known executable location the file is looked up in the current directory.
        .ok()
        .and_then(|executable| executable.parent().map(Path::to_path_buf))
        .unwrap_or_default()
        .join(CONFIG_FILE_NAME)
}

/// The name of the JSON type of `json_value`, for messages that must not show the value.
fn json_type_name(json_value: &Value) -> &'static str {
    match json_value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// The message for a file that cannot be used, ending with the advice to fix or move it.
fn damaged_file_message(config_path: &Path, what: &str) -> String {
    format!(
        "The UAIP MCP bridge configuration at {} {what}.\nEvery setting in that file would be \
ignored and the bridge would run on defaults, so it refuses to use it. Fix the file, or move it \
aside to run on defaults deliberately.",
        config_path.display()
    )
}

/// Read `config.json` and return its object, or an empty one when there is no such file.
fn read_config_file(config_path: &Path) -> Result<Map<String, Value>, ConfigValidationError> {
    let file_metadata = match std::fs::metadata(config_path) {
        Ok(file_metadata) => file_metadata,
        Err(io_error) if io_error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(io_error) => {
            return Err(ConfigValidationError::new(
                ConfigErrorKind::Unreadable,
                None,
                damaged_file_message(
                    config_path,
                    &format!("cannot be read ({:?})", io_error.kind()),
                ),
            ))
        }
    };

    if file_metadata.len() > MAX_CONFIG_FILE_SIZE_BYTES {
        return Err(ConfigValidationError::new(
            ConfigErrorKind::TooLarge,
            None,
            damaged_file_message(
                config_path,
                &format!(
                    "is {} bytes, over the {MAX_CONFIG_FILE_SIZE_BYTES}-byte limit for a \
configuration file",
                    file_metadata.len()
                ),
            ),
        ));
    }

    let bytes = std::fs::read(config_path).map_err(|io_error| {
        ConfigValidationError::new(
            ConfigErrorKind::Unreadable,
            None,
            damaged_file_message(
                config_path,
                &format!("cannot be read ({:?})", io_error.kind()),
            ),
        )
    })?;

    // A re-check of the size that was read: the file can grow between the two calls.
    if bytes.len() as u64 > MAX_CONFIG_FILE_SIZE_BYTES {
        return Err(ConfigValidationError::new(
            ConfigErrorKind::TooLarge,
            None,
            damaged_file_message(
                config_path,
                "is over the size limit for a configuration file",
            ),
        ));
    }

    if bytes.is_empty() {
        return Err(ConfigValidationError::new(
            ConfigErrorKind::Empty,
            None,
            damaged_file_message(config_path, "is empty (0 bytes)"),
        ));
    }

    // Saving the file from PowerShell writes a byte order mark, which the parser rejects.
    let content = bytes.strip_prefix(&UTF8_BYTE_ORDER_MARK).unwrap_or(&bytes);
    let text = std::str::from_utf8(content).map_err(|_| {
        ConfigValidationError::new(
            ConfigErrorKind::InvalidEncoding,
            None,
            damaged_file_message(config_path, "is not valid UTF-8"),
        )
    })?;

    // The error text of the parser is not passed through: only the position is reported.
    let parsed_value: Value = serde_json::from_str(text).map_err(|parse_error| {
        ConfigValidationError::new(
            ConfigErrorKind::NotJson,
            None,
            damaged_file_message(
                config_path,
                &format!(
                    "is not valid JSON (line {}, column {})",
                    parse_error.line(),
                    parse_error.column()
                ),
            ),
        )
    })?;

    match parsed_value {
        Value::Object(config_object) => Ok(config_object),
        other_value => Err(ConfigValidationError::new(
            ConfigErrorKind::NotAnObject,
            None,
            format!(
                "The UAIP MCP bridge configuration at {} is a {}, not an object. Every setting \
would be ignored.",
                config_path.display(),
                json_type_name(&other_value)
            ),
        )),
    }
}

/// The error for a key that holds a value of a JSON type it does not accept.
fn wrong_type(
    config_path: &Path,
    key_path: &str,
    found: &Value,
    expected: &str,
) -> ConfigValidationError {
    ConfigValidationError::new(
        ConfigErrorKind::WrongType,
        Some(key_path),
        format!(
            "The UAIP MCP bridge configuration at {} sets '{key_path}' to a {}, but that key \
accepts only {expected}.\nReading it any other way could change what the setting means, so the \
bridge refuses to use the configuration. Fix the value, or remove the key to use its default.",
            config_path.display(),
            json_type_name(found)
        ),
    )
}

/// The error for a key that holds a value of the right type that is not acceptable.
fn invalid_value(config_path: &Path, key_path: &str, requirement: &str) -> ConfigValidationError {
    ConfigValidationError::new(
        ConfigErrorKind::InvalidValue,
        Some(key_path),
        format!(
            "The UAIP MCP bridge configuration at {} sets '{key_path}' to a value that is not \
acceptable: {requirement}. Fix the value, or remove the key to use its default.",
            config_path.display()
        ),
    )
}

/// Read a boolean key, accepting only a JSON `true` or `false`. An absent key reads as the
/// default.
///
/// `"false"` written as a string used to read as true, which turned on a setting that was
/// written to be off; several of these keys relax a safety check.
fn read_config_bool(
    container: &Map<String, Value>,
    key: &str,
    is_enabled_by_default: bool,
    config_path: &Path,
    key_path: &str,
) -> Result<bool, ConfigValidationError> {
    match container.get(key) {
        None => Ok(is_enabled_by_default),
        Some(Value::Bool(is_enabled)) => Ok(*is_enabled),
        Some(other) => Err(wrong_type(config_path, key_path, other, "true or false")),
    }
}

/// Read a string key; an absent key reads as `None`.
fn read_config_string(
    container: &Map<String, Value>,
    key: &str,
    config_path: &Path,
) -> Result<Option<String>, ConfigValidationError> {
    match container.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(other) => Err(wrong_type(config_path, key, other, "a string")),
    }
}

/// An environment value wins over the file's; the file's is checked either way.
fn read_string_setting(
    environment_lookup: EnvironmentLookup<'_>,
    variable_name: &str,
    container: &Map<String, Value>,
    key: &str,
    config_path: &Path,
) -> Result<String, ConfigValidationError> {
    let file_value = read_config_string(container, key, config_path)?;
    Ok(environment_lookup(variable_name)
        .or(file_value)
        .unwrap_or_default())
}

/// Whether the editor accepts `role_name` as the name of a role.
///
/// The name becomes part of the role token file's path, so a separator, a drive or `..` in it
/// would reach a file outside the roles folder. The rule is the editor's own: a name it does
/// not accept cannot name a role.
fn is_valid_role_name(role_name: &str) -> bool {
    let length = role_name.encode_utf16().count();
    (1..=MAX_ROLE_NAME_LENGTH).contains(&length)
        && role_name
            .chars()
            .all(|character| character.is_alphanumeric() || matches!(character, '-' | '_'))
}

/// Whether an environment value turns an opt-in boolean on. `"on"` counts only when
/// `can_accept_on` is set.
fn is_truthy(value: &str, can_accept_on: bool) -> bool {
    let normalized = value.trim_matches(is_python_space).to_lowercase();
    TRUTHY_WORDS.contains(&normalized.as_str()) || (can_accept_on && normalized == TRUTHY_WORD_ON)
}

/// Read an opt-in boolean. The environment variable wins over `config.json`; the file's
/// value is checked even when the variable is set, so that a wrongly typed value cannot lie
/// in wait for the day the variable is removed.
fn read_bool_setting(
    environment_lookup: EnvironmentLookup<'_>,
    variable_name: &str,
    container: &Map<String, Value>,
    key: &str,
    can_accept_on: bool,
    config_path: &Path,
) -> Result<bool, ConfigValidationError> {
    let file_value = read_config_bool(container, key, false, config_path, key)?;
    Ok(match environment_lookup(variable_name) {
        Some(value) => is_truthy(&value, can_accept_on),
        None => file_value,
    })
}

/// Python's `int()` on a string: surrounding whitespace, an optional sign, ASCII digits with
/// single underscores between them.
fn parse_integer_text(text: &str) -> Option<i64> {
    let trimmed = text.trim_matches(is_python_space);
    let (is_negative, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    if digits.is_empty()
        || digits.starts_with(DIGIT_SEPARATOR)
        || digits.ends_with(DIGIT_SEPARATOR)
        || digits.contains("__")
        || !digits
            .chars()
            .all(|character| character.is_ascii_digit() || character == DIGIT_SEPARATOR)
    {
        return None;
    }

    let cleaned: String = digits
        .chars()
        .filter(|character| *character != DIGIT_SEPARATOR)
        .collect();
    // A number too large for `i64` is not a usable setting, so it reads as not a number.
    let magnitude: i64 = cleaned.parse().ok()?;
    Some(if is_negative { -magnitude } else { magnitude })
}

/// Read a whole-number key: a JSON number (a fractional part is dropped, like `int()`) or a
/// string of digits.
fn read_integer(
    container: &Map<String, Value>,
    key: &str,
    default_value: i64,
    config_path: &Path,
) -> Result<i64, ConfigValidationError> {
    match container.get(key) {
        None => Ok(default_value),
        Some(Value::Number(json_number)) => {
            if let Some(value) = json_number.as_i64() {
                Ok(value)
            } else if let Some(float_value) = json_number
                .as_f64()
                .filter(|float_value| float_value.abs() < MAX_FLOAT_MAGNITUDE_FOR_INTEGER)
            {
                Ok(float_value.trunc() as i64)
            } else {
                Err(invalid_value(
                    config_path,
                    key,
                    "the number is out of range",
                ))
            }
        }
        Some(Value::String(text)) => parse_integer_text(text)
            .ok_or_else(|| invalid_value(config_path, key, "the string is not a whole number")),
        Some(other) => Err(wrong_type(config_path, key, other, "a number")),
    }
}

/// Read a key holding a whole number of seconds that must not be negative.
fn read_seconds(
    container: &Map<String, Value>,
    key: &str,
    default_seconds: u64,
    config_path: &Path,
) -> Result<u64, ConfigValidationError> {
    let value = read_integer(container, key, default_seconds as i64, config_path)?;
    u64::try_from(value)
        .map_err(|_| invalid_value(config_path, key, "the value must not be negative"))
}

/// Read a key holding a non-negative, finite number of seconds, possibly fractional.
fn read_float_seconds(
    container: &Map<String, Value>,
    key: &str,
    default_seconds: f64,
    config_path: &Path,
) -> Result<f64, ConfigValidationError> {
    let seconds = match container.get(key) {
        None => default_seconds,
        Some(Value::Number(json_number)) => json_number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => text
            .trim_matches(is_python_space)
            .parse::<f64>()
            .unwrap_or(f64::NAN),
        Some(other) => return Err(wrong_type(config_path, key, other, "a number")),
    };
    if seconds.is_finite() && seconds >= 0.0 {
        Ok(seconds)
    } else {
        Err(invalid_value(
            config_path,
            key,
            "the value must be a non-negative number",
        ))
    }
}

/// The four-value timeout profile must satisfy
/// `health_poll_interval < unresponsive_timeout < command_timeout` and
/// `unresponsive_timeout < http_startup_timeout`. The four values interact but may be edited
/// independently, so any violation resets all four to their defaults. Returns the values
/// (health poll, unresponsive, command, startup) and the warning to log when they were reset.
fn validate_timeout_profile(
    health_poll_interval: u64,
    unresponsive_timeout: u64,
    command_timeout: u64,
    http_startup_timeout: u64,
) -> (TimeoutProfile, Option<String>) {
    let mut violations: Vec<String> = Vec::new();
    if health_poll_interval >= unresponsive_timeout {
        violations.push(format!(
            "health_poll_interval_seconds ({health_poll_interval}) must be < \
unresponsive_timeout_seconds ({unresponsive_timeout})"
        ));
    }

    if unresponsive_timeout >= command_timeout {
        violations.push(format!(
            "unresponsive_timeout_seconds ({unresponsive_timeout}) must be < \
command_timeout_seconds ({command_timeout})"
        ));
    }

    if unresponsive_timeout >= http_startup_timeout {
        violations.push(format!(
            "unresponsive_timeout_seconds ({unresponsive_timeout}) must be < \
http_startup_timeout_seconds ({http_startup_timeout})"
        ));
    }

    if violations.is_empty() {
        return (
            (
                health_poll_interval,
                unresponsive_timeout,
                command_timeout,
                http_startup_timeout,
            ),
            None,
        );
    }

    let warning = format!(
        "Timeout profile invariant violated: {}. Resetting health_poll_interval_seconds, \
unresponsive_timeout_seconds, command_timeout_seconds, and http_startup_timeout_seconds to \
defaults ({DEFAULT_HEALTH_POLL_INTERVAL_SECONDS}, {DEFAULT_UNRESPONSIVE_TIMEOUT_SECONDS}, \
{DEFAULT_COMMAND_TIMEOUT_SECONDS}, {DEFAULT_STARTUP_TIMEOUT_SECONDS}).",
        violations.join("; ")
    );
    (
        (
            DEFAULT_HEALTH_POLL_INTERVAL_SECONDS,
            DEFAULT_UNRESPONSIVE_TIMEOUT_SECONDS,
            DEFAULT_COMMAND_TIMEOUT_SECONDS,
            DEFAULT_STARTUP_TIMEOUT_SECONDS,
        ),
        Some(warning),
    )
}

/// `handshake_timeout_seconds` must be below `command_timeout_seconds`. A violation resets
/// only the handshake timeout.
fn validate_handshake_timeout(
    handshake_timeout: u64,
    command_timeout: u64,
) -> (u64, Option<String>) {
    if handshake_timeout < command_timeout {
        return (handshake_timeout, None);
    }

    (
        DEFAULT_HANDSHAKE_TIMEOUT_SECONDS,
        Some(format!(
            "Timeout invariant violated: handshake_timeout_seconds ({handshake_timeout}) must be < \
command_timeout_seconds ({command_timeout}). Resetting handshake_timeout_seconds to default \
({DEFAULT_HANDSHAKE_TIMEOUT_SECONDS})."
        )),
    )
}

/// Read, split and screen `UAIP_EDITOR_EXTRA_ARGUMENTS`; unset or empty gives no arguments.
///
/// The value is written by a person in the MCP client's env block, not by the agent, so the
/// UAIP ini override and the file-reading switches stay allowed here.
fn read_editor_extra_arguments(
    environment_lookup: EnvironmentLookup<'_>,
) -> Result<Vec<String>, ConfigValidationError> {
    let raw_value =
        environment_lookup(environment_variables::EDITOR_EXTRA_ARGUMENTS).unwrap_or_default();
    let invalid = |reason: String| {
        ConfigValidationError::new(
            ConfigErrorKind::InvalidExtraArguments,
            Some(environment_variables::EDITOR_EXTRA_ARGUMENTS),
            format!(
                "{} is invalid: {reason}. Fix or remove it in your MCP \
client's env block; the bridge does not launch the editor without arguments it was asked to \
pass.",
                environment_variables::EDITOR_EXTRA_ARGUMENTS
            ),
        )
    };

    let arguments = split_editor_extra_arguments(&raw_value)
        .map_err(|split_error| invalid(split_error.to_string()))?;
    validate_editor_extra_arguments(&arguments, false, false)
        .map_err(|screening_error| invalid(screening_error.to_string()))?;
    Ok(arguments)
}

/// Read the HTTP port: the environment variable wins, and an unusable one falls back to the
/// default with a warning; a bad file value is an error.
fn read_http_port(
    environment_lookup: EnvironmentLookup<'_>,
    config_object: &Map<String, Value>,
    config_path: &Path,
    warnings: &mut Vec<String>,
) -> Result<u16, ConfigValidationError> {
    let Some(raw_port) = environment_lookup(environment_variables::HTTP_PORT) else {
        let file_port = read_integer(
            config_object,
            config_keys::HTTP_PORT,
            i64::from(DEFAULT_HTTP_PORT),
            config_path,
        )?;
        return u16::try_from(file_port).map_err(|_| {
            invalid_value(
                config_path,
                config_keys::HTTP_PORT,
                "the port must be 0 to 65535",
            )
        });
    };

    // A value that is not a port number is reported below as a warning, not as an error.
    let parsed_port = parse_integer_text(&raw_port).and_then(|value| u16::try_from(value).ok());
    Ok(match parsed_port {
        Some(port) => port,
        None => {
            warnings.push(format!(
                "Invalid UAIP_HTTP_PORT; using default {DEFAULT_HTTP_PORT}."
            ));
            DEFAULT_HTTP_PORT
        }
    })
}

/// Load the configuration from `config_path` and the environment.
pub(crate) fn load_config(
    config_path: &Path,
    environment_lookup: EnvironmentLookup<'_>,
) -> Result<LoadedConfig, ConfigValidationError> {
    let data = read_config_file(config_path)?;
    let mut warnings: Vec<String> = Vec::new();

    // Existence is re-checked here rather than threaded out of the read, because an
    // absent file and a present-but-empty object give the same map.
    let config_load_status = if config_path.exists() {
        ConfigLoadStatus::Loaded
    } else {
        ConfigLoadStatus::Absent
    };
    let mut config_loaded_keys: Vec<String> = data.keys().cloned().collect();
    config_loaded_keys.sort();

    let editor_path = read_string_setting(
        environment_lookup,
        environment_variables::EDITOR_PATH,
        &data,
        config_keys::EDITOR_PATH,
        config_path,
    )?;
    let uproject_path = read_string_setting(
        environment_lookup,
        environment_variables::UPROJECT_PATH,
        &data,
        config_keys::UPROJECT_PATH,
        config_path,
    )?;
    let role_name = read_string_setting(
        environment_lookup,
        environment_variables::ROLE_NAME,
        &data,
        config_keys::ROLE_NAME,
        config_path,
    )?;
    if !role_name.is_empty() && !is_valid_role_name(&role_name) {
        return Err(invalid_value(
            config_path,
            config_keys::ROLE_NAME,
            "a role name (also one from UAIP_ROLE_NAME) holds only letters, digits, '-' and '_', \
and at most 64 characters",
        ));
    }
    let role_token = read_string_setting(
        environment_lookup,
        environment_variables::ROLE_TOKEN,
        &data,
        config_keys::ROLE_TOKEN,
        config_path,
    )?;

    let http_port = read_http_port(environment_lookup, &data, config_path, &mut warnings)?;

    let log_level = match read_config_string(&data, config_keys::LOG_LEVEL, config_path)? {
        Some(file_level) => {
            environment_lookup(environment_variables::LOG_LEVEL).unwrap_or(file_level)
        }
        None => environment_lookup(environment_variables::LOG_LEVEL)
            .unwrap_or_else(|| DEFAULT_LOG_LEVEL.to_owned()),
    }
    .to_uppercase();

    let is_scenario_enabled = read_bool_setting(
        environment_lookup,
        environment_variables::ENABLE_SCENARIO,
        &data,
        config_keys::ENABLE_SCENARIO,
        false,
        config_path,
    )?;
    let is_launch_attended = read_bool_setting(
        environment_lookup,
        environment_variables::LAUNCH_ATTENDED,
        &data,
        config_keys::LAUNCH_ATTENDED,
        false,
        config_path,
    )?;
    let is_attach_only = read_bool_setting(
        environment_lookup,
        environment_variables::ATTACH_ONLY,
        &data,
        config_keys::ATTACH_ONLY,
        false,
        config_path,
    )?;
    let should_log_to_file = read_bool_setting(
        environment_lookup,
        environment_variables::LOG_TO_FILE,
        &data,
        config_keys::LOG_TO_FILE,
        true,
        config_path,
    )?;
    let is_reload_launch_command_allowed = read_bool_setting(
        environment_lookup,
        environment_variables::ALLOW_RELOAD_LAUNCH_COMMAND,
        &data,
        config_keys::ALLOW_RELOAD_LAUNCH_COMMAND,
        true,
        config_path,
    )?;
    let is_reload_uaip_ini_override_allowed = read_bool_setting(
        environment_lookup,
        environment_variables::ALLOW_RELOAD_UAIP_INI_OVERRIDE,
        &data,
        config_keys::ALLOW_RELOAD_UAIP_INI_OVERRIDE,
        true,
        config_path,
    )?;
    let is_reload_engine_command_arguments_allowed = read_bool_setting(
        environment_lookup,
        environment_variables::ALLOW_RELOAD_ENGINE_COMMAND_ARGUMENTS,
        &data,
        config_keys::ALLOW_RELOAD_ENGINE_COMMAND_ARGUMENTS,
        true,
        config_path,
    )?;
    let is_reload_bridge_code_allowed = read_bool_setting(
        environment_lookup,
        environment_variables::ALLOW_RELOAD_BRIDGE_CODE,
        &data,
        config_keys::ALLOW_RELOAD_BRIDGE_CODE,
        true,
        config_path,
    )?;
    let is_reload_project_switch_allowed = read_bool_setting(
        environment_lookup,
        environment_variables::ALLOW_RELOAD_PROJECT_SWITCH,
        &data,
        config_keys::ALLOW_RELOAD_PROJECT_SWITCH,
        true,
        config_path,
    )?;
    let is_unverified_port_owner_allowed = read_bool_setting(
        environment_lookup,
        environment_variables::ALLOW_UNVERIFIED_PORT_OWNER,
        &data,
        config_keys::ALLOW_UNVERIFIED_PORT_OWNER,
        true,
        config_path,
    )?;
    // Read from config.json only: it has no environment variable.
    let is_unverified_attach_allowed = read_config_bool(
        &data,
        config_keys::ALLOW_UNVERIFIED_ATTACH,
        false,
        config_path,
        config_keys::ALLOW_UNVERIFIED_ATTACH,
    )?;

    let editor_extra_arguments = read_editor_extra_arguments(environment_lookup)?;

    // A wrongly typed "inline_artifacts" (people write `true` instead of an object) is
    // reported and the defaults are used, as the Python bridge does.
    let empty_object = Map::new();
    let inline_container = match data.get(config_keys::INLINE_ARTIFACTS) {
        None => &empty_object,
        Some(Value::Object(inline_object)) => inline_object,
        Some(other) => {
            warnings.push(format!(
                "Invalid 'inline_artifacts' value type ({}); expected object. Using defaults.",
                json_type_name(other)
            ));
            &empty_object
        }
    };
    let should_inline_image_artifacts = read_config_bool(
        inline_container,
        config_keys::INLINE_IMAGE,
        false,
        config_path,
        config_keys::INLINE_IMAGE_PATH,
    )?;
    let should_inline_json_artifacts = read_config_bool(
        inline_container,
        config_keys::INLINE_JSON,
        false,
        config_path,
        config_keys::INLINE_JSON_PATH,
    )?;
    let should_inline_text_artifacts = read_config_bool(
        inline_container,
        config_keys::INLINE_TEXT,
        false,
        config_path,
        config_keys::INLINE_TEXT_PATH,
    )?;

    let http_startup_timeout = read_seconds(
        &data,
        config_keys::HTTP_STARTUP_TIMEOUT_SECONDS,
        DEFAULT_STARTUP_TIMEOUT_SECONDS,
        config_path,
    )?;
    let command_timeout = read_seconds(
        &data,
        config_keys::COMMAND_TIMEOUT_SECONDS,
        DEFAULT_COMMAND_TIMEOUT_SECONDS,
        config_path,
    )?;
    let health_poll_interval = read_seconds(
        &data,
        config_keys::HEALTH_POLL_INTERVAL_SECONDS,
        DEFAULT_HEALTH_POLL_INTERVAL_SECONDS,
        config_path,
    )?;
    let unresponsive_timeout = read_seconds(
        &data,
        config_keys::UNRESPONSIVE_TIMEOUT_SECONDS,
        DEFAULT_UNRESPONSIVE_TIMEOUT_SECONDS,
        config_path,
    )?;
    let handshake_timeout = read_seconds(
        &data,
        config_keys::HANDSHAKE_TIMEOUT_SECONDS,
        DEFAULT_HANDSHAKE_TIMEOUT_SECONDS,
        config_path,
    )?;

    let (
        (health_poll_interval, unresponsive_timeout, command_timeout, http_startup_timeout),
        profile_warning,
    ) = validate_timeout_profile(
        health_poll_interval,
        unresponsive_timeout,
        command_timeout,
        http_startup_timeout,
    );
    warnings.extend(profile_warning);
    let (handshake_timeout, handshake_warning) =
        validate_handshake_timeout(handshake_timeout, command_timeout);
    warnings.extend(handshake_warning);

    let runtime_config = Config {
        editor_path,
        uproject_path,
        http_port,
        http_startup_timeout_seconds: http_startup_timeout,
        command_timeout_seconds: command_timeout,
        log_level,
        health_poll_interval_seconds: health_poll_interval,
        unresponsive_timeout_seconds: unresponsive_timeout,
        probe_tcp_timeout_seconds: read_float_seconds(
            &data,
            config_keys::PROBE_TCP_TIMEOUT_SECONDS,
            DEFAULT_PROBE_TCP_TIMEOUT_SECONDS,
            config_path,
        )?,
        probe_ping_timeout_seconds: read_float_seconds(
            &data,
            config_keys::PROBE_PING_TIMEOUT_SECONDS,
            DEFAULT_PROBE_PING_TIMEOUT_SECONDS,
            config_path,
        )?,
        handshake_timeout_seconds: handshake_timeout,
        scenario_timeout_seconds: read_seconds(
            &data,
            config_keys::SCENARIO_TIMEOUT_SECONDS,
            DEFAULT_SCENARIO_TIMEOUT_SECONDS,
            config_path,
        )?,
        artifact_timeout_seconds: read_seconds(
            &data,
            config_keys::ARTIFACT_TIMEOUT_SECONDS,
            DEFAULT_ARTIFACT_TIMEOUT_SECONDS,
            config_path,
        )?,
        process_exit_wait_seconds: read_seconds(
            &data,
            config_keys::PROCESS_EXIT_WAIT_SECONDS,
            DEFAULT_PROCESS_EXIT_WAIT_SECONDS,
            config_path,
        )?,
        is_unverified_attach_allowed,
        // The token file settings are not read from config.json; the paths are derived from
        // the project.
        auth_token_file: String::new(),
        role_name,
        role_token: Secret::new(role_token),
        role_token_file: String::new(),
        is_scenario_enabled,
        is_launch_attended,
        editor_extra_arguments,
        is_attach_only,
        configured_http_port: http_port,
        should_inline_image_artifacts,
        should_inline_json_artifacts,
        should_inline_text_artifacts,
        should_log_to_file,
        is_reload_launch_command_allowed,
        is_reload_uaip_ini_override_allowed,
        is_reload_engine_command_arguments_allowed,
        is_reload_bridge_code_allowed,
        is_reload_project_switch_allowed,
        is_unverified_port_owner_allowed,
        config_source_path: config_path.to_path_buf(),
        config_load_status,
        config_loaded_keys,
    };

    Ok(LoadedConfig {
        config: runtime_config,
        warnings,
    })
}

/// Load the configuration using the process environment.
pub(crate) fn load_config_from_process_environment(
    config_path: &Path,
) -> Result<LoadedConfig, ConfigValidationError> {
    load_config(config_path, &process_environment)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// A scratch directory that is removed when dropped.
    struct ScratchDirectory {
        /// Path of the directory.
        directory_path: PathBuf,
    }

    impl ScratchDirectory {
        /// Create a directory that is unique to `label` and the current process.
        fn new(label: &str) -> Self {
            let directory_path = std::env::temp_dir().join(format!(
                "uaip-bridge-config-test-{label}-{}",
                std::process::id()
            ));
            std::fs::create_dir_all(&directory_path)
                .expect("the scratch directory under the temp directory can be created");
            Self { directory_path }
        }

        /// Write `bytes` as the directory's `config.json` and return its path.
        fn write(&self, bytes: &[u8]) -> PathBuf {
            let config_file_path = self.directory_path.join(CONFIG_FILE_NAME);
            std::fs::write(&config_file_path, bytes)
                .expect("the scratch config file can be written");
            config_file_path
        }
    }

    impl Drop for ScratchDirectory {
        fn drop(&mut self) {
            // Cleanup of a temporary directory is best effort; a leftover is harmless.
            let _ = std::fs::remove_dir_all(&self.directory_path);
        }
    }

    /// Load `config_path` with `variables` standing in for the process environment.
    fn load_with(
        config_path: &Path,
        variables: &[(&str, &str)],
    ) -> Result<LoadedConfig, ConfigValidationError> {
        let environment_variables: HashMap<String, String> = variables
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        load_config(config_path, &|name: &str| {
            environment_variables.get(name).cloned()
        })
    }

    /// Write `json` as a `config.json` named by `label` and load it with `variables`.
    fn load_json(
        label: &str,
        json: &str,
        variables: &[(&str, &str)],
    ) -> Result<LoadedConfig, ConfigValidationError> {
        let scratch = ScratchDirectory::new(label);
        let config_file_path = scratch.write(json.as_bytes());
        load_with(&config_file_path, variables)
    }

    #[test]
    fn an_absent_file_loads_defaults() {
        let scratch = ScratchDirectory::new("absent");
        let loaded = load_with(&scratch.directory_path.join("missing.json"), &[])
            .expect("an absent file loads the defaults");
        let loaded_config = loaded.config;
        assert_eq!(loaded_config.config_load_status, ConfigLoadStatus::Absent);
        assert!(loaded_config.config_loaded_keys.is_empty());
        assert_eq!(loaded_config.http_port, DEFAULT_HTTP_PORT);
        assert_eq!(loaded_config.log_level, DEFAULT_LOG_LEVEL);
        assert_eq!(
            loaded_config.command_timeout_seconds,
            DEFAULT_COMMAND_TIMEOUT_SECONDS
        );
        assert!(!loaded_config.is_reload_launch_command_allowed);
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn a_byte_order_mark_is_accepted() {
        let scratch = ScratchDirectory::new("bom");
        let mut bytes = UTF8_BYTE_ORDER_MARK.to_vec();
        bytes.extend_from_slice(br#"{"editor_path": "E", "uproject_path": "P"}"#);
        let config_file_path = scratch.write(&bytes);
        let loaded_config = load_with(&config_file_path, &[])
            .expect("a file with a byte order mark loads")
            .config;
        assert_eq!(loaded_config.editor_path, "E");
        assert_eq!(loaded_config.config_load_status, ConfigLoadStatus::Loaded);
        assert_eq!(
            loaded_config.config_loaded_keys,
            vec!["editor_path", "uproject_path"]
        );
    }

    #[test]
    fn an_environment_value_wins_over_the_file() {
        let loaded_config = load_json(
            "env-wins",
            r#"{"editor_path": "file", "http_port": 1111}"#,
            &[("UAIP_UE_EDITOR_PATH", "env"), ("UAIP_HTTP_PORT", "2222")],
        )
        .expect("a file with valid values loads")
        .config;
        assert_eq!(loaded_config.editor_path, "env");
        assert_eq!(loaded_config.http_port, 2222);
        assert_eq!(loaded_config.configured_http_port, 2222);
    }

    #[test]
    fn an_invalid_port_variable_falls_back_with_a_warning() {
        let loaded = load_json("bad-port", "{}", &[("UAIP_HTTP_PORT", "abc")])
            .expect("an invalid port variable is a warning, not an error");
        assert_eq!(loaded.config.http_port, DEFAULT_HTTP_PORT);
        assert_eq!(loaded.warnings.len(), 1);
        assert!(!loaded.warnings[0].contains("abc"));
    }

    #[test]
    fn a_zero_byte_file_is_refused_as_damaged() {
        let scratch = ScratchDirectory::new("zero");
        let config_file_path = scratch.write(b"");
        let validation_error =
            load_with(&config_file_path, &[]).expect_err("a zero-byte file is refused");
        assert_eq!(validation_error.kind, ConfigErrorKind::Empty);
        assert!(validation_error.is_file_damaged());
    }

    #[test]
    fn an_oversized_file_is_refused_before_it_is_parsed() {
        let scratch = ScratchDirectory::new("big");
        let config_file_path =
            scratch.write(&vec![b' '; (MAX_CONFIG_FILE_SIZE_BYTES + 1) as usize]);
        let validation_error =
            load_with(&config_file_path, &[]).expect_err("an oversized file is refused");
        assert_eq!(validation_error.kind, ConfigErrorKind::TooLarge);
    }

    #[test]
    fn broken_files_are_refused_without_echoing_their_content() {
        let validation_error = load_json("not-json", r#"{"role_token": "hunter2secret" "#, &[])
            .expect_err("truncated JSON is refused");
        assert_eq!(validation_error.kind, ConfigErrorKind::NotJson);
        assert!(!validation_error.message.contains("hunter2secret"));

        let validation_error = load_json("array", "[1]", &[]).expect_err("a JSON array is refused");
        assert_eq!(validation_error.kind, ConfigErrorKind::NotAnObject);

        let scratch = ScratchDirectory::new("utf8");
        let config_file_path = scratch.write(&[b'{', 0xFF, b'}']);
        assert_eq!(
            load_with(&config_file_path, &[])
                .expect_err("a file that is not UTF-8 is refused")
                .kind,
            ConfigErrorKind::InvalidEncoding
        );
    }

    #[test]
    fn a_boolean_written_as_a_string_is_refused_by_key_without_its_value() {
        for key in CONFIG_BOOL_KEYS.iter().filter(|key| !key.contains('.')) {
            let json = format!(r#"{{"{key}": "falseSecretMarker"}}"#);
            let validation_error = load_json("bool", &json, &[])
                .expect_err("a boolean written as a string is refused");
            assert_eq!(validation_error.kind, ConfigErrorKind::WrongType, "{key}");
            assert_eq!(validation_error.key.as_deref(), Some(*key));
            assert!(!validation_error.message.contains("falseSecretMarker"));
        }
        let validation_error = load_json("inline", r#"{"inline_artifacts": {"json": 1}}"#, &[])
            .expect_err("a non-boolean inline switch is refused");
        assert_eq!(
            validation_error.key.as_deref(),
            Some("inline_artifacts.json")
        );
    }

    #[test]
    fn a_wrongly_typed_inline_artifacts_object_falls_back_with_a_warning() {
        let loaded = load_json("inline-true", r#"{"inline_artifacts": true}"#, &[])
            .expect("a wrongly typed inline_artifacts value is a warning, not an error");
        assert!(!loaded.config.should_inline_image_artifacts);
        assert_eq!(loaded.warnings.len(), 1);
    }

    #[test]
    fn a_checked_file_value_is_refused_even_when_the_variable_is_set() {
        let validation_error = load_json(
            "shadow",
            r#"{"launch_attended": "yes"}"#,
            &[("UAIP_LAUNCH_ATTENDED", "0")],
        )
        .expect_err("a wrongly typed file value is refused even when the variable is set");
        assert_eq!(validation_error.key.as_deref(), Some("launch_attended"));
    }

    #[test]
    fn truthy_variables_follow_each_settings_vocabulary() {
        let loaded = load_json(
            "truthy",
            "{}",
            &[
                ("UAIP_ENABLE_SCENARIO", " TRUE "),
                ("UAIP_LAUNCH_ATTENDED", "on"),
                ("UAIP_LOG_TO_FILE", "on"),
                ("UAIP_ALLOW_RELOAD_PROJECT_SWITCH", "Yes"),
            ],
        )
        .expect("truthy variables load");
        assert!(loaded.config.is_scenario_enabled);
        // "on" is accepted only by the settings that always accepted it.
        assert!(!loaded.config.is_launch_attended);
        assert!(loaded.config.should_log_to_file);
        assert!(loaded.config.is_reload_project_switch_allowed);
    }

    #[test]
    fn numbers_are_read_like_the_python_bridge_and_refused_by_key_otherwise() {
        let loaded_config = load_json(
            "numbers",
            concat!(
                r#"{"command_timeout_seconds": "200", "http_startup_timeout_seconds": 300.9, "#,
                r#""probe_tcp_timeout_seconds": 2}"#,
            ),
            &[],
        )
        .expect("numbers written as text or with a fraction load")
        .config;
        assert_eq!(loaded_config.command_timeout_seconds, 200);
        assert_eq!(loaded_config.http_startup_timeout_seconds, 300);
        assert_eq!(loaded_config.probe_tcp_timeout_seconds, 2.0);

        let validation_error =
            load_json("bad-number", r#"{"command_timeout_seconds": "soon"}"#, &[])
                .expect_err("a string that is not a number is refused");
        assert_eq!(validation_error.kind, ConfigErrorKind::InvalidValue);
        assert!(!validation_error.message.contains("soon"));

        let validation_error = load_json("neg-number", r#"{"command_timeout_seconds": -1}"#, &[])
            .expect_err("a negative number of seconds is refused");
        assert_eq!(
            validation_error.key.as_deref(),
            Some("command_timeout_seconds")
        );

        let validation_error = load_json("array-number", r#"{"http_port": []}"#, &[])
            .expect_err("an array where a number is expected is refused");
        assert_eq!(validation_error.kind, ConfigErrorKind::WrongType);
    }

    #[test]
    fn a_timeout_profile_violation_resets_all_four_values() {
        let loaded = load_json(
            "profile",
            concat!(
                r#"{"health_poll_interval_seconds": 40, "unresponsive_timeout_seconds": 30, "#,
                r#""command_timeout_seconds": 500}"#,
            ),
            &[],
        )
        .expect("a timeout profile violation is a warning, not an error");
        let loaded_config = loaded.config;
        assert_eq!(
            (
                loaded_config.health_poll_interval_seconds,
                loaded_config.unresponsive_timeout_seconds,
                loaded_config.command_timeout_seconds,
                loaded_config.http_startup_timeout_seconds
            ),
            (
                DEFAULT_HEALTH_POLL_INTERVAL_SECONDS,
                DEFAULT_UNRESPONSIVE_TIMEOUT_SECONDS,
                DEFAULT_COMMAND_TIMEOUT_SECONDS,
                DEFAULT_STARTUP_TIMEOUT_SECONDS
            )
        );
        assert_eq!(loaded.warnings.len(), 1);
    }

    #[test]
    fn a_handshake_violation_resets_only_the_handshake_timeout() {
        let loaded = load_json("handshake", r#"{"handshake_timeout_seconds": 999}"#, &[])
            .expect("a handshake violation is a warning, not an error");
        assert_eq!(
            loaded.config.handshake_timeout_seconds,
            DEFAULT_HANDSHAKE_TIMEOUT_SECONDS
        );
        assert_eq!(
            loaded.config.command_timeout_seconds,
            DEFAULT_COMMAND_TIMEOUT_SECONDS
        );
        assert_eq!(loaded.warnings.len(), 1);
    }

    #[test]
    fn extra_arguments_come_from_the_environment_and_are_screened() {
        let loaded_config = load_json(
            "extra",
            "{}",
            &[(
                environment_variables::EDITOR_EXTRA_ARGUMENTS,
                r#"-stomp2malloc -abslog="C:\My Logs\E.log" -ini:UAIP:[A]:B=C"#,
            )],
        )
        .expect("screened extra arguments load")
        .config;
        assert_eq!(
            loaded_config.editor_extra_arguments,
            vec![
                "-stomp2malloc",
                r"-abslog=C:\My Logs\E.log",
                "-ini:UAIP:[A]:B=C"
            ]
        );

        let validation_error = load_json(
            "extra-bad",
            "{}",
            &[(
                environment_variables::EDITOR_EXTRA_ARGUMENTS,
                "-uaip-mcp-enable",
            )],
        )
        .expect_err("a forbidden extra argument is refused");
        assert_eq!(
            validation_error.kind,
            ConfigErrorKind::InvalidExtraArguments
        );

        let validation_error = load_json(
            "extra-quote",
            "{}",
            &[(environment_variables::EDITOR_EXTRA_ARGUMENTS, "\"-a")],
        )
        .expect_err("an unbalanced quote in the extra arguments is refused");
        assert_eq!(
            validation_error.kind,
            ConfigErrorKind::InvalidExtraArguments
        );
    }

    #[test]
    fn debug_output_hides_the_role_token() {
        let loaded_config = load_json("secret", r#"{"role_token": "hunter2secret"}"#, &[])
            .expect("a file with a role token loads")
            .config;
        assert_eq!(loaded_config.role_token.expose(), "hunter2secret");
        assert!(!format!("{loaded_config:?}").contains("hunter2secret"));
    }

    #[test]
    fn derived_paths_follow_the_project_and_the_role() {
        let project_paths = derive_project_paths("D:/Proj/My.uproject", "ops");
        assert_eq!(
            project_paths.auth_token_file,
            Path::new("D:/Proj/Saved/UAIP/EditorHttpAuthToken.txt")
        );
        assert_eq!(
            project_paths.endpoint_descriptor_file,
            Path::new("D:/Proj/Saved/UAIP/EditorEndpoint.json")
        );
        assert_eq!(
            project_paths.role_token_file,
            Some(PathBuf::from("D:/Proj/Saved/UAIP/Roles/ops.token"))
        );
        assert_eq!(
            derive_project_paths("D:/Proj/My.uproject", "").role_token_file,
            None
        );
    }

    #[test]
    fn a_role_name_that_could_leave_the_roles_folder_is_refused_without_its_value() {
        for refused_name in [
            "..",
            "../hunter2",
            "..\\\\hunter2",
            "a/hunter2",
            "C:hunter2",
            "hunter2.token",
            "hunter2 x",
            "hunter2\\u0000",
            &"a".repeat(65),
        ] {
            let text = format!(r#"{{"role_name": "{refused_name}"}}"#);
            let refusal = load_json("role-name", &text, &[]).expect_err("the name is refused");
            assert_eq!(
                refusal.kind,
                ConfigErrorKind::InvalidValue,
                "{refused_name}"
            );
            assert!(!format!("{refusal:?}").contains("hunter2"));
        }
        assert_eq!(
            load_json("role-name", "{}", &[("UAIP_ROLE_NAME", "../hunter2")])
                .expect_err("the variable is checked too")
                .kind,
            ConfigErrorKind::InvalidValue
        );
        for accepted_name in [
            "ops",
            "Read-Only_2",
            "\u{904b}\u{7528}",
            &"a".repeat(64),
            "",
        ] {
            let text = format!(r#"{{"role_name": "{accepted_name}"}}"#);
            assert_eq!(
                load_json("role-name", &text, &[])
                    .expect("the name is accepted")
                    .config
                    .role_name,
                accepted_name
            );
        }
    }

    #[test]
    fn required_paths_depend_on_the_mode() {
        let mut loaded_config = load_json("required", "{}", &[])
            .expect("an empty object loads")
            .config;
        assert_eq!(
            loaded_config.find_missing_required_values(),
            vec!["editor_path", "uproject_path"]
        );
        assert_eq!(
            loaded_config
                .validate_required_paths()
                .expect_err("the required paths are missing")
                .kind,
            ConfigErrorKind::MissingRequired
        );
        loaded_config.is_attach_only = true;
        assert_eq!(
            loaded_config.find_missing_required_values(),
            vec!["uproject_path"]
        );
        loaded_config.uproject_path = "P".to_owned();
        assert!(loaded_config.validate_required_paths().is_ok());
    }

    #[test]
    fn integer_text_follows_python_int() {
        assert_eq!(parse_integer_text(" 12 "), Some(12));
        assert_eq!(parse_integer_text("+1_0"), Some(10));
        assert_eq!(parse_integer_text("-7"), Some(-7));
        assert_eq!(parse_integer_text("1__0"), None);
        assert_eq!(parse_integer_text("_1"), None);
        assert_eq!(parse_integer_text("1.5"), None);
        assert_eq!(parse_integer_text(""), None);
    }
}
