//! Finding the Unreal Engine editor that a project is associated with.
//!
//! The `EngineAssociation` of a `.uproject` is either a version notation (`5.9`) or the
//! identifier of a source build in braces. It is repository content, so it is classified
//! before it is used to build any path or registry name.

use std::path::PathBuf;

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ, REG_SZ,
};

/// Editor binary below an engine root.
const EDITOR_BINARY_RELATIVE: [&str; 4] = ["Engine", "Binaries", "Win64", "UnrealEditor.exe"];

/// Registry key below which each installed engine version has a subkey.
const INSTALLED_ENGINE_KEY: &str = "SOFTWARE\\EpicGames\\Unreal Engine";

/// Name of the value that holds the install directory inside an installed engine's subkey.
const INSTALLED_ENGINE_VALUE: &str = "InstalledDirectory";

/// Registry key whose values map a source build identifier to its engine root.
const SOURCE_BUILD_KEY: &str = "SOFTWARE\\Epic Games\\Unreal Engine\\Builds";

/// Registry key that holds the Program Files directory.
const PROGRAM_FILES_KEY: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion";

/// Name of the value that holds the Program Files directory.
const PROGRAM_FILES_VALUE: &str = "ProgramFilesDir";

/// Directory the Epic Games launcher installs engines into.
const LAUNCHER_DIRECTORY: &str = "Epic Games";

/// Prefix of the directory name of a launcher-installed engine (`UE_5.9`).
const LAUNCHER_VERSION_PREFIX: &str = "UE_";

/// Display name of the machine-wide registry hive in the list of consulted sources.
const MACHINE_HIVE_NAME: &str = "HKLM";

/// Display name of the per-user registry hive in the list of consulted sources.
const USER_HIVE_NAME: &str = "HKCU";

/// Key of the engine association inside a `.uproject` descriptor.
const ENGINE_ASSOCIATION_KEY: &str = "EngineAssociation";

/// Environment variable that names the system drive.
const SYSTEM_DRIVE_VARIABLE: &str = "SystemDrive";

/// System drive assumed when the environment does not name one.
const DEFAULT_SYSTEM_DRIVE: &str = "C:";

/// Length of a source build identifier: 36 characters of a GUID plus the two braces.
const SOURCE_BUILD_IDENTIFIER_LENGTH: usize = 38;

/// Opening brace of a source build identifier.
const SOURCE_BUILD_OPEN_BRACE: u8 = b'{';

/// Closing brace of a source build identifier.
const SOURCE_BUILD_CLOSE_BRACE: u8 = b'}';

/// A version notation that stands for the current directory and so is never accepted.
const CURRENT_DIRECTORY_NAME: &str = ".";

/// A sequence that would climb out of the engine directory and so is never accepted.
const PARENT_DIRECTORY_SEQUENCE: &str = "..";

/// Size of one UTF-16 unit in bytes.
const BYTES_PER_UTF16_UNIT: usize = 2;

/// `GetDriveTypeW`'s answer for a non-removable local disk.
const DRIVE_FIXED: u32 = 3;

/// The longest registry value read, in UTF-16 units.
const MAX_REGISTRY_STRING_UNITS: usize = 32_768;

/// Which form an `EngineAssociation` has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssociationKind {
    /// A version notation made of letters, digits, `.`, `_` and `-`.
    Version,

    /// The identifier of a source build, in braces.
    SourceBuild,
}

/// Why an `EngineAssociation` cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AssociationError {
    /// The key is missing, empty or not a string.
    Missing,

    /// The value is in neither accepted form.
    NotAccepted,

    /// The descriptor is not valid JSON.
    InvalidDescriptor,
}

/// Whether the text has the shape of a source build identifier: a GUID in braces.
fn is_source_build_identifier(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == SOURCE_BUILD_IDENTIFIER_LENGTH
        && bytes[0] == SOURCE_BUILD_OPEN_BRACE
        && bytes[SOURCE_BUILD_IDENTIFIER_LENGTH - 1] == SOURCE_BUILD_CLOSE_BRACE
        && bytes[1..SOURCE_BUILD_IDENTIFIER_LENGTH - 1]
            .iter()
            .all(|byte| byte.is_ascii_hexdigit() || *byte == b'-')
}

/// Decide which accepted form the association has. A version must be free of path
/// separators and of `..`, because it becomes part of a directory name.
pub(crate) fn classify_engine_association(
    association: &str,
) -> Result<AssociationKind, AssociationError> {
    if is_source_build_identifier(association) {
        return Ok(AssociationKind::SourceBuild);
    }
    let is_version_text = !association.is_empty()
        && association
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if is_version_text
        && association != CURRENT_DIRECTORY_NAME
        && !association.contains(PARENT_DIRECTORY_SEQUENCE)
    {
        return Ok(AssociationKind::Version);
    }
    Err(AssociationError::NotAccepted)
}

/// Read `EngineAssociation` out of the text of a `.uproject`.
pub(crate) fn engine_association_from_uproject(text: &str) -> Result<String, AssociationError> {
    let document: serde_json::Value =
        serde_json::from_str(text).map_err(|_| AssociationError::InvalidDescriptor)?;
    match document
        .get(ENGINE_ASSOCIATION_KEY)
        .and_then(|value| value.as_str())
    {
        Some(association) if !association.is_empty() => Ok(association.to_string()),
        _ => Err(AssociationError::Missing),
    }
}

/// The text as a NUL-terminated UTF-16 string for a wide Windows API.
fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Read one `REG_SZ` value. Any other type, including `REG_EXPAND_SZ`, is discarded
/// rather than expanded: expanding would hand the choice of directory to whoever sets the
/// environment, which is the input this resolution does not trust.
fn read_registry_string(hive: HKEY, key_path: &str, value_name: &str) -> Option<String> {
    let key_path = to_wide(key_path);
    let value_name = to_wide(value_name);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: both names are NUL-terminated and the out pointer is valid.
    let opened = unsafe { RegOpenKeyExW(hive, key_path.as_ptr(), 0, KEY_READ, &mut key) };
    if opened != ERROR_SUCCESS {
        return None;
    }

    let mut buffer = vec![0u16; MAX_REGISTRY_STRING_UNITS];
    let mut value_type: u32 = 0;
    let mut size_in_bytes = (buffer.len() * BYTES_PER_UTF16_UNIT) as u32;
    // SAFETY: the key is open, and the buffer is valid for `size_in_bytes` bytes.
    let queried = unsafe {
        RegQueryValueExW(
            key,
            value_name.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            buffer.as_mut_ptr().cast(),
            &mut size_in_bytes,
        )
    };
    // SAFETY: the key was opened above and is closed once.
    unsafe { RegCloseKey(key) };
    if queried != ERROR_SUCCESS || value_type != REG_SZ {
        return None;
    }

    let units = (size_in_bytes as usize / BYTES_PER_UTF16_UNIT).min(buffer.len());
    let length = buffer[..units]
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units);
    if length == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..length]))
}

/// The fixed local drives worth scanning, as `X:` roots. Network shares and removable
/// media are left out, and so is the system drive, whose launcher directory the Program
/// Files candidate already covers.
fn fixed_drives() -> Vec<String> {
    let system_drive = std::env::var(SYSTEM_DRIVE_VARIABLE)
        .ok()
        .filter(|drive| !drive.is_empty())
        .unwrap_or_else(|| DEFAULT_SYSTEM_DRIVE.to_string())
        .trim_end_matches(['\\', '/'])
        .to_uppercase();

    ('A'..='Z')
        .map(|letter| format!("{letter}:"))
        .filter(|root| *root != system_drive)
        .filter(|root| {
            let wide = to_wide(&format!("{root}\\"));
            // SAFETY: the root is a NUL-terminated wide string.
            unsafe { GetDriveTypeW(wide.as_ptr()) == DRIVE_FIXED }
        })
        .collect()
}

/// The editor binary below an engine root.
fn editor_binary_below(engine_root: PathBuf) -> PathBuf {
    EDITOR_BINARY_RELATIVE
        .iter()
        .fold(engine_root, |path, part| path.join(part))
}

/// Where the editor binary was looked for, and the candidates found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct EditorSearch {
    /// Candidate editor binaries in the order they should be tried.
    pub(crate) candidates: Vec<PathBuf>,

    /// A description of every source consulted, for a failure message.
    pub(crate) searched: Vec<String>,
}

/// Collect the candidate editor binaries: the registry (machine, then user), then the
/// Program Files directory, then, only when `is_drive_scan_allowed` is set, the fixed drives.
/// This runs from the most authoritative source to the least.
pub(crate) fn candidate_editor_paths(
    association: &str,
    association_kind: AssociationKind,
    is_drive_scan_allowed: bool,
) -> EditorSearch {
    let mut editor_search = EditorSearch::default();

    for (hive_name, hive) in [
        (MACHINE_HIVE_NAME, HKEY_LOCAL_MACHINE),
        (USER_HIVE_NAME, HKEY_CURRENT_USER),
    ] {
        let (key_path, value_name) = match association_kind {
            AssociationKind::SourceBuild => (SOURCE_BUILD_KEY.to_string(), association.to_string()),
            AssociationKind::Version => (
                format!("{INSTALLED_ENGINE_KEY}\\{association}"),
                INSTALLED_ENGINE_VALUE.to_string(),
            ),
        };
        editor_search
            .searched
            .push(format!("{hive_name}\\{key_path} -> {value_name}"));
        if let Some(engine_root) = read_registry_string(hive, &key_path, &value_name) {
            editor_search
                .candidates
                .push(editor_binary_below(PathBuf::from(engine_root)));
        }
    }

    if association_kind == AssociationKind::SourceBuild {
        // A source build has no predictable directory name: the remaining candidates are
        // built from a version notation, which this form does not carry.
        return editor_search;
    }

    let installation_name = format!("{LAUNCHER_VERSION_PREFIX}{association}");
    editor_search.searched.push(format!(
        "{MACHINE_HIVE_NAME}\\{PROGRAM_FILES_KEY} -> {PROGRAM_FILES_VALUE}, then <that \
            directory>\\{LAUNCHER_DIRECTORY}\\{installation_name}"
    ));
    if let Some(program_files) =
        read_registry_string(HKEY_LOCAL_MACHINE, PROGRAM_FILES_KEY, PROGRAM_FILES_VALUE)
    {
        editor_search.candidates.push(editor_binary_below(
            PathBuf::from(program_files)
                .join(LAUNCHER_DIRECTORY)
                .join(&installation_name),
        ));
    }

    if !is_drive_scan_allowed {
        editor_search
            .searched
            .push("fixed drives (not searched; scanning them is opt-in)".to_string());
        return editor_search;
    }

    for drive in fixed_drives() {
        editor_search.searched.push(format!(
            "{drive}\\{LAUNCHER_DIRECTORY}\\{installation_name}"
        ));
        editor_search.candidates.push(editor_binary_below(
            PathBuf::from(format!("{drive}\\"))
                .join(LAUNCHER_DIRECTORY)
                .join(&installation_name),
        ));
    }
    editor_search
}

/// The first candidate that is an existing file, with the sources that were consulted.
pub(crate) fn find_editor_executable(
    association: &str,
    is_drive_scan_allowed: bool,
) -> Result<(PathBuf, Vec<String>), (AssociationError, Vec<String>)> {
    let association_kind = classify_engine_association(association)
        .map_err(|association_error| (association_error, Vec::new()))?;
    let editor_search =
        candidate_editor_paths(association, association_kind, is_drive_scan_allowed);
    match editor_search
        .candidates
        .iter()
        .find(|candidate| candidate.is_file())
    {
        Some(found) => Ok((found.clone(), editor_search.searched)),
        None => Err((AssociationError::Missing, editor_search.searched)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_versions_and_source_builds() {
        assert_eq!(
            classify_engine_association("5.9"),
            Ok(AssociationKind::Version)
        );
        assert_eq!(
            classify_engine_association("{0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F9}"),
            Ok(AssociationKind::SourceBuild)
        );
    }

    #[test]
    fn refuses_anything_that_could_steer_a_path() {
        for value in [
            "..",
            ".",
            "5..9",
            "..\\x",
            "C:\\UE",
            "5.9/x",
            "",
            "a b",
            "{not-a-guid}",
        ] {
            assert_eq!(
                classify_engine_association(value),
                Err(AssociationError::NotAccepted),
                "{value}"
            );
        }
    }

    #[test]
    fn reads_the_association_from_a_descriptor() {
        assert_eq!(
            engine_association_from_uproject("{\"EngineAssociation\": \"5.9\"}").as_deref(),
            Ok("5.9")
        );
        assert_eq!(
            engine_association_from_uproject("{}"),
            Err(AssociationError::Missing)
        );
        assert_eq!(
            engine_association_from_uproject("{\"EngineAssociation\": \"\"}"),
            Err(AssociationError::Missing)
        );
        assert_eq!(
            engine_association_from_uproject("not json"),
            Err(AssociationError::InvalidDescriptor)
        );
    }

    #[test]
    fn a_source_build_has_no_directory_candidates() {
        let editor_search = candidate_editor_paths(
            "{00000000-0000-0000-0000-000000000000}",
            AssociationKind::SourceBuild,
            true,
        );
        assert!(editor_search
            .searched
            .iter()
            .all(|line| !line.contains("UE_")));
    }
}
