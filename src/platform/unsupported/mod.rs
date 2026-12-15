//! Stub for platforms other than Windows. Version 1.0 supports Windows only.
//!
//! Every operation reports `Unsupported`, so the crate compiles elsewhere and a later port
//! only has to replace this module.

use std::fs::File;
use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::platform::{
    DescendantQuery, EditorLaunchRequest, FileLock, LaunchRefusal, LaunchRefusalKind,
    LaunchScriptHold, LaunchedProcess, PlatformError, PortOwnerBackend, ProcessIdentity,
    ProcessLauncher, ProcessQuery,
};

/// Nothing is forwarded: there is no console notification to receive.
pub(crate) fn forward_console_close(_on_close: impl Fn() + Send + Sync + 'static) {}

/// A file lock that can never be taken.
pub(crate) struct UnsupportedFileLock {
    /// Never held; keeps the type from being built outside this module.
    file: File,
}

impl FileLock for UnsupportedFileLock {
    fn try_acquire(_lock_file_path: &Path) -> Result<Option<Self>, PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn file(&mut self) -> &mut File {
        &mut self.file
    }
}

/// A port owner lookup that cannot answer.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct UnsupportedPortOwner;

impl PortOwnerBackend for UnsupportedPortOwner {
    fn listening_process_ids(
        &self,
        _host: Ipv4Addr,
        _port: u16,
    ) -> Result<Vec<u32>, PlatformError> {
        Err(PlatformError::Unsupported)
    }
}

/// Process questions that cannot be answered.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct UnsupportedProcesses;

impl ProcessQuery for UnsupportedProcesses {
    fn identity(&self, _pid: u32) -> Result<Option<ProcessIdentity>, PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn is_alive(&self, _process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn is_descendant(&self, _pid: u32, _ancestor_pid: u32) -> Result<bool, PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn find_live_descendants(
        &self,
        _descendant_query: &DescendantQuery<'_>,
    ) -> Result<Vec<ProcessIdentity>, PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn find_live_processes(
        &self,
        _name_patterns: &[String],
    ) -> Result<Vec<ProcessIdentity>, PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn read_command_line(
        &self,
        _process_identity: &ProcessIdentity,
    ) -> Result<Option<String>, PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn terminate(&self, _process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
        Err(PlatformError::Unsupported)
    }
}

/// The image path of a process, which cannot be read on this platform.
pub(crate) fn read_image_path(
    _process_identity: &ProcessIdentity,
) -> Result<Option<PathBuf>, PlatformError> {
    Err(PlatformError::Unsupported)
}

/// A script hold that never holds anything.
pub(crate) struct UnsupportedScriptHold;

impl LaunchScriptHold for UnsupportedScriptHold {
    fn close(&mut self) {}
}

/// A process that was never started.
pub(crate) struct UnsupportedProcess {
    /// Never read; keeps the type from being built outside this module.
    identity: ProcessIdentity,
}

impl LaunchedProcess for UnsupportedProcess {
    fn identity(&self) -> &ProcessIdentity {
        &self.identity
    }

    fn try_exit_code(&mut self) -> Result<Option<u32>, PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn kill(&mut self) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn wait_timeout(&mut self, _timeout: Duration) -> Result<Option<u32>, PlatformError> {
        Err(PlatformError::Unsupported)
    }
}

/// A launcher that starts nothing.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct UnsupportedLauncher;

impl ProcessLauncher for UnsupportedLauncher {
    type Process = UnsupportedProcess;
    type ScriptHold = UnsupportedScriptHold;

    fn should_hold_launch_script(
        &self,
        _configured_editor_path: &str,
        _editor_path: &Path,
    ) -> bool {
        true
    }

    fn hold_launch_script(
        &self,
        _editor_path: &Path,
    ) -> Result<UnsupportedScriptHold, LaunchRefusal> {
        Ok(UnsupportedScriptHold)
    }

    fn launch_editor(
        &self,
        _launch_request: &EditorLaunchRequest,
        _script_hold: Option<&UnsupportedScriptHold>,
    ) -> Result<UnsupportedProcess, LaunchRefusal> {
        Err(LaunchRefusal {
            kind: LaunchRefusalKind::EditorPathInvalid,
            message: "launching the editor is not supported on this platform".to_string(),
        })
    }
}

/// Resolve a path with links followed.
pub(crate) fn resolve_path(unresolved_path: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(unresolved_path)
}

/// A name pattern that matches exactly one image name.
pub(crate) fn executable_name_pattern(executable_name: &str) -> String {
    executable_name.to_string()
}
