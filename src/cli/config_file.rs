//! Creating, completing and repairing the bridge's `config.json` during install and repair.
//!
//! Only missing top-level keys are filled in; a value the operator wrote is never changed.
//! A file that cannot be read as a config is moved aside and recreated with the defaults.
//! Values are never put into a message: only key names are reported.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::config::load::config_keys;
use crate::config::pinned::IGNORED_BRIDGE_CODE_SETTING;
use crate::platform;

/// Name of the config file next to the bridge's executable.
pub(crate) const CONFIG_FILE_NAME: &str = "config.json";

/// Largest config file that is read, in bytes.
const MAX_CONFIG_FILE_SIZE_BYTES: u64 = 1024 * 1024;

/// The bytes a UTF-8 file may start with.
const UTF8_BYTE_ORDER_MARK: &[u8] = &[0xEF, 0xBB, 0xBF];

/// Prefix of the name a damaged config file is moved to (a timestamp follows).
const BROKEN_FILE_NAME_PREFIX: &str = "config.json.broken.";

/// Suffix of the temporary file a write goes through.
const TEMPORARY_FILE_SUFFIX: &str = ".tmp";

/// Most numbered names tried when the backup name is taken.
const MAX_BACKUP_NAME_ATTEMPTS: u32 = 100;

/// Keys that, when true, relax a safety limit.
const SAFETY_RELAXING_KEYS: &[&str] = &[
    config_keys::ALLOW_UNVERIFIED_ATTACH,
    config_keys::ALLOW_RELOAD_LAUNCH_COMMAND,
    config_keys::ALLOW_RELOAD_UAIP_INI_OVERRIDE,
    config_keys::ALLOW_RELOAD_ENGINE_COMMAND_ARGUMENTS,
    IGNORED_BRIDGE_CODE_SETTING,
    config_keys::ALLOW_RELOAD_PROJECT_SWITCH,
    config_keys::ALLOW_UNVERIFIED_PORT_OWNER,
];

/// Top-level keys that must be `true` or `false` when present.
const BOOLEAN_KEYS: &[&str] = &[
    config_keys::ENABLE_SCENARIO,
    config_keys::LAUNCH_ATTENDED,
    config_keys::ATTACH_ONLY,
    config_keys::LOG_TO_FILE,
];

/// Keys inside the inline artifacts section that must be `true` or `false` when present.
const INLINE_ARTIFACT_KEYS: &[&str] = &[
    config_keys::INLINE_IMAGE,
    config_keys::INLINE_JSON,
    config_keys::INLINE_TEXT,
];

/// How a config file was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigMergeStatus {
    /// There was no file and one was written with the defaults.
    Created,

    /// Missing keys were added or a byte order mark was dropped.
    Updated,

    /// The file already had everything and was left alone.
    Unchanged,
}

/// What happens to `editor_path` in the config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditorPathStatus {
    /// The file already holds a value for the key, whatever it is. It is never changed.
    Kept,

    /// The key is missing or empty and the detected editor path is written into it.
    Filled(String),

    /// The key is missing or empty and no editor was detected, so it stays unset.
    NotDetected,
}

/// What a merge found and did. Only key names are carried, except for the editor path that
/// was detected on this machine and is written into the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigMergeReport {
    /// How the file was changed.
    pub(crate) status: ConfigMergeStatus,

    /// Keys that were added with their defaults, and `editor_path` when it was filled.
    pub(crate) added_keys: Vec<String>,

    /// What happens to `editor_path`.
    pub(crate) editor_path_status: EditorPathStatus,

    /// Safety-relaxing keys that are set to true, so the operator can check them.
    pub(crate) safety_relaxing_keys: Vec<String>,

    /// Keys that must be true or false but hold another type. They are not fixed.
    pub(crate) wrongly_typed_keys: Vec<String>,
}

/// Why a config file could not be used.
#[derive(Debug)]
pub(crate) enum ConfigFileError {
    /// The file could not be read.
    Unreadable(io::Error),

    /// The file is larger than the limit.
    TooLarge,

    /// The file has no bytes.
    Empty,

    /// The file is not UTF-8.
    InvalidEncoding,

    /// The file is not JSON.
    NotJson,

    /// The file is JSON but not an object.
    NotAnObject,

    /// The file or its temporary copy could not be written, moved or removed.
    WriteFailed(io::Error),
}

impl ConfigFileError {
    /// Whether the file's content is what is wrong, so moving it aside and recreating it helps.
    /// A file that cannot be read or written is not damaged content.
    pub(crate) fn is_damaged_content(&self) -> bool {
        !matches!(self, Self::Unreadable(_) | Self::WriteFailed(_))
    }
}

impl fmt::Display for ConfigFileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(io_error) => write!(formatter, "cannot be read: {io_error}"),
            Self::TooLarge => write!(formatter, "is larger than 1 MiB"),
            Self::Empty => write!(formatter, "is empty"),
            Self::InvalidEncoding => write!(formatter, "is not UTF-8"),
            Self::NotJson => write!(formatter, "is not valid JSON"),
            Self::NotAnObject => write!(formatter, "is not a JSON object"),
            Self::WriteFailed(io_error) => write!(formatter, "cannot be written: {io_error}"),
        }
    }
}

impl std::error::Error for ConfigFileError {}

/// The values a new config file starts with.
fn default_config() -> Map<String, Value> {
    let defaults = json!({
        config_keys::HTTP_STARTUP_TIMEOUT_SECONDS: 120,
        config_keys::COMMAND_TIMEOUT_SECONDS: 180,
        config_keys::LOG_LEVEL: "INFO",
        config_keys::ENABLE_SCENARIO: false,
        config_keys::INLINE_ARTIFACTS: {
            config_keys::INLINE_IMAGE: false,
            config_keys::INLINE_JSON: false,
            config_keys::INLINE_TEXT: false,
        },
    });
    match defaults {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Read a config file into a JSON object, and whether it started with a byte order mark.
fn read_config_object(config_path: &Path) -> Result<(Map<String, Value>, bool), ConfigFileError> {
    let file_size = fs::metadata(config_path)
        .map_err(ConfigFileError::Unreadable)?
        .len();
    if file_size > MAX_CONFIG_FILE_SIZE_BYTES {
        return Err(ConfigFileError::TooLarge);
    }
    let file_bytes = fs::read(config_path).map_err(ConfigFileError::Unreadable)?;
    if file_bytes.is_empty() {
        return Err(ConfigFileError::Empty);
    }

    let has_byte_order_mark = file_bytes.starts_with(UTF8_BYTE_ORDER_MARK);
    let content_bytes = file_bytes
        .strip_prefix(UTF8_BYTE_ORDER_MARK)
        .unwrap_or(&file_bytes);
    let content =
        std::str::from_utf8(content_bytes).map_err(|_| ConfigFileError::InvalidEncoding)?;
    match serde_json::from_str::<Value>(content).map_err(|_| ConfigFileError::NotJson)? {
        Value::Object(map) => Ok((map, has_byte_order_mark)),
        _ => Err(ConfigFileError::NotAnObject),
    }
}

/// Names of the safety-relaxing keys whose value is true. The ignored bridge-code key is left
/// out because it is removed rather than reported.
fn collect_safety_relaxing_keys(config: &Map<String, Value>) -> Vec<String> {
    SAFETY_RELAXING_KEYS
        .iter()
        .filter(|key| **key != IGNORED_BRIDGE_CODE_SETTING)
        .filter(|key| config.get(**key) == Some(&Value::Bool(true)))
        .map(|key| (*key).to_string())
        .collect()
}

/// Names of the keys that must be booleans but hold something else.
fn collect_wrongly_typed_keys(config: &Map<String, Value>) -> Vec<String> {
    let is_wrong = |value: Option<&Value>| value.is_some_and(|inner| !inner.is_boolean());
    let mut wrong_keys: Vec<String> = BOOLEAN_KEYS
        .iter()
        .chain(SAFETY_RELAXING_KEYS.iter())
        .filter(|key| is_wrong(config.get(**key)))
        .map(|key| (*key).to_string())
        .collect();
    if let Some(Value::Object(inline_artifacts)) = config.get(config_keys::INLINE_ARTIFACTS) {
        wrong_keys.extend(
            INLINE_ARTIFACT_KEYS
                .iter()
                .filter(|key| is_wrong(inline_artifacts.get(**key)))
                .map(|key| format!("{}.{key}", config_keys::INLINE_ARTIFACTS)),
        );
    }
    wrong_keys
}

/// Write a config object through a temporary file in the same folder, so a reader never sees
/// a half-written file. The text has no byte order mark and uses `\n`.
fn write_config_object(
    config_path: &Path,
    config: &Map<String, Value>,
) -> Result<(), ConfigFileError> {
    let mut text = serde_json::to_string_pretty(config).map_err(|_| ConfigFileError::NotJson)?;
    text.push('\n');

    let mut temporary_name = config_path.as_os_str().to_os_string();
    temporary_name.push(TEMPORARY_FILE_SUFFIX);
    let temporary_path = PathBuf::from(temporary_name);
    fs::write(&temporary_path, text).map_err(ConfigFileError::WriteFailed)?;
    fs::rename(&temporary_path, config_path).map_err(|io_error| {
        // Best effort: a stray temporary file is harmless and is overwritten next time.
        let _ = fs::remove_file(&temporary_path);
        ConfigFileError::WriteFailed(io_error)
    })
}

/// Decide what happens to `editor_path`. A value the operator wrote is kept; only a missing
/// key, a `null` or an empty string (which the bridge reads as unset) is filled.
fn decide_editor_path(
    config: &Map<String, Value>,
    detected_editor_path: Option<&str>,
) -> EditorPathStatus {
    let is_unset = match config.get(config_keys::EDITOR_PATH) {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.is_empty(),
        Some(_) => false,
    };
    if !is_unset {
        return EditorPathStatus::Kept;
    }
    match detected_editor_path {
        Some(editor_path) => EditorPathStatus::Filled(editor_path.to_owned()),
        None => EditorPathStatus::NotDetected,
    }
}

/// Write the detected editor path into the config when the decision says to, and name the key
/// among the added ones.
fn apply_editor_path(
    config: &mut Map<String, Value>,
    editor_path_status: &EditorPathStatus,
    added_keys: &mut Vec<String>,
) {
    if let EditorPathStatus::Filled(editor_path) = editor_path_status {
        config.insert(
            config_keys::EDITOR_PATH.to_owned(),
            Value::String(editor_path.clone()),
        );
        added_keys.push(config_keys::EDITOR_PATH.to_owned());
    }
}

/// Read the config file and report what a merge would find, without changing anything.
pub(crate) fn inspect_config_file(
    config_path: &Path,
    detected_editor_path: Option<&str>,
) -> Result<ConfigMergeReport, ConfigFileError> {
    if !config_path.exists() {
        let mut added_keys: Vec<String> = default_config().keys().cloned().collect();
        let editor_path_status = decide_editor_path(&Map::new(), detected_editor_path);
        if matches!(editor_path_status, EditorPathStatus::Filled(_)) {
            added_keys.push(config_keys::EDITOR_PATH.to_owned());
        }
        return Ok(ConfigMergeReport {
            status: ConfigMergeStatus::Created,
            added_keys,
            editor_path_status,
            safety_relaxing_keys: Vec::new(),
            wrongly_typed_keys: Vec::new(),
        });
    }

    let (config, has_byte_order_mark) = read_config_object(config_path)?;
    let mut added_keys: Vec<String> = default_config()
        .keys()
        .filter(|key| !config.contains_key(*key))
        .cloned()
        .collect();
    let editor_path_status = decide_editor_path(&config, detected_editor_path);
    if matches!(editor_path_status, EditorPathStatus::Filled(_)) {
        added_keys.push(config_keys::EDITOR_PATH.to_owned());
    }
    let status = if added_keys.is_empty() && !has_byte_order_mark {
        ConfigMergeStatus::Unchanged
    } else {
        ConfigMergeStatus::Updated
    };
    Ok(ConfigMergeReport {
        status,
        added_keys,
        editor_path_status,
        safety_relaxing_keys: collect_safety_relaxing_keys(&config),
        wrongly_typed_keys: collect_wrongly_typed_keys(&config),
    })
}

/// Create the config file with the defaults, or add the keys it lacks. Values already there are
/// kept. `detected_editor_path` fills `editor_path` only when the file has no value for it. A
/// file that cannot be read as a config is an error; see [`move_damaged_config_aside`].
pub(crate) fn merge_config_file(
    config_path: &Path,
    detected_editor_path: Option<&str>,
) -> Result<ConfigMergeReport, ConfigFileError> {
    if !config_path.exists() {
        let mut defaults = default_config();
        let editor_path_status = decide_editor_path(&defaults, detected_editor_path);
        let mut added_keys: Vec<String> = defaults.keys().cloned().collect();
        apply_editor_path(&mut defaults, &editor_path_status, &mut added_keys);
        write_config_object(config_path, &defaults)?;
        return Ok(ConfigMergeReport {
            status: ConfigMergeStatus::Created,
            added_keys,
            editor_path_status,
            safety_relaxing_keys: Vec::new(),
            wrongly_typed_keys: Vec::new(),
        });
    }

    let (mut config, has_byte_order_mark) = read_config_object(config_path)?;
    let mut added_keys = Vec::new();
    for (key, default_value) in default_config() {
        if !config.contains_key(&key) {
            config.insert(key.clone(), default_value);
            added_keys.push(key);
        }
    }
    let editor_path_status = decide_editor_path(&config, detected_editor_path);
    apply_editor_path(&mut config, &editor_path_status, &mut added_keys);

    let status = if added_keys.is_empty() && !has_byte_order_mark {
        ConfigMergeStatus::Unchanged
    } else {
        ConfigMergeStatus::Updated
    };
    if status == ConfigMergeStatus::Updated {
        write_config_object(config_path, &config)?;
    }
    Ok(ConfigMergeReport {
        status,
        added_keys,
        editor_path_status,
        safety_relaxing_keys: collect_safety_relaxing_keys(&config),
        wrongly_typed_keys: collect_wrongly_typed_keys(&config),
    })
}

/// Move a damaged config file to `config.json.broken.<timestamp>` and return where it went.
/// The caller then creates a new file with [`merge_config_file`].
pub(crate) fn move_damaged_config_aside(config_path: &Path) -> Result<PathBuf, ConfigFileError> {
    let now = platform::local_time();
    let timestamp = format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.year, now.month, now.day, now.hour, now.minute, now.second
    );
    let folder = config_path.parent().unwrap_or_else(|| Path::new("."));
    for attempt in 0..MAX_BACKUP_NAME_ATTEMPTS {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!("-{attempt}")
        };
        let backup_path = folder.join(format!("{BROKEN_FILE_NAME_PREFIX}{timestamp}{suffix}"));
        if backup_path.exists() {
            continue;
        }
        fs::rename(config_path, &backup_path).map_err(ConfigFileError::WriteFailed)?;
        return Ok(backup_path);
    }
    Err(ConfigFileError::WriteFailed(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free backup name for the damaged config file",
    )))
}

/// Whether the file holds the setting the bridge no longer honours. A file that cannot be used is
/// reported by the functions that complete it, so it counts as not holding the setting here.
pub(crate) fn has_ignored_bridge_code_setting(config_path: &Path) -> bool {
    read_config_object(config_path)
        .is_ok_and(|(config, _)| config.contains_key(IGNORED_BRIDGE_CODE_SETTING))
}

/// Remove the setting the bridge no longer honours from the file and return whether it was
/// there. A missing file is left alone; one that exists but cannot be used is an error.
pub(crate) fn remove_ignored_bridge_code_setting(
    config_path: &Path,
) -> Result<bool, ConfigFileError> {
    if !config_path.exists() {
        return Ok(false);
    }

    let (mut config, _) = read_config_object(config_path)?;
    if config.remove(IGNORED_BRIDGE_CODE_SETTING).is_none() {
        return Ok(false);
    }
    write_config_object(config_path, &config)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guides::test_support::Scratch;

    #[test]
    fn a_missing_file_is_created_with_the_defaults() {
        let scratch_directory = Scratch::new();
        let config_path = scratch_directory.directory_path.join(CONFIG_FILE_NAME);

        let merge_report = merge_config_file(&config_path, None).expect("the merge succeeds");

        assert_eq!(merge_report.status, ConfigMergeStatus::Created);
        assert_eq!(
            merge_report.editor_path_status,
            EditorPathStatus::NotDetected
        );
        let (config, _) = read_config_object(&config_path).expect("the file reads back");
        assert_eq!(config["command_timeout_seconds"], 180);
        assert!(!config.contains_key(config_keys::EDITOR_PATH));
    }

    #[test]
    fn a_new_file_gets_the_detected_editor_path() {
        let scratch_directory = Scratch::new();
        let config_path = scratch_directory.directory_path.join(CONFIG_FILE_NAME);

        let merge_report =
            merge_config_file(&config_path, Some("C:/UE/UnrealEditor.exe")).expect("it merges");

        assert_eq!(
            merge_report.editor_path_status,
            EditorPathStatus::Filled("C:/UE/UnrealEditor.exe".to_owned())
        );
        assert!(merge_report
            .added_keys
            .contains(&config_keys::EDITOR_PATH.to_owned()));
        let (config, _) = read_config_object(&config_path).expect("the file reads back");
        assert_eq!(config[config_keys::EDITOR_PATH], "C:/UE/UnrealEditor.exe");
    }

    #[test]
    fn an_existing_editor_path_is_never_replaced() {
        let scratch_directory = Scratch::new();
        let config_path = scratch_directory.write(
            CONFIG_FILE_NAME,
            "{\"editor_path\": \"D:/Mine/Editor.exe\"}",
        );

        let merge_report =
            merge_config_file(&config_path, Some("C:/UE/UnrealEditor.exe")).expect("it merges");

        assert_eq!(merge_report.editor_path_status, EditorPathStatus::Kept);
        let (config, _) = read_config_object(&config_path).expect("the file reads back");
        assert_eq!(config[config_keys::EDITOR_PATH], "D:/Mine/Editor.exe");
    }

    #[test]
    fn a_value_of_another_type_is_kept_too() {
        let scratch_directory = Scratch::new();
        let config_path = scratch_directory.write(CONFIG_FILE_NAME, "{\"editor_path\": 5}");

        let merge_report =
            merge_config_file(&config_path, Some("C:/UE/UnrealEditor.exe")).expect("it merges");

        assert_eq!(merge_report.editor_path_status, EditorPathStatus::Kept);
        let (config, _) = read_config_object(&config_path).expect("the file reads back");
        assert_eq!(config[config_keys::EDITOR_PATH], 5);
    }

    #[test]
    fn an_empty_editor_path_counts_as_unset_and_is_filled() {
        let scratch_directory = Scratch::new();
        let config_path = scratch_directory.write(CONFIG_FILE_NAME, "{\"editor_path\": \"\"}");

        let merge_report =
            merge_config_file(&config_path, Some("C:/UE/UnrealEditor.exe")).expect("it merges");

        assert_eq!(
            merge_report.editor_path_status,
            EditorPathStatus::Filled("C:/UE/UnrealEditor.exe".to_owned())
        );
        let (config, _) = read_config_object(&config_path).expect("the file reads back");
        assert_eq!(config[config_keys::EDITOR_PATH], "C:/UE/UnrealEditor.exe");
    }

    #[test]
    fn an_inspection_reports_the_fill_without_writing_it() {
        let scratch_directory = Scratch::new();
        let config_path = scratch_directory.write(CONFIG_FILE_NAME, "{\"log_level\": \"INFO\"}");

        let merge_report = inspect_config_file(&config_path, Some("C:/UE/UnrealEditor.exe"))
            .expect("the inspection succeeds");

        assert_eq!(
            merge_report.editor_path_status,
            EditorPathStatus::Filled("C:/UE/UnrealEditor.exe".to_owned())
        );
        let (config, _) = read_config_object(&config_path).expect("the file reads back");
        assert!(!config.contains_key(config_keys::EDITOR_PATH));
    }

    #[test]
    fn a_merge_adds_missing_keys_and_keeps_existing_values() {
        let scratch_directory = Scratch::new();
        let config_path =
            scratch_directory.write(CONFIG_FILE_NAME, "{\"log_level\": \"DEBUG\", \"extra\": 1}");

        let merge_report = merge_config_file(&config_path, None).expect("the merge succeeds");

        assert_eq!(merge_report.status, ConfigMergeStatus::Updated);
        assert!(!merge_report.added_keys.contains(&"log_level".to_string()));
        let (config, _) = read_config_object(&config_path).expect("the file reads back");
        assert_eq!(config["log_level"], "DEBUG");
        assert_eq!(config["extra"], 1);
        assert_eq!(config["http_startup_timeout_seconds"], 120);
    }

    #[test]
    fn a_complete_file_is_left_unchanged() {
        let scratch_directory = Scratch::new();
        let config_path = scratch_directory.directory_path.join(CONFIG_FILE_NAME);
        merge_config_file(&config_path, None).expect("the file is created");

        let merge_report =
            merge_config_file(&config_path, None).expect("the second merge succeeds");

        assert_eq!(merge_report.status, ConfigMergeStatus::Unchanged);
    }

    #[test]
    fn a_byte_order_mark_is_accepted_and_dropped() {
        let scratch_directory = Scratch::new();
        let config_path = scratch_directory.directory_path.join(CONFIG_FILE_NAME);
        let mut file_bytes = UTF8_BYTE_ORDER_MARK.to_vec();
        file_bytes.extend_from_slice(b"{\"log_level\": \"INFO\"}");
        fs::write(&config_path, file_bytes).expect("the file is written");

        merge_config_file(&config_path, None).expect("the merge succeeds");

        let rewritten = fs::read(&config_path).expect("the file reads back");
        assert!(!rewritten.starts_with(UTF8_BYTE_ORDER_MARK));
    }

    #[test]
    fn damaged_files_are_reported_by_kind() {
        let scratch_directory = Scratch::new();
        let empty_path = scratch_directory.write("empty.json", "");
        let text_path = scratch_directory.write("text.json", "not json");
        let array_path = scratch_directory.write("array.json", "[1]");

        assert!(matches!(
            read_config_object(&empty_path),
            Err(ConfigFileError::Empty)
        ));
        assert!(matches!(
            read_config_object(&text_path),
            Err(ConfigFileError::NotJson)
        ));
        assert!(matches!(
            read_config_object(&array_path),
            Err(ConfigFileError::NotAnObject)
        ));
    }

    #[test]
    fn a_damaged_file_moves_aside_and_is_recreated() {
        let scratch_directory = Scratch::new();
        let config_path = scratch_directory.write(CONFIG_FILE_NAME, "not json");
        let merge_error = merge_config_file(&config_path, None).expect_err("the file is damaged");
        assert!(merge_error.is_damaged_content());

        let backup_path = move_damaged_config_aside(&config_path).expect("the file moves");
        let merge_report = merge_config_file(&config_path, None).expect("a new file is created");

        assert_eq!(
            fs::read_to_string(backup_path).expect("the backup reads"),
            "not json"
        );
        assert_eq!(merge_report.status, ConfigMergeStatus::Created);
    }

    #[test]
    fn safety_relaxing_keys_are_reported_by_name_only() {
        let scratch_directory = Scratch::new();
        let config_path = scratch_directory.write(
            CONFIG_FILE_NAME,
            "{\"allow_unverified_attach\": true, \"allow_reload_project_switch\": false, \
             \"allow_reload_bridge_code\": true}",
        );

        let merge_report =
            inspect_config_file(&config_path, None).expect("the inspection succeeds");

        assert_eq!(
            merge_report.safety_relaxing_keys,
            vec!["allow_unverified_attach".to_string()]
        );
    }

    #[test]
    fn a_key_with_the_wrong_type_is_named_and_not_fixed() {
        let scratch_directory = Scratch::new();
        let config_path = scratch_directory.write(
            CONFIG_FILE_NAME,
            "{\"attach_only\": \"yes\", \"inline_artifacts\": {\"image\": 1}}",
        );

        let merge_report = merge_config_file(&config_path, None).expect("the merge succeeds");

        assert!(merge_report
            .wrongly_typed_keys
            .contains(&"attach_only".to_string()));
        assert!(merge_report
            .wrongly_typed_keys
            .contains(&"inline_artifacts.image".to_string()));
        let (config, _) = read_config_object(&config_path).expect("the file reads back");
        assert_eq!(config["attach_only"], "yes");
    }

    #[test]
    fn the_ignored_bridge_code_setting_is_removed() {
        let scratch_directory = Scratch::new();
        let config_path = scratch_directory.write(
            CONFIG_FILE_NAME,
            "{\"allow_reload_bridge_code\": true, \"log_level\": \"INFO\"}",
        );

        let was_removed = remove_ignored_bridge_code_setting(&config_path).expect("it succeeds");

        assert!(was_removed);
        let (config, _) = read_config_object(&config_path).expect("the file reads back");
        assert!(!config.contains_key(IGNORED_BRIDGE_CODE_SETTING));
        assert_eq!(config["log_level"], "INFO");
    }
}
