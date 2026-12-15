//! The files a 1.x release of the Python bridge shipped, and the clean-up of them.
//!
//! The list is built from the zips of every 1.x release by `tools/generate_known_files.py` and
//! embedded as `known_files.json`. It tells two things apart: a folder that looks like a bridge
//! (so that an unrelated folder which merely carries the name is never touched) and the files an
//! install may delete. A file that is not in the list is never deleted.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;

/// The embedded list, as `tools/generate_known_files.py` writes it.
const KNOWN_FILES_JSON: &str = include_str!("known_files.json");

/// File name of the Rust bridge's executable.
pub(crate) const BRIDGE_EXECUTABLE_FILE_NAME: &str = "uaip-mcp-bridge.exe";

/// Name of the folder the Python bridge kept its virtual environment in.
pub(crate) const VIRTUAL_ENVIRONMENT_DIRECTORY_NAME: &str = ".venv";

/// File every Python virtual environment holds directly in its folder.
pub(crate) const VIRTUAL_ENVIRONMENT_MARKER_FILE_NAME: &str = "pyvenv.cfg";

/// Prefix of an executable that an earlier install moved aside (the version and the time follow).
const BACKUP_EXECUTABLE_PREFIX: &str = "uaip-mcp-bridge.";

/// Suffix of an executable that an earlier install moved aside.
const BACKUP_EXECUTABLE_SUFFIX: &str = ".old.exe";

/// One file of a 1.x release.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct KnownFile {
    /// Path relative to the bridge folder, with `/` as the separator.
    pub(crate) path: String,

    /// The first 1.x version whose zip held the file.
    pub(crate) first_version: String,
}

/// The whole embedded list.
#[derive(Debug, Deserialize)]
struct KnownFilesDocument {
    /// The 1.x versions whose zips the list was built from.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "only the tests read the source versions")
    )]
    source_versions: Vec<String>,

    /// Every file any of those zips held.
    files: Vec<KnownFile>,
}

/// What clearing a 1.x installation out of a folder would remove.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct LegacyCleanupPlan {
    /// Known files that exist in the folder and will be deleted, in deletion order.
    pub(crate) files_to_delete: Vec<PathBuf>,

    /// The virtual environment folder, when the folder holds a real one (not a link).
    pub(crate) virtual_environment: Option<PathBuf>,

    /// Folders that held known files. Each is removed once it is empty, deepest first;
    /// a folder that still holds something else stays.
    pub(crate) directories_to_prune: Vec<PathBuf>,

    /// Known files that exist but are links, which the clean-up does not follow or delete.
    pub(crate) skipped_links: Vec<PathBuf>,
}

impl LegacyCleanupPlan {
    /// Whether there is nothing to remove.
    pub(crate) fn is_empty(&self) -> bool {
        self.files_to_delete.is_empty() && self.virtual_environment.is_none()
    }
}

/// What a clean-up did. It stops at the first thing it cannot remove.
#[derive(Debug, Default)]
pub(crate) struct LegacyCleanupOutcome {
    /// Everything that was removed.
    pub(crate) removed: Vec<PathBuf>,

    /// Planned items that were not removed because the clean-up stopped.
    pub(crate) remaining: Vec<PathBuf>,

    /// The item that could not be removed and why, when the clean-up stopped early.
    pub(crate) failure: Option<(PathBuf, io::Error)>,
}

/// Every file a 1.x release shipped.
pub(crate) fn known_legacy_files() -> &'static [KnownFile] {
    &known_files_document().files
}

/// The 1.x versions the embedded list was built from.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "only the tests read the source versions")
)]
pub(crate) fn known_legacy_versions() -> &'static [String] {
    &known_files_document().source_versions
}

/// Whether a file of the folder is one a 1.x release shipped, or an executable of this bridge
/// (including one an earlier install moved aside). Used to decide whether a folder looks like
/// a bridge.
pub(crate) fn has_any_known_file(bridge_directory: &Path) -> bool {
    if known_legacy_files()
        .iter()
        .any(|known_file| bridge_directory.join(&known_file.path).is_file())
    {
        return true;
    }

    let Ok(entries) = fs::read_dir(bridge_directory) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let file_name = entry.file_name().to_string_lossy().to_lowercase();
        file_name == BRIDGE_EXECUTABLE_FILE_NAME || is_backup_executable_name(&file_name)
    })
}

/// Work out what clearing 1.x out of `bridge_directory` would remove. Nothing is changed.
/// `kept_files` names the known files that belong to this release in the folder: a 1.x release
/// shipped some files under the same names, and those must not be mistaken for leftovers.
pub(crate) fn plan_legacy_cleanup(
    bridge_directory: &Path,
    kept_files: &[&str],
) -> LegacyCleanupPlan {
    let mut cleanup_plan = LegacyCleanupPlan::default();
    let mut directories: HashSet<PathBuf> = HashSet::new();
    for known_file in known_legacy_files() {
        if kept_files.contains(&known_file.path.as_str()) {
            continue;
        }
        let file_path = bridge_directory.join(&known_file.path);
        let Ok(file_metadata) = fs::symlink_metadata(&file_path) else {
            continue;
        };
        if file_metadata.file_type().is_symlink() {
            cleanup_plan.skipped_links.push(file_path);
            continue;
        }
        if !file_metadata.is_file() {
            continue;
        }

        let mut ancestor = file_path.parent();
        while let Some(directory) = ancestor.filter(|candidate| *candidate != bridge_directory) {
            directories.insert(directory.to_path_buf());
            ancestor = directory.parent();
        }
        cleanup_plan.files_to_delete.push(file_path);
    }

    let virtual_environment = bridge_directory.join(VIRTUAL_ENVIRONMENT_DIRECTORY_NAME);
    match fs::symlink_metadata(&virtual_environment) {
        Ok(environment_metadata) if environment_metadata.file_type().is_symlink() => {
            cleanup_plan.skipped_links.push(virtual_environment);
        }
        Ok(environment_metadata) if environment_metadata.is_dir() => {
            cleanup_plan.virtual_environment = Some(virtual_environment);
        }
        _ => {}
    }

    // Deepest first, so that a folder is looked at after the folders inside it.
    let mut directories_to_prune: Vec<PathBuf> = directories.into_iter().collect();
    directories_to_prune.sort_by_key(|directory| std::cmp::Reverse(directory.components().count()));
    cleanup_plan.directories_to_prune = directories_to_prune;
    cleanup_plan
}

/// Carry out a clean-up plan. Files go first, then the folders they were in (only when empty),
/// then the virtual environment. It stops at the first failure and reports what was removed
/// and what was left.
pub(crate) fn run_legacy_cleanup(cleanup_plan: &LegacyCleanupPlan) -> LegacyCleanupOutcome {
    let mut cleanup_outcome = LegacyCleanupOutcome::default();
    let mut pending: Vec<&PathBuf> = cleanup_plan.files_to_delete.iter().collect();
    pending.extend(cleanup_plan.virtual_environment.iter());

    for (position, pending_path) in pending.iter().enumerate() {
        let removal = if pending_path.is_dir() {
            fs::remove_dir_all(pending_path)
        } else {
            fs::remove_file(pending_path)
        };
        match removal {
            Ok(()) => cleanup_outcome.removed.push((*pending_path).clone()),
            // A file that vanished since the plan was made is what was wanted.
            Err(io_error) if io_error.kind() == io::ErrorKind::NotFound => {}
            Err(io_error) => {
                cleanup_outcome.remaining = pending[position..]
                    .iter()
                    .map(|remaining_path| (*remaining_path).clone())
                    .collect();
                cleanup_outcome.failure = Some(((*pending_path).clone(), io_error));
                return cleanup_outcome;
            }
        }
    }

    for directory in &cleanup_plan.directories_to_prune {
        // `remove_dir` refuses a folder that is not empty, which is exactly the rule: only
        // an empty folder goes, and a folder that still holds a file of the operator stays.
        if fs::remove_dir(directory).is_ok() {
            cleanup_outcome.removed.push(directory.clone());
        }
    }
    cleanup_outcome
}

/// The file name an executable is moved aside to: the version and the time are in the name so
/// that every run gets a name of its own.
pub(crate) fn backup_executable_file_name(version: &str, timestamp: &str) -> String {
    format!("{BACKUP_EXECUTABLE_PREFIX}{version}.{timestamp}{BACKUP_EXECUTABLE_SUFFIX}")
}

/// Whether a lower-cased file name is an executable an earlier install moved aside.
pub(crate) fn is_backup_executable_name(lowercase_file_name: &str) -> bool {
    lowercase_file_name.starts_with(BACKUP_EXECUTABLE_PREFIX)
        && lowercase_file_name.ends_with(BACKUP_EXECUTABLE_SUFFIX)
}

/// The parsed embedded list.
fn known_files_document() -> &'static KnownFilesDocument {
    static DOCUMENT: OnceLock<KnownFilesDocument> = OnceLock::new();
    DOCUMENT.get_or_init(|| {
        serde_json::from_str(KNOWN_FILES_JSON)
            .expect("the embedded known_files.json is generated by a script and is valid")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guides::test_support::Scratch;

    #[test]
    fn the_embedded_list_parses_and_names_the_entry_script() {
        let known_paths: Vec<&str> = known_legacy_files()
            .iter()
            .map(|known_file| known_file.path.as_str())
            .collect();

        assert!(known_paths.contains(&"thin_proxy.py"));
        assert!(known_paths.contains(&"install/install.ps1"));
        assert!(!known_legacy_versions().is_empty());
        assert!(
            known_paths
                .iter()
                .all(|path| !path.contains('\\') && !path.starts_with('/')),
            "paths are relative and use `/`"
        );
    }

    #[test]
    fn a_folder_with_a_known_file_looks_like_a_bridge() {
        let scratch_directory = Scratch::new();
        scratch_directory.write("bridge/thin_proxy.py", "");

        assert!(has_any_known_file(
            &scratch_directory.directory_path.join("bridge")
        ));
    }

    #[test]
    fn a_folder_with_only_unrelated_files_does_not() {
        let scratch_directory = Scratch::new();
        scratch_directory.write("other/notes.txt", "");

        assert!(!has_any_known_file(
            &scratch_directory.directory_path.join("other")
        ));
    }

    #[test]
    fn a_moved_aside_executable_counts_as_a_bridge_file() {
        let scratch_directory = Scratch::new();
        scratch_directory.write("bridge/uaip-mcp-bridge.2.0.0.20261201.old.exe", "");

        assert!(has_any_known_file(
            &scratch_directory.directory_path.join("bridge")
        ));
    }

    #[test]
    fn the_plan_lists_known_files_and_the_environment_but_not_other_files() {
        let scratch_directory = Scratch::new();
        scratch_directory.write("bridge/thin_proxy.py", "");
        scratch_directory.write("bridge/install/install.ps1", "");
        scratch_directory.write("bridge/mine.txt", "");
        scratch_directory.write("bridge/.venv/pyvenv.cfg", "");
        let bridge_directory = scratch_directory.directory_path.join("bridge");

        let cleanup_plan = plan_legacy_cleanup(&bridge_directory, &[]);

        assert_eq!(cleanup_plan.files_to_delete.len(), 2);
        assert!(!cleanup_plan
            .files_to_delete
            .contains(&bridge_directory.join("mine.txt")));
        assert_eq!(
            cleanup_plan.virtual_environment,
            Some(bridge_directory.join(".venv"))
        );
        assert_eq!(
            cleanup_plan.directories_to_prune,
            vec![bridge_directory.join("install")]
        );
    }

    #[test]
    fn running_the_plan_keeps_a_file_the_list_does_not_know() {
        let scratch_directory = Scratch::new();
        scratch_directory.write("bridge/thin_proxy.py", "");
        scratch_directory.write("bridge/install/install.ps1", "");
        scratch_directory.write("bridge/install/mine.txt", "");
        scratch_directory.write("bridge/.venv/pyvenv.cfg", "");
        let bridge_directory = scratch_directory.directory_path.join("bridge");

        let cleanup_outcome = run_legacy_cleanup(&plan_legacy_cleanup(&bridge_directory, &[]));

        assert!(cleanup_outcome.failure.is_none());
        assert!(!bridge_directory.join("thin_proxy.py").exists());
        assert!(!bridge_directory.join(".venv").exists());
        assert!(bridge_directory.join("install/mine.txt").exists());
    }

    #[test]
    fn an_empty_plan_for_a_folder_without_legacy_files() {
        let scratch_directory = Scratch::new();
        scratch_directory.write("bridge/mine.txt", "");

        let cleanup_plan =
            plan_legacy_cleanup(&scratch_directory.directory_path.join("bridge"), &[]);

        assert!(cleanup_plan.is_empty());
    }
}
