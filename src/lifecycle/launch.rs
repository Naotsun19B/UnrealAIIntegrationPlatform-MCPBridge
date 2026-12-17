//! Starting the editor: building the launch request from the configuration and mapping a
//! refusal to a lifecycle error. The platform does the actual process creation.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::config::load::Config;
use crate::log;
use crate::platform::{
    resolve_path, EditorLaunchRequest, LaunchRefusal, LaunchRefusalKind, ProcessLauncher,
};

/// The logger name these lines are written under.
const LOGGER: &str = "uaip.lifecycle";

/// The editor argument that enables the UAIP MCP transport.
const ENABLE_MCP_ARGUMENT: &str = "-uaip-mcp-enable";

/// Prefix of the editor argument that sets the HTTP port.
const HTTP_PORT_ARGUMENT_PREFIX: &str = "-uaip-http-port=";

/// The editor argument that stops it from pausing on a modal prompt.
const NO_PAUSE_ARGUMENT: &str = "-nopause";

/// The editor argument that suppresses dialogs.
const UNATTENDED_ARGUMENT: &str = "-unattended";

/// The editor argument that enables the scenario commands.
const ENABLE_SCENARIO_ARGUMENT: &str = "-uaip-enable-scenario";

/// The character the editor reads as a key/value separator in an argument.
const ARGUMENT_SEPARATOR: char = '=';

/// Why a launch did not happen or did not complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchErrorKind {
    /// The configuration refuses the launch (no editor path, unsafe argument, ...).
    Configuration,

    /// The bridge is a guest and must never launch an editor.
    GuestMode,

    /// Another bridge already drives this project.
    ProjectLockedByAnotherBridge,

    /// A process this bridge launched earlier still runs.
    PreviousLaunchStillRunning,

    /// The survivors file cannot be written, so the launch is not announced and not started.
    RecordUnwritable,

    /// The editor did not come up in time.
    StartupTimeout,

    /// The launched editor exited before it could be verified.
    ProcessExited,

    /// A configuration reload is replacing the values a launch would use.
    ReloadInProgress,

    /// An editor launch is refused while the editor does not answer.
    UnresponsiveEditor,

    /// Restarts are limited to three per minute.
    RestartRateLimited,

    /// The launch could not be started for an operating-system reason.
    Os,

    /// The lifecycle actor failed internally (a handler panicked or the actor is gone).
    Internal,

    /// The peer on the port was refused as this project's editor.
    PortRefused,
}

/// A failed launch with its text for the person who has to act on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LaunchError {
    /// Which kind of failure.
    pub(crate) kind: LaunchErrorKind,

    /// The message. It never contains the value of a launch argument.
    pub(crate) message: String,

    /// Which check refused the launch before any process existed, when one did.
    pub(crate) refusal: Option<LaunchRefusalReason>,
}

/// Why a launch was turned down before any process existed; what the status answer reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaunchRefusalReason {
    /// A check of the platform launcher or of the launch settings refused it.
    Check(LaunchRefusalKind),

    /// The record of launched editors could not be written.
    RecordUnwritable,
}

impl LaunchError {
    /// A launch error of the given kind.
    pub(crate) fn new(launch_error_kind: LaunchErrorKind, message: impl Into<String>) -> Self {
        let refusal = (launch_error_kind == LaunchErrorKind::RecordUnwritable)
            .then_some(LaunchRefusalReason::RecordUnwritable);
        Self {
            kind: launch_error_kind,
            message: message.into(),
            refusal,
        }
    }

    /// The same error, marked as refused by `launch_refusal_kind` before any process existed.
    pub(crate) fn refused_by(mut self, launch_refusal_kind: LaunchRefusalKind) -> Self {
        self.refusal = Some(LaunchRefusalReason::Check(launch_refusal_kind));
        self
    }
}

impl fmt::Display for LaunchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for LaunchError {}

impl From<LaunchRefusal> for LaunchError {
    fn from(launch_refusal: LaunchRefusal) -> Self {
        let refused_by = launch_refusal.kind;
        let kind = match launch_refusal.kind {
            LaunchRefusalKind::EditorPathInvalid
            | LaunchRefusalKind::BatchArgument
            | LaunchRefusalKind::ProjectPathArgument
            | LaunchRefusalKind::ScriptChanged
            | LaunchRefusalKind::ScriptUnheld => LaunchErrorKind::Configuration,
        };
        Self {
            kind,
            message: launch_refusal.message,
            refusal: Some(LaunchRefusalReason::Check(refused_by)),
        }
    }
}

/// The arguments the bridge passes to the editor itself, in order: the project path, then
/// the flags. The configured extra arguments are appended after these by the platform.
pub(crate) fn bridge_arguments(bridge_config: &Config) -> Vec<String> {
    let mut arguments = vec![
        bridge_config.uproject_path.clone(),
        ENABLE_MCP_ARGUMENT.to_owned(),
        format!("{HTTP_PORT_ARGUMENT_PREFIX}{}", bridge_config.http_port),
        NO_PAUSE_ARGUMENT.to_owned(),
    ];
    if !bridge_config.is_launch_attended {
        arguments.push(UNATTENDED_ARGUMENT.to_owned());
    }
    if bridge_config.is_scenario_enabled {
        arguments.push(ENABLE_SCENARIO_ARGUMENT.to_owned());
    }
    arguments
}

/// The editor path with links resolved, or as configured when it cannot be resolved.
fn resolve_editor_path(configured_editor_path: &str) -> PathBuf {
    resolve_path(Path::new(configured_editor_path))
        .unwrap_or_else(|_| PathBuf::from(configured_editor_path))
}

/// Build the launch request. An empty project path is refused here because the editor would open
/// its project browser and never answer, and a `=` in it because the editor would read it as a
/// key/value separator.
pub(crate) fn build_launch_request(
    bridge_config: &Config,
) -> Result<EditorLaunchRequest, LaunchError> {
    if bridge_config.is_attach_only {
        return Err(LaunchError::new(
            LaunchErrorKind::GuestMode,
            "This bridge runs in guest mode and never launches an editor.",
        ));
    }
    if bridge_config.editor_path.is_empty() {
        return Err(LaunchError::new(
            LaunchErrorKind::Configuration,
            "editor_path is not configured, so the editor cannot be launched.",
        )
        .refused_by(LaunchRefusalKind::EditorPathInvalid));
    }
    if bridge_config.uproject_path.is_empty() {
        return Err(LaunchError::new(
            LaunchErrorKind::Configuration,
            "uproject_path is not configured, so the editor cannot be launched.",
        )
        .refused_by(LaunchRefusalKind::ProjectPathArgument));
    }
    if bridge_config.uproject_path.contains(ARGUMENT_SEPARATOR) {
        return Err(LaunchError::new(
            LaunchErrorKind::Configuration,
            "The project path contains '=', which the editor would read as an argument separator.",
        )
        .refused_by(LaunchRefusalKind::ProjectPathArgument));
    }
    let editor_path = resolve_editor_path(&bridge_config.editor_path);
    let uproject_path = resolve_path(Path::new(&bridge_config.uproject_path))
        .unwrap_or_else(|_| Path::new(&bridge_config.uproject_path).to_path_buf());
    Ok(EditorLaunchRequest {
        configured_editor_path: bridge_config.editor_path.clone(),
        editor_path,
        uproject_path,
        bridge_arguments: bridge_arguments(bridge_config),
        extra_arguments: bridge_config.editor_extra_arguments.clone(),
    })
}

/// Hold the configured editor path open when it is a launch script, so that its content stays
/// what it was when the path was configured. Nothing is held for an executable, which would
/// block engine updates for as long as the bridge runs, nor for an empty path. A script that
/// cannot be held is only logged: the platform refuses to run it when a launch is asked for.
pub(crate) fn hold_configured_launch_script<L: ProcessLauncher>(
    launcher: &L,
    configured_editor_path: &str,
) -> Option<L::ScriptHold> {
    if configured_editor_path.is_empty() {
        return None;
    }
    let editor_path = resolve_editor_path(configured_editor_path);
    if !launcher.should_hold_launch_script(configured_editor_path, &editor_path) {
        return None;
    }
    match launcher.hold_launch_script(&editor_path) {
        Ok(script_hold) => Some(script_hold),
        Err(launch_refusal) => {
            log::debug(
                LOGGER,
                &format!("The launch script is not held: {}", launch_refusal.message),
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_becomes_a_configuration_error_with_the_same_message() {
        let launch_error = LaunchError::from(LaunchRefusal {
            kind: LaunchRefusalKind::BatchArgument,
            message: "refused".to_owned(),
        });
        assert_eq!(launch_error.kind, LaunchErrorKind::Configuration);
        assert_eq!(launch_error.message, "refused");
    }

    #[test]
    fn a_launch_without_a_project_path_is_refused() {
        let mut bridge_config =
            crate::config::load::load_config(Path::new("no-such-config-file.json"), &|_: &str| {
                None
            })
            .expect("the defaults load")
            .config;
        bridge_config.editor_path = "C:/UE/UnrealEditor.exe".to_owned();

        let launch_error =
            build_launch_request(&bridge_config).expect_err("the project path is missing");

        assert_eq!(launch_error.kind, LaunchErrorKind::Configuration);
        assert!(launch_error.message.contains("uproject_path"));
    }

    #[test]
    fn error_display_is_the_message() {
        let launch_error = LaunchError::new(LaunchErrorKind::StartupTimeout, "too slow");
        assert_eq!(launch_error.to_string(), "too slow");
    }
}
