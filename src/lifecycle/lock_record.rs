//! The per-project lock file and the record it carries.
//!
//! The record is read by other bridges (older ones included), so its bytes follow the
//! layout of Python's `json.dumps` with default arguments: fields in insertion order,
//! `", "` and `": "` separators, and every non-ASCII character escaped as `\uXXXX` (with
//! surrogate pairs above the basic plane). The serializer here is written by hand for
//! that reason; `serde_json` would print non-ASCII text as is.

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::lifecycle::crash_diagnostics::{SAVED_DIRECTORY_NAME, UAIP_DIRECTORY_NAME};
use crate::platform::{FileLock, PlatformError};

/// Largest record that is read back; anything bigger is not a record of ours.
pub(crate) const MAX_RECORD_BYTES: u64 = 1024;

/// File name of the project lock.
const LOCK_FILE_NAME: &str = "mcp_proxy.lock";

/// Key of the bridge process id in the lock record.
pub(crate) const BRIDGE_PID_KEY: &str = "bridge_pid";

/// Key of the project file path in the lock record.
const UPROJECT_PATH_KEY: &str = "uproject_path";

/// Key of the HTTP port in the lock record.
const HTTP_PORT_KEY: &str = "http_port";

/// Key of the creation time in the lock record.
const CREATED_AT_KEY: &str = "created_at";

/// Seconds in a day.
const SECONDS_PER_DAY: i64 = 86_400;

/// Seconds in an hour.
const SECONDS_PER_HOUR: i64 = 3_600;

/// Seconds in a minute.
const SECONDS_PER_MINUTE: i64 = 60;

/// Days from 0000-03-01 to 1970-01-01, which moves the calendar origin to a March 1st.
const DAYS_FROM_ORIGIN_TO_UNIX_EPOCH: i64 = 719_468;

/// Years in one era of the proleptic Gregorian calendar (the 400-year cycle).
const YEARS_PER_ERA: i64 = 400;

/// Days in one era of the proleptic Gregorian calendar.
const DAYS_PER_ERA: i64 = 146_097;

/// Days in four ordinary years; the era formula divides by it to cancel leap days.
const DAYS_PER_FOUR_YEARS: i64 = 1_460;

/// Days in one hundred years less the century leap days; the era formula adds it back.
const DAYS_PER_HUNDRED_YEARS: i64 = 36_524;

/// Days in an era minus one, the last day of an era.
const LAST_DAY_OF_ERA: i64 = 146_096;

/// Escape text the way Python's `json.dumps` does with `ensure_ascii=True`, quotes included.
pub(super) fn python_json_string(text: &str) -> String {
    let mut output = String::with_capacity(text.len() + 2);
    output.push('"');
    for character in text.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\u{8}' => output.push_str("\\b"),
            '\u{c}' => output.push_str("\\f"),
            ' '..='~' => output.push(character),
            '\u{7f}' => output.push(character),
            _ => {
                let mut units = [0u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    output.push_str(&format!("\\u{:04x}", unit));
                }
            }
        }
    }
    output.push('"');
    output
}

/// What a bridge writes into the lock file it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LockRecord {
    /// Process id of the bridge that holds the lock.
    pub(crate) bridge_pid: u32,

    /// The project the lock is for, as the bridge configured it.
    pub(crate) uproject_path: String,

    /// The HTTP port the bridge drives.
    pub(crate) http_port: u16,

    /// Creation time, UTC, `YYYY-MM-DDTHH:MM:SSZ`.
    pub(crate) created_at: String,
}

impl LockRecord {
    /// A record for the current process, stamped with the current UTC time.
    pub(crate) fn for_current_process(uproject_path: &str, http_port: u16) -> Self {
        Self {
            bridge_pid: std::process::id(),
            uproject_path: uproject_path.to_owned(),
            http_port,
            created_at: format_utc_timestamp(unix_seconds_now()),
        }
    }

    /// The exact bytes of the record.
    pub(crate) fn to_json(&self) -> String {
        format!(
            "{{\"{BRIDGE_PID_KEY}\": {}, \"{UPROJECT_PATH_KEY}\": {}, \"{HTTP_PORT_KEY}\": {}, \
            \"{CREATED_AT_KEY}\": {}}}",
            self.bridge_pid,
            python_json_string(&self.uproject_path),
            self.http_port,
            python_json_string(&self.created_at)
        )
    }
}

/// Outcome of trying to take the project lock.
pub(crate) enum Acquired<L: FileLock> {
    /// This bridge holds the lock now.
    Held(LockHolder<L>),

    /// Another bridge holds it.
    HeldByAnother,

    /// The platform or file system offers no lock; the caller continues with a warning.
    Unavailable(PlatformError),
}

/// A held project lock together with the record written into it.
pub(crate) struct LockHolder<L: FileLock> {
    /// The platform lock; dropping it releases the lock.
    lock: L,

    /// The lock file, removed on release.
    lock_file_path: PathBuf,

    /// The project the record names.
    uproject_path: String,
}

impl<L: FileLock> LockHolder<L> {
    /// Try to take the lock for `uproject_path` and write the record. The directory is
    /// created when it is missing.
    pub(crate) fn acquire(
        lock_file_path: &Path,
        uproject_path: &str,
        http_port: u16,
    ) -> std::io::Result<Acquired<L>> {
        if let Some(parent) = lock_file_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match L::try_acquire(lock_file_path) {
            Ok(Some(lock)) => {
                let mut lock_holder = Self {
                    lock,
                    lock_file_path: lock_file_path.to_owned(),
                    uproject_path: uproject_path.to_owned(),
                };
                lock_holder.write_record(http_port)?;
                Ok(Acquired::Held(lock_holder))
            }
            Ok(None) => Ok(Acquired::HeldByAnother),
            Err(platform_error) => Ok(Acquired::Unavailable(platform_error)),
        }
    }

    /// Rewrite the record, for example after the port changed.
    pub(crate) fn write_record(&mut self, http_port: u16) -> std::io::Result<()> {
        let lock_record = LockRecord::for_current_process(&self.uproject_path, http_port);
        let lock_file: &mut File = self.lock.file();
        lock_file.set_len(0)?;
        lock_file.seek(SeekFrom::Start(0))?;
        lock_file.write_all(lock_record.to_json().as_bytes())?;
        lock_file.flush()
    }

    /// Release the lock and remove the file. Removal is best effort: a bridge that holds
    /// the lock next will rewrite the file anyway.
    pub(crate) fn release(self) {
        let Self {
            lock,
            lock_file_path,
            ..
        } = self;
        drop(lock);
        // Best effort, as documented: a leftover file is rewritten by the next holder.
        let _ = std::fs::remove_file(lock_file_path);
    }
}

/// Parse a record read from a lock file. `None` when it is not a JSON object.
pub(crate) fn parse_lock_record(bytes: &[u8]) -> Option<serde_json::Map<String, Value>> {
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return None;
    }
    match serde_json::from_slice::<Value>(bytes).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// The current Unix time in seconds, or 0 when the clock is before the epoch.
fn unix_seconds_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// `YYYY-MM-DDTHH:MM:SSZ` for a Unix time in seconds.
pub(crate) fn format_utc_timestamp(seconds: i64) -> String {
    let days = seconds.div_euclid(SECONDS_PER_DAY);
    let second_of_day = seconds.rem_euclid(SECONDS_PER_DAY);
    // Civil-from-days (proleptic Gregorian calendar).
    let shifted = days + DAYS_FROM_ORIGIN_TO_UNIX_EPOCH;
    let era = shifted.div_euclid(DAYS_PER_ERA);
    let day_of_era = shifted.rem_euclid(DAYS_PER_ERA);
    let year_of_era = (day_of_era - day_of_era / DAYS_PER_FOUR_YEARS
        + day_of_era / DAYS_PER_HUNDRED_YEARS
        - day_of_era / LAST_DAY_OF_ERA)
        / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * YEARS_PER_ERA + i64::from(month <= 2);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year,
        month,
        day,
        second_of_day / SECONDS_PER_HOUR,
        second_of_day % SECONDS_PER_HOUR / SECONDS_PER_MINUTE,
        second_of_day % SECONDS_PER_MINUTE
    )
}

/// Where a project's lock file lives: `<project directory>/Saved/UAIP/mcp_proxy.lock`.
pub(crate) fn lock_path(project_directory: &Path) -> PathBuf {
    project_directory
        .join(SAVED_DIRECTORY_NAME)
        .join(UAIP_DIRECTORY_NAME)
        .join(LOCK_FILE_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASELINE_ASCII: &str = include_str!("../../conformance/baseline/lock/ascii.lock.json");
    const BASELINE_NON_ASCII: &str =
        include_str!("../../conformance/baseline/lock/non_ascii.lock.json");
    const BASELINE_SURROGATE: &str =
        include_str!("../../conformance/baseline/lock/surrogate_pair.lock.json");

    /// A record with fixed values around the given project path.
    fn record(path: &str) -> LockRecord {
        LockRecord {
            bridge_pid: 4242,
            uproject_path: path.to_owned(),
            http_port: 8765,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn ascii_record_matches_the_baseline_bytes() {
        let json = record("C:\\Projects\\Sample\\Sample.uproject").to_json();
        assert_eq!(json.as_bytes(), BASELINE_ASCII.as_bytes());
    }

    #[test]
    fn non_ascii_record_matches_the_baseline_bytes() {
        let json = record("C:\\Projects\\サンプル プロジェクト\\Sample.uproject").to_json();
        assert_eq!(json.as_bytes(), BASELINE_NON_ASCII.as_bytes());
    }

    #[test]
    fn surrogate_pair_record_matches_the_baseline_bytes() {
        let json = record("C:\\Projects\\Emoji \u{1F600}\\Sample.uproject").to_json();
        assert_eq!(json.as_bytes(), BASELINE_SURROGATE.as_bytes());
    }

    #[test]
    fn escapes_follow_python() {
        assert_eq!(
            python_json_string("a\"b\\c\n\t\u{8}\u{c}\r"),
            "\"a\\\"b\\\\c\\n\\t\\b\\f\\r\""
        );
        assert_eq!(python_json_string("\u{1}"), "\"\\u0001\"");
        assert_eq!(python_json_string("\u{7f}"), "\"\u{7f}\"");
        assert_eq!(python_json_string("\u{e9}"), "\"\\u00e9\"");
    }

    #[test]
    fn timestamps_are_formatted_in_utc() {
        assert_eq!(format_utc_timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc_timestamp(1_767_225_600), "2026-01-01T00:00:00Z");
        assert_eq!(
            format_utc_timestamp(1_709_164_800 + 86_399),
            "2024-02-29T23:59:59Z"
        );
    }

    #[test]
    fn only_a_small_json_object_is_a_record() {
        assert!(parse_lock_record(br#"{"bridge_pid": 1}"#).is_some());
        assert!(parse_lock_record(b"[1]").is_none());
        assert!(parse_lock_record(b"not json").is_none());
        assert!(parse_lock_record(&vec![b' '; 2048]).is_none());
    }

    #[test]
    fn the_lock_lives_under_the_project_saved_directory() {
        let lock_file_path = lock_path(Path::new("project"));
        assert!(
            lock_file_path.ends_with("Saved/UAIP/mcp_proxy.lock")
                || lock_file_path.ends_with("Saved\\UAIP\\mcp_proxy.lock")
        );
    }
}
