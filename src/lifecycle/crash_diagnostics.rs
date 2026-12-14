//! Crash evidence on disk: the editor's crash marker and the newest crash report text.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Name of the diagnostics file inside a crash folder.
const DIAGNOSTICS_FILE_NAME: &str = "CrashDiagnostics.txt";

/// Name of the marker the editor writes while it runs and removes on a clean exit.
const CRASH_MARKER_FILE_NAME: &str = ".crashmarker";

/// Name of the project folder that holds the editor's saved data.
pub(crate) const SAVED_DIRECTORY_NAME: &str = "Saved";

/// Name of the folder inside the saved data that holds the UAIP files.
pub(crate) const UAIP_DIRECTORY_NAME: &str = "UAIP";

/// Name of the folder inside the saved data that holds one folder per crash.
const CRASHES_DIRECTORY_NAME: &str = "Crashes";

/// The crash marker's path: `<project dir>/Saved/UAIP/.crashmarker`.
pub(crate) fn crash_marker_path(project_directory: &Path) -> PathBuf {
    project_directory
        .join(SAVED_DIRECTORY_NAME)
        .join(UAIP_DIRECTORY_NAME)
        .join(CRASH_MARKER_FILE_NAME)
}

/// Whether the crash marker exists. Its age is deliberately not considered: the launch
/// path deletes it right before every launch, so a marker that exists belongs to the
/// editor the bridge deals with.
pub(crate) fn has_crash_marker(project_directory: &Path) -> bool {
    crash_marker_path(project_directory).is_file()
}

/// Delete the crash marker, ignoring a marker that is not there.
pub(crate) fn delete_crash_marker(project_directory: &Path) {
    // A marker that is already gone is the wanted end state, so the error is not interesting.
    let _ = std::fs::remove_file(crash_marker_path(project_directory));
}

/// The newest `Saved/Crashes/*/CrashDiagnostics.txt` by modification time. A missing folder
/// or an entry that cannot be inspected counts as "no diagnostics", so the errors are dropped.
pub(crate) fn find_latest_crash_diagnostics(project_directory: &Path) -> Option<PathBuf> {
    let crashes = project_directory
        .join(SAVED_DIRECTORY_NAME)
        .join(CRASHES_DIRECTORY_NAME);
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(crashes).ok()?.flatten() {
        let candidate = entry.path().join(DIAGNOSTICS_FILE_NAME);
        let Ok(modified) = std::fs::metadata(&candidate).and_then(|data| data.modified()) else {
            continue;
        };
        if newest.as_ref().is_none_or(|(best, _)| modified > *best) {
            newest = Some((modified, candidate));
        }
    }
    newest.map(|(_, path)| path)
}

/// The newest diagnostics file and its text. A file that cannot be read gives its path and
/// no text.
pub(crate) fn read_latest_crash_diagnostics(
    project_directory: &Path,
) -> (Option<PathBuf>, Option<String>) {
    let Some(path) = find_latest_crash_diagnostics(project_directory) else {
        return (None, None);
    };
    let text = std::fs::read(&path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    (Some(path), text)
}

/// The log message for the newest diagnostics, when there is one.
pub(crate) fn diagnostics_log_message(project_directory: &Path) -> Option<String> {
    let (path, text) = read_latest_crash_diagnostics(project_directory);
    let path = path?;
    Some(match text {
        Some(text) => format!("Latest crash diagnostics: {}\n{}", path.display(), text),
        None => format!("Latest crash diagnostics: {} (unreadable)", path.display()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh, empty folder for the test named `name`.
    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("uaip_crash_diag_{}_{}", name, std::process::id()));
        // The folder usually does not exist yet; only a leftover of an earlier run matters.
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn nothing_is_found_without_a_crashes_folder() {
        let directory = scratch("none");
        assert_eq!(read_latest_crash_diagnostics(&directory), (None, None));
        assert!(diagnostics_log_message(&directory).is_none());
        // Best-effort cleanup of a temporary folder; a leftover folder is harmless.
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn the_text_of_the_found_file_is_returned() {
        let directory = scratch("text");
        let crash = directory
            .join(SAVED_DIRECTORY_NAME)
            .join(CRASHES_DIRECTORY_NAME)
            .join("crash_1");
        std::fs::create_dir_all(&crash).unwrap();
        std::fs::write(crash.join(DIAGNOSTICS_FILE_NAME), "boom").unwrap();
        let (path, text) = read_latest_crash_diagnostics(&directory);
        assert!(path.is_some());
        assert_eq!(text.as_deref(), Some("boom"));
        assert!(diagnostics_log_message(&directory)
            .unwrap()
            .ends_with("\nboom"));
        // Best-effort cleanup of a temporary folder; a leftover folder is harmless.
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn the_marker_is_found_and_deleted() {
        let directory = scratch("marker");
        std::fs::create_dir_all(
            directory
                .join(SAVED_DIRECTORY_NAME)
                .join(UAIP_DIRECTORY_NAME),
        )
        .unwrap();
        std::fs::write(crash_marker_path(&directory), "").unwrap();
        assert!(has_crash_marker(&directory));
        delete_crash_marker(&directory);
        assert!(!has_crash_marker(&directory));
        // Best-effort cleanup of a temporary folder; a leftover folder is harmless.
        let _ = std::fs::remove_dir_all(directory);
    }
}
