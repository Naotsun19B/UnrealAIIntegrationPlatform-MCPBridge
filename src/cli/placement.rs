//! Putting the executable in place: copy it in under a temporary name, move the current one
//! aside, take the final name, run the self-check on the result, and put the old executable back
//! when the placement or the self-check fails.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::cli::known_files::{backup_executable_file_name, is_backup_executable_name};
use crate::config::compat::bridge_version;
use crate::platform;

/// The name the new executable has while it is copied, before it takes the final name.
pub(crate) const NEW_EXECUTABLE_FILE_NAME: &str = "uaip-mcp-bridge.exe.new";

/// How long the placed executable may take to answer the self-check.
const SELF_CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// How often the self-check looks whether the executable has exited.
const SELF_CHECK_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// The command the self-check runs on the placed executable.
const SELF_CHECK_COMMAND: &str = "version";

/// Why the executable could not be placed.
#[derive(Debug)]
pub(crate) enum PlacementError {
    /// The new executable could not be copied next to the destination one.
    Copy(io::Error),

    /// The executable that is there could not be moved aside.
    MoveAside(io::Error),

    /// The new executable could not take the final name.
    Rename(io::Error),
}

impl PlacementError {
    /// Whether the folder refused the write, which an administrator or another folder fixes.
    pub(crate) fn is_permission_denied(&self) -> bool {
        let (Self::Copy(io_error) | Self::MoveAside(io_error) | Self::Rename(io_error)) = self;
        io_error.kind() == io::ErrorKind::PermissionDenied
    }
}

impl std::fmt::Display for PlacementError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Copy(io_error) => write!(formatter, "copying the executable: {io_error}"),
            Self::MoveAside(io_error) => {
                write!(formatter, "moving the current executable aside: {io_error}")
            }
            Self::Rename(io_error) => {
                write!(formatter, "giving the new executable its name: {io_error}")
            }
        }
    }
}

impl std::error::Error for PlacementError {}

/// Why the self-check of the placed executable failed.
#[derive(Debug)]
pub(crate) enum SelfCheckFailure {
    /// The executable could not be started.
    CouldNotStart(io::Error),

    /// The executable did not exit in time.
    TimedOut,

    /// The executable exited with a failure.
    ExitedWithFailure(Option<i32>),

    /// The executable's state could not be read.
    WaitFailed(io::Error),
}

impl std::fmt::Display for SelfCheckFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CouldNotStart(io_error) => write!(formatter, "it did not start: {io_error}"),
            Self::TimedOut => write!(formatter, "it did not exit within the time limit"),
            Self::ExitedWithFailure(Some(exit_code)) => {
                write!(formatter, "it exited with code {exit_code}")
            }
            Self::ExitedWithFailure(None) => write!(formatter, "it ended without an exit code"),
            Self::WaitFailed(io_error) => write!(formatter, "waiting for it failed: {io_error}"),
        }
    }
}

impl std::error::Error for SelfCheckFailure {}

/// How the self-check of a placed executable is run. It is a parameter so that tests need no
/// real executable.
pub(crate) type SelfCheck<'a> = &'a dyn Fn(&Path) -> Result<(), SelfCheckFailure>;

/// How the executable was put back after a failed self-check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Restoration {
    /// The executable that was moved aside is back under its name.
    Restored,

    /// There was nothing to put back, so the new executable was removed.
    RemovedNew,

    /// Putting it back failed.
    Failed,
}

/// Put the old executable back, or remove the new one when there was none.
pub(crate) fn restore_executable(
    destination_executable: &Path,
    moved_aside: Option<&Path>,
) -> Restoration {
    // Best effort: the new executable may be locked by a scanner for a moment; the rename that
    // follows then fails and is reported.
    let _ = fs::remove_file(destination_executable);
    match moved_aside {
        None => Restoration::RemovedNew,
        Some(moved_aside) => match fs::rename(moved_aside, destination_executable) {
            Ok(()) => Restoration::Restored,
            Err(_) => Restoration::Failed,
        },
    }
}

/// Copy the executable in under a temporary name, move the current one aside, and rename the new
/// one. Returns where the old executable went, or `None` when there was none. On a failure the
/// destination is as it was.
pub(crate) fn place_executable(
    source_executable: &Path,
    destination: &Path,
    destination_executable: &Path,
) -> Result<Option<PathBuf>, PlacementError> {
    let new_executable = destination.join(NEW_EXECUTABLE_FILE_NAME);
    if let Err(io_error) = fs::copy(source_executable, &new_executable) {
        // Best effort: a half-written temporary file is overwritten by the next run.
        let _ = fs::remove_file(&new_executable);
        return Err(PlacementError::Copy(io_error));
    }

    let mut moved_aside = None;
    if destination_executable.exists() {
        let backup_path = destination.join(backup_executable_file_name(
            bridge_version(),
            &timestamp_text(),
        ));
        if let Err(io_error) = fs::rename(destination_executable, &backup_path) {
            // Best effort, as above.
            let _ = fs::remove_file(&new_executable);
            return Err(PlacementError::MoveAside(io_error));
        }
        moved_aside = Some(backup_path);
    }

    if let Err(io_error) = fs::rename(&new_executable, destination_executable) {
        // Best effort: put the old one back; the temporary copy is removed either way.
        if let Some(backup_path) = &moved_aside {
            let _ = fs::rename(backup_path, destination_executable);
        }
        let _ = fs::remove_file(&new_executable);
        return Err(PlacementError::Rename(io_error));
    }
    Ok(moved_aside)
}

/// Delete the executables earlier runs moved aside, except the one this run just made. One that
/// is still running cannot be deleted and stays for the next run.
pub(crate) fn remove_earlier_backups(destination: &Path, keep: Option<&Path>) {
    let Ok(entries) = fs::read_dir(destination) else {
        return;
    };
    for entry in entries.flatten() {
        let entry_path = entry.path();
        let lowercase_name = entry.file_name().to_string_lossy().to_lowercase();
        if Some(entry_path.as_path()) == keep || !is_backup_executable_name(&lowercase_name) {
            continue;
        }
        // Best effort, as documented above.
        let _ = fs::remove_file(&entry_path);
    }
}

/// Run the placed executable with `version` and wait for it to exit.
pub(crate) fn run_self_check(executable_path: &Path) -> Result<(), SelfCheckFailure> {
    let mut child = Command::new(executable_path)
        .arg(SELF_CHECK_COMMAND)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(SelfCheckFailure::CouldNotStart)?;

    let started_at = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(exit_status)) if exit_status.success() => return Ok(()),
            Ok(Some(exit_status)) => {
                return Err(SelfCheckFailure::ExitedWithFailure(exit_status.code()));
            }
            Ok(None) => {}
            Err(io_error) => return Err(SelfCheckFailure::WaitFailed(io_error)),
        }

        if started_at.elapsed() >= SELF_CHECK_TIMEOUT {
            // Best effort: the child is ours and is being given up on.
            let _ = child.kill();
            let _ = child.wait();
            return Err(SelfCheckFailure::TimedOut);
        }
        std::thread::sleep(SELF_CHECK_POLL_INTERVAL);
    }
}
/// The local time as `YYYYMMDDHHMMSS`, for names.
fn timestamp_text() -> String {
    let now = platform::local_time();
    format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}",
        now.year, now.month, now.day, now.hour, now.minute, now.second
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::known_files::BRIDGE_EXECUTABLE_FILE_NAME;
    use crate::guides::test_support::Scratch;

    #[test]
    fn placing_moves_the_old_executable_aside_and_keeps_it_when_the_copy_fails() {
        let scratch_directory = Scratch::new();
        let destination = scratch_directory.directory_path.join("Bridge");
        fs::create_dir_all(&destination).unwrap();
        let destination_executable = destination.join(BRIDGE_EXECUTABLE_FILE_NAME);
        fs::write(&destination_executable, "old").unwrap();
        let source_executable = scratch_directory.write("Source/uaip-mcp-bridge.exe", "new");

        let moved_aside =
            place_executable(&source_executable, &destination, &destination_executable)
                .unwrap()
                .expect("the old executable was moved aside");

        assert_eq!(fs::read_to_string(&moved_aside).unwrap(), "old");
        assert_eq!(fs::read_to_string(&destination_executable).unwrap(), "new");
        assert!(is_backup_executable_name(
            &moved_aside
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_lowercase()
        ));

        let missing_source = scratch_directory.directory_path.join("Source/none.exe");
        assert!(place_executable(&missing_source, &destination, &destination_executable).is_err());
        assert_eq!(fs::read_to_string(&destination_executable).unwrap(), "new");
    }
}
