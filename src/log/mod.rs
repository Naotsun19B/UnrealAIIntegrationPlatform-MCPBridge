//! Logging for the bridge: standard error always, plus an opt-in rotating file.
//!
//! Every line goes through `redact` on its way out, whichever sink it is written to. The
//! line format is `<time> <LEVEL> <logger>: <message>`, the same as the Python bridge, and
//! the log file keeps the Python bridge's folder, naming and rotation so that both bridges
//! write logs the same tools can read.

pub(crate) mod file;
pub(crate) mod redact;
pub(crate) mod untrusted;

use std::io::Write;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::platform::{self, LocalTime};

/// Severity of a log record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    /// Detailed diagnostics.
    Debug = 10,

    /// Normal events worth keeping.
    Info = 20,

    /// Something unexpected that the bridge handled.
    Warning = 30,

    /// A failure.
    Error = 40,

    /// A failure the bridge cannot continue after.
    Critical = 50,
}

impl Level {
    /// Upper-case name used in the line format.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warning => "WARNING",
            Level::Error => "ERROR",
            Level::Critical => "CRITICAL",
        }
    }

    /// Turn the `log_level` setting into a level. Anything that is not a level name gives
    /// `Warning`. `NOTSET` lets everything through, so it gives `Debug`.
    pub(crate) fn from_setting(name: &str) -> Level {
        match name.to_uppercase().as_str() {
            "NOTSET" | "DEBUG" => Level::Debug,
            "INFO" => Level::Info,
            "WARNING" | "WARN" => Level::Warning,
            "ERROR" => Level::Error,
            "CRITICAL" | "FATAL" => Level::Critical,
            _ => Level::Warning,
        }
    }
}

/// Process-wide logging state.
pub(crate) struct LogState {
    /// Records below this level are dropped before any sink sees them.
    pub(crate) level: Level,

    /// The log file, when one is open.
    pub(crate) file: Option<file::RotatingLogFile>,
}

/// The one logging state of the process, behind a mutex.
static STATE: Mutex<LogState> = Mutex::new(LogState {
    level: Level::Warning,
    file: None,
});

/// Lock the logging state, ignoring poisoning because a panicked writer leaves it usable.
pub(crate) fn lock_state() -> MutexGuard<'static, LogState> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Set the level that filters records for every sink.
pub(crate) fn set_level(log_level: Level) {
    lock_state().level = log_level;
}

/// Format one line (without a line terminator) and mask its secrets.
pub(crate) fn format_line(
    local_time: &LocalTime,
    log_level: Level,
    logger: &str,
    message: &str,
) -> String {
    let line = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02},{:03} {} {}: {}",
        local_time.year,
        local_time.month,
        local_time.day,
        local_time.hour,
        local_time.minute,
        local_time.second,
        local_time.millisecond,
        log_level.name(),
        logger,
        message
    );
    redact::redact(&line)
}

/// Write a record to standard error and, when open, the log file.
pub(crate) fn emit(log_level: Level, logger: &str, message: &str) {
    if log_level < lock_state().level {
        return;
    }

    let line = format_line(&platform::local_time(), log_level, logger, message);
    let mut log_state = lock_state();
    // A closed standard error leaves nowhere to report to, so the result is ignored.
    let _ = writeln!(std::io::stderr().lock(), "{line}");
    if let Some(log_file) = log_state.file.as_mut() {
        if log_file.write_line(&line).is_err() {
            report_output_failure(logger);
        }
    }
}

/// Report a failed file write without echoing the record's content, which the default
/// reporting of other logging libraries would print unmasked.
pub(crate) fn report_output_failure(logger: &str) {
    let logger_name = redact::redact(logger);
    // A closed standard error leaves nowhere to report to, so the result is ignored.
    let _ = writeln!(
        std::io::stderr().lock(),
        "--- Logging error: the log output of logger '{logger_name}' failed in handler \
        FileHandler ---"
    );
}

/// Log at `Debug`.
pub(crate) fn debug(logger: &str, message: &str) {
    emit(Level::Debug, logger, message);
}

/// Log at `Info`.
pub(crate) fn info(logger: &str, message: &str) {
    emit(Level::Info, logger, message);
}

/// Log at `Warning`.
pub(crate) fn warning(logger: &str, message: &str) {
    emit(Level::Warning, logger, message);
}

/// Log at `Error`.
pub(crate) fn error(logger: &str, message: &str) {
    emit(Level::Error, logger, message);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_a_line_like_the_python_bridge() {
        let local_time = LocalTime {
            year: 2026,
            month: 3,
            day: 9,
            hour: 7,
            minute: 5,
            second: 4,
            millisecond: 6,
        };
        assert_eq!(
            format_line(&local_time, Level::Warning, "x.y", "hello"),
            "2026-03-09 07:05:04,006 WARNING x.y: hello"
        );
    }

    #[test]
    fn lines_are_masked() {
        let local_time = platform::local_time();
        let line = format_line(&local_time, Level::Info, "x", "GET http://h/p?secret=1 ok");
        assert!(line.ends_with("GET http://h/p?<redacted> ok"));
    }

    #[test]
    fn level_setting_falls_back_to_warning() {
        assert_eq!(Level::from_setting("info"), Level::Info);
        assert_eq!(Level::from_setting("NOTSET"), Level::Debug);
        assert_eq!(Level::from_setting("fatal"), Level::Critical);
        assert_eq!(Level::from_setting("loud"), Level::Warning);
        assert!(Level::Debug < Level::Error);
    }
}
