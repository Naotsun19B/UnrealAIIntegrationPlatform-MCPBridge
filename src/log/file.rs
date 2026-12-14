//! Opt-in log file for the bridge.
//!
//! The bridge normally logs to standard error only, which the MCP client may discard. When
//! enabled, this module adds a rotating log file under the project's `Saved/UAIP/BridgeLogs`
//! folder, one file per bridge process, so that what the bridge decided can be read
//! afterwards. Folder, file naming, rotation size and the number of kept files are the same
//! as the Python bridge's, so that logs of both bridges live side by side.
//!
//! Records from third-party libraries are not filtered here as the Python bridge had to do:
//! the crate's dependencies write no log records of their own.

use std::collections::hash_map::RandomState;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::redact::is_python_space;
use super::{debug, format_line, lock_state, warning, Level};
use crate::platform::{self, LocalTime};

/// Logger name written on the line right after the file is opened. It is the Python
/// bridge's module name, kept so that both bridges write a byte-identical opening line.
const OPENING_LOGGER_NAME: &str = "bridge_log_file";

/// Size at which the log file rotates, in bytes.
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// Number of rotated files kept next to the current one.
const ROTATION_BACKUP_COUNT: u32 = 1;

/// Index of the single rotated file, which is named `<name>.1`.
const FIRST_BACKUP_INDEX: u32 = 1;

/// Number of bridge log files kept in the folder, rotated files included.
const KEPT_LOG_FILE_COUNT: usize = 20;

/// Folder, relative to the `.uproject`'s folder, that holds the bridge logs.
const LOG_DIRECTORY_PARTS: [&str; 3] = ["Saved", "UAIP", "BridgeLogs"];

/// Prefix shared by every bridge log file name.
const LOG_FILE_NAME_PREFIX: &str = "bridge-";

/// Extension of a bridge log file; rotated files carry a further `.<index>` after it.
const LOG_FILE_NAME_EXTENSION: &str = ".log";

/// Number of characters a line terminator counts for when the size limit is checked. The
/// Python handler counts it as one whatever the platform writes.
const TERMINATOR_CHARACTER_COUNT: u64 = 1;

/// Line terminator. The Python bridge wrote its file in text mode, which ends lines with
/// CR LF on Windows.
#[cfg(windows)]
const LINE_TERMINATOR: &str = "\r\n";

/// Line terminator. The Python bridge wrote its file in text mode, which ends lines with
/// LF outside Windows.
#[cfg(not(windows))]
const LINE_TERMINATOR: &str = "\n";

/// A log file that rotates to `<name>.1` when it reaches a size limit.
pub(crate) struct RotatingLogFile {
    /// Path of the current file.
    file_path: PathBuf,

    /// Open handle, `None` after a failed rotation until the next write reopens it.
    handle: Option<File>,

    /// Bytes in the current file.
    size_in_bytes: u64,

    /// Size at which a write rotates the file first.
    max_bytes: u64,

    /// Number of rotated files kept.
    backup_count: u32,
}

impl RotatingLogFile {
    /// Open (or create) the file for appending.
    pub(crate) fn open(log_path: &Path, max_bytes: u64, backup_count: u32) -> io::Result<Self> {
        let (handle, size_in_bytes) = open_for_append(log_path)?;
        Ok(Self {
            file_path: log_path.to_owned(),
            handle: Some(handle),
            size_in_bytes,
            max_bytes,
            backup_count,
        })
    }

    /// Path of the current file.
    pub(crate) fn path(&self) -> &Path {
        &self.file_path
    }

    /// Append one line, rotating first when the line would reach the size limit.
    ///
    /// Like the Python handler, the limit is compared with the current byte size plus the
    /// line's length in characters (terminator counted as one).
    pub(crate) fn write_line(&mut self, line: &str) -> io::Result<()> {
        if self.handle.is_none() {
            let (handle, size_in_bytes) = open_for_append(&self.file_path)?;
            self.handle = Some(handle);
            self.size_in_bytes = size_in_bytes;
        }

        let line_characters = line.chars().count() as u64 + TERMINATOR_CHARACTER_COUNT;
        if self.max_bytes > 0 && self.size_in_bytes + line_characters >= self.max_bytes {
            self.rotate()?;
        }

        let bytes = format!("{line}{LINE_TERMINATOR}").into_bytes();
        if let Some(handle) = self.handle.as_mut() {
            handle.write_all(&bytes)?;
            handle.flush()?;
        }
        self.size_in_bytes += bytes.len() as u64;
        Ok(())
    }

    /// Move the current file to `<name>.1` (replacing an older one) and start a new file.
    fn rotate(&mut self) -> io::Result<()> {
        self.handle = None;
        if self.backup_count > 0 {
            let backup = backup_path(&self.file_path, FIRST_BACKUP_INDEX);
            if backup.exists() {
                fs::remove_file(&backup)?;
            }

            if self.file_path.exists() {
                fs::rename(&self.file_path, &backup)?;
            }
        }

        let (handle, size_in_bytes) = open_for_append(&self.file_path)?;
        self.handle = Some(handle);
        self.size_in_bytes = size_in_bytes;
        Ok(())
    }
}

/// Path of the rotated file with the given index, `<name>.<index>`.
fn backup_path(original_path: &Path, index: u32) -> PathBuf {
    let mut name = original_path.as_os_str().to_owned();
    name.push(format!(".{index}"));
    PathBuf::from(name)
}

/// Open the file for appending and return the handle with the size it already has.
fn open_for_append(append_path: &Path) -> io::Result<(File, u64)> {
    let handle = OpenOptions::new()
        .create(true)
        .append(true)
        .open(append_path)?;
    let size_in_bytes = handle.metadata()?.len();
    Ok((handle, size_in_bytes))
}

/// Eight lower-case hex digits that differ between processes.
///
/// `RandomState` is seeded from the operating system's random source, which avoids a
/// dependency on a random number crate for a value that only keeps file names apart.
fn random_hex_suffix() -> String {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    format!("{:08x}", hasher.finish() as u32)
}

/// `bridge-<yyyyMMdd>-<HHmmss>-<pid>-<8 hex>.log`.
fn log_file_name(local_time: &LocalTime, process_id: u32, random_suffix: &str) -> String {
    format!(
        "{LOG_FILE_NAME_PREFIX}{:04}{:02}{:02}-{:02}{:02}{:02}-{}-{}{LOG_FILE_NAME_EXTENSION}",
        local_time.year,
        local_time.month,
        local_time.day,
        local_time.hour,
        local_time.minute,
        local_time.second,
        process_id,
        random_suffix
    )
}

/// Whether a file name matches `bridge-*.log*` (case-insensitive, as on Windows).
fn is_bridge_log_name(name: &str) -> bool {
    let lowered = name.to_lowercase();
    lowered
        .strip_prefix(LOG_FILE_NAME_PREFIX)
        .is_some_and(|rest| rest.contains(LOG_FILE_NAME_EXTENSION))
}

/// Delete the oldest bridge log files so that at most `keep` remain.
///
/// A rotated file counts as one file. Files that cannot be removed (another process has
/// them open, or a concurrent cleanup removed them first) are skipped, so the limit is a
/// target rather than a guarantee. The file this process writes to, and its rotated backup,
/// are never deleted, whatever their age or the platform's rules about open files.
fn prune_bridge_logs(directory: &Path, keep: usize, own_file: &Path) {
    let own_backup = backup_path(own_file, FIRST_BACKUP_INDEX);
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            debug(
                OPENING_LOGGER_NAME,
                &format!(
                    "Could not list bridge logs in {}: {error}",
                    directory.display()
                ),
            );
            return;
        }
    };

    let mut dated_files: Vec<(SystemTime, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_bridge_log_name(&name) {
            continue;
        }

        let entry_path = entry.path();
        match fs::metadata(&entry_path).and_then(|metadata| metadata.modified()) {
            Ok(modified) => dated_files.push((modified, name, entry_path)),
            Err(error) => debug(
                OPENING_LOGGER_NAME,
                &format!(
                    "Could not stat bridge log {}: {error}",
                    entry_path.display()
                ),
            ),
        }
    }

    // Newest first; the name (which starts with a timestamp) breaks ties between equal times.
    dated_files.sort_by(|left, right| (&right.0, &right.1).cmp(&(&left.0, &left.1)));
    for (_modified, _name, stale_file) in dated_files.into_iter().skip(keep) {
        if stale_file == own_file || stale_file == own_backup {
            continue;
        }

        if let Err(error) = fs::remove_file(&stale_file) {
            debug(
                OPENING_LOGGER_NAME,
                &format!(
                    "Could not delete old bridge log {}: {error}",
                    stale_file.display()
                ),
            );
        }
    }
}

/// Text of the line written right after the file is opened.
fn opening_message(
    bridge_version: &str,
    process_id: u32,
    uproject_path: &str,
    http_port: Option<u16>,
    is_guest: Option<bool>,
) -> String {
    let role = match is_guest {
        None => "unknown",
        Some(true) => "guest",
        Some(false) => "owner",
    };
    let version = if bridge_version.is_empty() {
        "unknown"
    } else {
        bridge_version
    };
    let port = http_port.map_or_else(|| "None".to_owned(), |port| port.to_string());
    format!(
        "Bridge log opened (version={version}, pid={process_id}, project={uproject_path}, \
            port={port}, role={role})."
    )
}

/// Attach a rotating log file for this bridge process.
///
/// The file is `<project folder>/Saved/UAIP/BridgeLogs/bridge-<time>-<pid>-<random>.log`, so
/// concurrent bridges never share a file. If a file is already open its path is returned
/// and nothing is added. Returns `None`, after one warning, when the folder or file cannot
/// be created; the bridge keeps running without a file.
///
/// `bridge_version`, `http_port` and `is_guest` only appear in the line written right after
/// opening; no configuration value is logged.
pub(crate) fn open_bridge_log_file(
    uproject_path: &str,
    bridge_version: &str,
    http_port: Option<u16>,
    is_guest: Option<bool>,
) -> Option<PathBuf> {
    if let Some(log_file) = lock_state().file.as_ref() {
        return Some(log_file.path().to_owned());
    }

    if uproject_path.trim_matches(is_python_space).is_empty() {
        warning(
            OPENING_LOGGER_NAME,
            "Bridge log file was not opened: uproject_path is empty.",
        );
        return None;
    }

    let mut directory = Path::new(uproject_path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    for part in LOG_DIRECTORY_PARTS {
        directory.push(part);
    }

    let opened = fs::create_dir_all(&directory).and_then(|()| {
        let file_name = log_file_name(
            &platform::local_time(),
            std::process::id(),
            &random_hex_suffix(),
        );
        let file_path = directory.join(file_name);
        RotatingLogFile::open(&file_path, MAX_LOG_BYTES, ROTATION_BACKUP_COUNT)
    });
    let log_file = match opened {
        Ok(log_file) => log_file,
        Err(error) => {
            warning(
                OPENING_LOGGER_NAME,
                &format!("Bridge log file was not opened (OSError: {error})."),
            );
            return None;
        }
    };
    let file_path = log_file.path().to_owned();
    lock_state().file = Some(log_file);

    prune_bridge_logs(&directory, KEPT_LOG_FILE_COUNT, &file_path);

    // Written straight to the file so the line exists whatever level the logger has.
    let message = opening_message(
        bridge_version,
        std::process::id(),
        uproject_path,
        http_port,
        is_guest,
    );
    let line = format_line(
        &platform::local_time(),
        Level::Info,
        OPENING_LOGGER_NAME,
        &message,
    );
    let has_write_failed = lock_state()
        .file
        .as_mut()
        .is_some_and(|log_file| log_file.write_line(&line).is_err());
    if has_write_failed {
        super::report_output_failure(OPENING_LOGGER_NAME);
    }
    Some(file_path)
}

/// Detach and close the bridge log file, if there is one.
#[cfg(test)]
pub(crate) fn close_bridge_log_file() {
    lock_state().file = None;
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Length of the `yyyy-MM-dd HH:mm:ss,SSS ` prefix of a log line, trailing space included.
    const TIMESTAMP_PREFIX_LENGTH: usize = 24;

    /// Create a fresh, uniquely named folder under the system temporary folder.
    fn temporary_directory(label: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "uaip-bridge-log-test-{label}-{}-{}",
            std::process::id(),
            random_hex_suffix()
        ));
        fs::create_dir_all(&directory).expect("the temporary test folder can be created");
        directory
    }

    #[test]
    fn file_name_has_the_documented_shape() {
        let local_time = LocalTime {
            year: 2026,
            month: 12,
            day: 4,
            hour: 9,
            minute: 8,
            second: 7,
            millisecond: 0,
        };
        assert_eq!(
            log_file_name(&local_time, 4321, "0a1b2c3d"),
            "bridge-20261204-090807-4321-0a1b2c3d.log"
        );
        let suffix = random_hex_suffix();
        assert_eq!(suffix.len(), 8);
        assert!(suffix
            .chars()
            .all(|character| character.is_ascii_hexdigit()));
    }

    #[test]
    fn name_match_includes_rotated_files() {
        assert!(is_bridge_log_name("bridge-20261204-090807-1-aaaaaaaa.log"));
        assert!(is_bridge_log_name(
            "bridge-20261204-090807-1-aaaaaaaa.log.1"
        ));
        assert!(is_bridge_log_name("BRIDGE-1.LOG"));
        assert!(!is_bridge_log_name("bridge.log"));
        assert!(!is_bridge_log_name("other-1.log"));
        assert!(!is_bridge_log_name("bridge-1.txt"));
    }

    /// The opening line for the baseline project (a non-ASCII path with a surrogate-pair
    /// character) equals the Python bridge's sample after the same normalisation.
    #[test]
    fn opening_line_matches_the_python_baseline() {
        let baseline = include_str!("../../conformance/baseline/log/bridge.log.txt");
        let expected_opening = baseline
            .lines()
            .next()
            .expect("the baseline has an opening line");

        let local_time = LocalTime {
            year: 2026,
            month: 1,
            day: 2,
            hour: 3,
            minute: 4,
            second: 5,
            millisecond: 6,
        };
        let message = opening_message(
            "1.3.0",
            4242,
            "<TEMP>\\サンプル 😀\\Sample.uproject",
            Some(8765),
            Some(false),
        );
        let line = format_line(&local_time, Level::Info, OPENING_LOGGER_NAME, &message);
        let timestamp_length = "2026-01-02 03:04:05,006".len();
        let normalised = format!(
            "<TIMESTAMP>{}",
            line[timestamp_length..].replace("pid=4242", "pid=<PID>")
        );
        assert_eq!(normalised, expected_opening);

        let warning_line = format_line(
            &local_time,
            Level::Warning,
            "conformance.baseline",
            "Sample warning with non-ASCII text: テスト",
        );
        assert_eq!(
            format!("<TIMESTAMP>{}", &warning_line[timestamp_length..]),
            baseline
                .lines()
                .nth(1)
                .expect("the baseline has a warning line")
        );
    }

    #[test]
    fn layout_baseline_names_the_folder_and_pattern() {
        let layout = include_str!("../../conformance/baseline/log/layout.json");
        assert!(layout.contains("<ProjectDirectory>/Saved/UAIP/BridgeLogs"));
        let mut directory = PathBuf::from("<ProjectDirectory>");
        for part in LOG_DIRECTORY_PARTS {
            directory.push(part);
        }
        assert_eq!(
            directory.components().count(),
            4,
            "Saved/UAIP/BridgeLogs below the project folder"
        );
    }

    #[test]
    fn opening_message_covers_unknown_values() {
        assert_eq!(
            opening_message("", 7, "P.uproject", None, None),
            "Bridge log opened (version=unknown, pid=7, project=P.uproject, port=None, \
                role=unknown)."
        );
        assert!(opening_message("2.0.0", 7, "P", Some(1), Some(true)).ends_with("role=guest)."));
    }

    #[test]
    fn written_lines_use_the_platform_terminator_and_utf8() {
        let directory = temporary_directory("write");
        let log_path = directory.join("bridge-1.log");
        let mut log_file =
            RotatingLogFile::open(&log_path, 1024, 1).expect("the log file can be opened");
        log_file
            .write_line("テスト 😀")
            .expect("the line can be written");
        let bytes = fs::read(&log_path).expect("the log file can be read");
        let mut expected = "テスト 😀".as_bytes().to_vec();
        expected.extend_from_slice(LINE_TERMINATOR.as_bytes());
        assert_eq!(bytes, expected);
        drop(log_file);
        fs::remove_dir_all(&directory).expect("the temporary test folder can be removed");
    }

    #[test]
    fn rotation_keeps_one_backup_and_replaces_it() {
        let directory = temporary_directory("rotate");
        let log_path = directory.join("bridge-1.log");
        let backup = backup_path(&log_path, FIRST_BACKUP_INDEX);
        // The limit is chosen so that the result is the same whether the terminator is one
        // byte (LF) or two (CR LF): the second line stays below it, the third reaches it.
        let mut log_file =
            RotatingLogFile::open(&log_path, 44, 1).expect("the log file can be opened");

        log_file
            .write_line("first line of text") // 18 characters, 19 or 20 bytes
            .expect("the line can be written");
        assert!(!backup.exists());
        log_file
            .write_line("second line of text") // at most 20 + 20 < 44
            .expect("the line can be written");
        assert!(!backup.exists());
        log_file
            .write_line("third") // at least 39 + 6 >= 44 -> rotate first
            .expect("the line can be written");
        assert!(backup.exists());
        let backup_text = fs::read_to_string(&backup).expect("the backup can be read");
        assert!(backup_text.starts_with("first line of text"));
        assert!(backup_text.contains("second line of text"));
        assert_eq!(
            fs::read_to_string(&log_path)
                .expect("the log file can be read")
                .trim_end(),
            "third"
        );

        // A second rotation replaces the single backup.
        log_file
            .write_line(&"x".repeat(60))
            .expect("the line can be written");
        assert_eq!(
            fs::read_to_string(&backup)
                .expect("the backup can be read")
                .trim_end(),
            "third"
        );
        drop(log_file);
        fs::remove_dir_all(&directory).expect("the temporary test folder can be removed");
    }

    #[test]
    fn prune_keeps_the_newest_files() {
        let directory = temporary_directory("prune");
        let base = SystemTime::now() - Duration::from_secs(1000);
        for index in 0..5_u64 {
            let log_path = directory.join(format!("bridge-2026010{index}-000000-1-aaaaaaaa.log"));
            let log_file = File::create(&log_path).expect("the log file can be created");
            log_file
                .set_modified(base + Duration::from_secs(index * 10))
                .expect("the modification time can be set");
        }
        File::create(directory.join("unrelated.log")).expect("the unrelated file can be created");
        prune_bridge_logs(&directory, 2, &directory.join("not-a-bridge-log.txt"));

        let mut names: Vec<String> = fs::read_dir(&directory)
            .expect("the folder can be listed")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "bridge-20260103-000000-1-aaaaaaaa.log".to_owned(),
                "bridge-20260104-000000-1-aaaaaaaa.log".to_owned(),
                "unrelated.log".to_owned(),
            ]
        );
        fs::remove_dir_all(&directory).expect("the temporary test folder can be removed");
    }

    #[test]
    fn prune_never_deletes_the_file_this_process_writes_to() {
        let directory = temporary_directory("prune-own");
        let base = SystemTime::now() - Duration::from_secs(1000);
        let own_file = directory.join("bridge-20260100-000000-1-aaaaaaaa.log");
        let own_backup = backup_path(&own_file, FIRST_BACKUP_INDEX);
        // The own file is the oldest, so it is the first candidate for deletion.
        for (index, log_path) in [&own_file, &own_backup].into_iter().enumerate() {
            let log_file = File::create(log_path).expect("the log file can be created");
            log_file
                .set_modified(base + Duration::from_secs(index as u64))
                .expect("the modification time can be set");
        }
        for index in 1..4_u64 {
            let log_path = directory.join(format!("bridge-2026010{index}-000000-1-aaaaaaaa.log"));
            let log_file = File::create(&log_path).expect("the log file can be created");
            log_file
                .set_modified(base + Duration::from_secs(index * 10))
                .expect("the modification time can be set");
        }
        prune_bridge_logs(&directory, 1, &own_file);

        assert!(own_file.exists());
        assert!(own_backup.exists());
        assert!(directory
            .join("bridge-20260103-000000-1-aaaaaaaa.log")
            .exists());
        assert!(!directory
            .join("bridge-20260101-000000-1-aaaaaaaa.log")
            .exists());
        fs::remove_dir_all(&directory).expect("the temporary test folder can be removed");
    }

    // The log state is process-wide, so everything that opens the shared log file is one test.
    #[test]
    fn opens_once_writes_the_opening_line_and_closes() {
        let directory = temporary_directory("open");
        let project = directory.join("サンプル 😀").join("Sample.uproject");
        let project_text = project.to_string_lossy().into_owned();

        assert_eq!(open_bridge_log_file("  ", "1.3.0", None, None), None);

        let opened_path = open_bridge_log_file(&project_text, "1.3.0", Some(8765), Some(false))
            .expect("the log file can be opened");
        assert!(opened_path.starts_with(
            project
                .parent()
                .expect("the project path has a parent")
                .join("Saved")
                .join("UAIP")
                .join("BridgeLogs")
        ));
        assert_eq!(
            open_bridge_log_file(&project_text, "9", None, None),
            Some(opened_path.clone())
        );

        let text = fs::read_to_string(&opened_path).expect("the log file can be read");
        // Tests running in parallel in this process may log into the shared file meanwhile, so
        // only the opening line is counted: a second open must not write another one.
        assert_eq!(
            text.lines()
                .filter(|line| line.contains("Bridge log opened"))
                .count(),
            1
        );
        let line = text.lines().next().expect("the log file has a line");
        assert!(line[TIMESTAMP_PREFIX_LENGTH..]
            .starts_with("INFO bridge_log_file: Bridge log opened (version=1.3.0, pid="));
        assert!(line.ends_with("port=8765, role=owner)."));

        super::super::emit(Level::Warning, "tests", "to the file");
        super::super::emit(Level::Debug, "tests", "below the level");
        let text = fs::read_to_string(&opened_path).expect("the log file can be read");
        assert!(text.contains("WARNING tests: to the file"));
        assert!(!text.contains("below the level"));

        close_bridge_log_file();
        assert!(lock_state().file.is_none());
        fs::remove_dir_all(&directory).expect("the temporary test folder can be removed");
    }
}
