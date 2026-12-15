//! Operating system abstraction. This module knows nothing about the layers above it.
//!
//! The traits below are the boundary between the bridge and the operating system. The
//! Windows module implements them; the stub module for other platforms only has to compile.
//! Every operation reports failure as an error so that callers can treat "could not find
//! out" as "unconfirmed" rather than guessing.

use std::fmt;
use std::fs::File;
use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use windows_sys::Win32::Foundation::SYSTEMTIME;
#[cfg(windows)]
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

pub(crate) mod descriptor;

#[cfg(windows)]
pub(crate) mod windows;

#[cfg(not(windows))]
pub(crate) mod unsupported;

/// The implementation of the platform traits for the platform the bridge is built for.
#[cfg(windows)]
pub(crate) use self::windows as current;

/// The implementation of the platform traits for the platform the bridge is built for.
#[cfg(not(windows))]
pub(crate) use self::unsupported as current;

/// The platform's file lock type, so that code above this layer never names a
/// platform-specific type.
#[cfg(windows)]
pub(crate) use self::windows::WindowsFileLock as CurrentFileLock;
/// The platform's process launcher.
#[cfg(windows)]
pub(crate) use self::windows::WindowsLauncher as CurrentLauncher;
/// The platform's port owner lookup.
#[cfg(windows)]
pub(crate) use self::windows::WindowsPortOwner as CurrentPortOwner;
/// The platform's process queries.
#[cfg(windows)]
pub(crate) use self::windows::WindowsProcesses as CurrentProcesses;

/// The platform's file lock type, so that code above this layer never names a
/// platform-specific type.
#[cfg(not(windows))]
pub(crate) use self::unsupported::UnsupportedFileLock as CurrentFileLock;
/// The platform's process launcher.
#[cfg(not(windows))]
pub(crate) use self::unsupported::UnsupportedLauncher as CurrentLauncher;
/// The platform's port owner lookup.
#[cfg(not(windows))]
pub(crate) use self::unsupported::UnsupportedPortOwner as CurrentPortOwner;
/// The platform's process queries.
#[cfg(not(windows))]
pub(crate) use self::unsupported::UnsupportedProcesses as CurrentProcesses;

/// What a time that is not known reads as.
const UNAVAILABLE_TIME_TEXT: &str = "<unavailable>";

/// Ticks between 1601-01-01 and the Unix epoch, in 100 ns units.
const FILETIME_AT_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

/// Nanoseconds in one FILETIME tick.
const NANOSECONDS_PER_FILETIME_TICK: u128 = 100;

/// Milliseconds in one second.
const MILLISECONDS_PER_SECOND: u64 = 1000;

/// Seconds in one minute.
const SECONDS_PER_MINUTE: u64 = 60;

/// Seconds in one hour.
const SECONDS_PER_HOUR: u64 = 3600;

/// Seconds in one day.
const SECONDS_PER_DAY: u64 = 86_400;

/// Days from 0000-03-01 to the Unix epoch, which moves the civil calendar so that a leap
/// day is the last day of a year.
const DAYS_FROM_CIVIL_ORIGIN_TO_UNIX_EPOCH: i64 = 719_468;

/// Days in one 400-year Gregorian cycle (an era).
const DAYS_PER_ERA: i64 = 146_097;

/// Years in one 400-year Gregorian cycle (an era).
const YEARS_PER_ERA: i64 = 400;

/// Why an operating system operation could not give an answer.
#[derive(Debug)]
pub(crate) enum PlatformError {
    /// The operation does not exist on this platform.
    #[cfg_attr(
        all(windows, not(test)),
        expect(
            dead_code,
            reason = "constructed only by the implementation for platforms without support"
        )
    )]
    Unsupported,

    /// An I/O operation failed.
    Io(io::Error),

    /// A system call failed with the given operating system error code.
    Os(u32),

    /// The system answered, but not with enough to decide (for example a process that
    /// exists but cannot be opened). Callers treat this as "unconfirmed".
    Undecidable(&'static str),
}

impl fmt::Display for PlatformError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlatformError::Unsupported => write!(formatter, "not supported on this platform"),
            PlatformError::Io(io_error) => write!(formatter, "{io_error}"),
            PlatformError::Os(code) => write!(formatter, "operating system error {code}"),
            PlatformError::Undecidable(reason) => {
                write!(formatter, "could not be decided: {reason}")
            }
        }
    }
}

impl std::error::Error for PlatformError {}

impl From<io::Error> for PlatformError {
    fn from(io_error: io::Error) -> Self {
        PlatformError::Io(io_error)
    }
}

/// An exclusive lock on a file, held until the value is dropped.
///
/// The lock must not be inherited by child processes.
pub(crate) trait FileLock: Sized {
    /// Try to take the lock without waiting. `Ok(None)` means another holder has it. An
    /// error means the platform or the file system does not offer the lock at all, which
    /// says nothing about whether another holder exists.
    fn try_acquire(lock_file_path: &Path) -> Result<Option<Self>, PlatformError>;

    /// The locked file, for reading and writing the record it carries. Always use this
    /// handle: a second handle to the same file in this process would be refused the
    /// lock like a stranger's.
    fn file(&mut self) -> &mut File;
}

/// Finds which process listens on a local TCP port.
pub(crate) trait PortOwnerBackend {
    /// Process ids that listen on the port at the host address (IPv4), empty when nothing
    /// does. A listener bound to the host itself wins; only when there is none do
    /// listeners bound to the wildcard address count.
    fn listening_process_ids(&self, host: Ipv4Addr, port: u16) -> Result<Vec<u32>, PlatformError>;
}

/// Identity of a running process. The creation time tells a process apart from a later
/// one that reuses the same process id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ProcessIdentity {
    /// Process id.
    pub(crate) process_id: u32,

    /// Creation time in the operating system's own units (a Windows FILETIME).
    pub(crate) creation_time: u64,

    /// Lower-cased file name of the process image, without the directory.
    pub(crate) executable_name: String,
}

/// Which descendants of a process to list.
#[derive(Debug, Clone)]
pub(crate) struct DescendantQuery<'a> {
    /// Process the descendants must come from.
    pub(crate) ancestor_process_id: u32,

    /// Case-insensitive patterns (`*` and `?`) the image name must match.
    pub(crate) name_patterns: &'a [String],

    /// Creation time of the ancestor when it may have exited; its children keep its pid as
    /// their recorded parent. Without it the ancestor must still be openable.
    pub(crate) ancestor_creation_time: Option<u64>,

    /// When given, the process directly under the ancestor must be no older than this.
    pub(crate) created_after: Option<u64>,

    /// How many parent steps a descendant may be away from the ancestor (at least 1).
    pub(crate) max_depth: usize,
}

/// A process that is listed but that the system refuses to open, typically one of another
/// account. Nothing but its id and image name is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnopenableProcess {
    /// Its process id.
    pub(crate) process_id: u32,

    /// Its image name.
    pub(crate) executable_name: String,
}

/// Looks processes up. Every answer that cannot be established is an error, which callers
/// treat as "unconfirmed" and never act on.
pub(crate) trait ProcessQuery {
    /// Identity of the process, or `None` when it does not exist.
    fn identity(&self, process_id: u32) -> Result<Option<ProcessIdentity>, PlatformError>;

    /// Whether the identified process still runs. `Ok(false)` when its pid is free or
    /// belongs to another process now. An error means it cannot be decided; callers treat
    /// that as alive.
    fn is_alive(&self, process_identity: &ProcessIdentity) -> Result<bool, PlatformError>;

    /// Whether `process_id` descends from `ancestor_process_id`, judged by recorded parent
    /// ids and creation times so that a reused process id on the chain is not followed.
    fn is_descendant(
        &self,
        process_id: u32,
        ancestor_process_id: u32,
    ) -> Result<bool, PlatformError>;

    /// The running descendants of a process whose image name matches a pattern.
    fn find_live_descendants(
        &self,
        descendant_query: &DescendantQuery<'_>,
    ) -> Result<Vec<ProcessIdentity>, PlatformError>;

    /// Every running process whose image name matches a pattern, wherever it sits in the
    /// tree. Nothing in the result is known to belong to the caller.
    fn find_live_processes(
        &self,
        name_patterns: &[String],
    ) -> Result<Vec<ProcessIdentity>, PlatformError>;

    /// Every process whose image name matches a pattern and which is missing from
    /// [`Self::find_live_processes`] because the system refused to open it.
    fn find_unopenable_processes(
        &self,
        _name_patterns: &[String],
    ) -> Result<Vec<UnopenableProcess>, PlatformError> {
        Ok(Vec::new())
    }

    /// The command line of the identified process, while it is still that process and
    /// running. `Ok(None)` when it is not (any more); an error when it cannot be read.
    fn read_command_line(
        &self,
        process_identity: &ProcessIdentity,
    ) -> Result<Option<String>, PlatformError>;

    /// Forcibly end the identified process after confirming through the handle it is
    /// ended with that it is still that process. Returns whether it was signalled.
    fn terminate(&self, process_identity: &ProcessIdentity) -> Result<bool, PlatformError>;
}

/// Which check refused an editor launch before any process was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaunchRefusalKind {
    /// The editor path is empty, unsafe, missing or not a file.
    EditorPathInvalid,

    /// A launch argument other than the project path was refused: an argument the command
    /// interpreter would reinterpret.
    BatchArgument,

    /// The project path was refused: it contains `=`, or (for an editor path that is not an
    /// `.exe`) a character the command interpreter would reinterpret.
    ProjectPathArgument,

    /// The script no longer matches the file the bridge held and fingerprinted.
    ScriptChanged,

    /// The script is not held open by the bridge, so it is not run.
    ScriptUnheld,
}

/// An editor launch that was refused. The message never carries the value of a launch
/// argument, which may be a secret.
#[derive(Debug, Clone)]
pub(crate) struct LaunchRefusal {
    /// Which check refused the launch.
    pub(crate) kind: LaunchRefusalKind,

    /// Text for the person who has to fix it.
    pub(crate) message: String,
}

impl fmt::Display for LaunchRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for LaunchRefusal {}

/// Everything the launch needs once the configuration has been validated.
#[derive(Debug, Clone)]
pub(crate) struct EditorLaunchRequest {
    /// The configured editor path exactly as written (the extension check looks at it).
    pub(crate) configured_editor_path: String,

    /// The editor path after resolving; what runs.
    pub(crate) editor_path: PathBuf,

    /// The resolved `.uproject` path. It is always the first launch argument.
    pub(crate) uproject_path: PathBuf,

    /// Arguments the bridge passes itself, starting with the `.uproject` path.
    pub(crate) bridge_arguments: Vec<String>,

    /// Arguments from the configuration, appended after the bridge's own.
    pub(crate) extra_arguments: Vec<String>,
}

/// A launch script the bridge keeps open so that nothing can change it.
pub(crate) trait LaunchScriptHold {
    /// Stop holding the file. Safe to call more than once.
    fn close(&mut self);
}

/// A process the bridge started and keeps a handle to.
pub(crate) trait LaunchedProcess {
    /// Identity read when the process was started.
    fn identity(&self) -> &ProcessIdentity;

    /// The exit code, or `None` while the process runs.
    fn try_exit_code(&mut self) -> Result<Option<u32>, PlatformError>;

    /// Forcibly end the process. Succeeds when it had already ended.
    fn kill(&mut self) -> Result<(), PlatformError>;

    /// Wait for the process to end for at most `timeout`; the exit code, or `None` on
    /// timeout. Blocks the calling thread.
    fn wait_timeout(&mut self, timeout: Duration) -> Result<Option<u32>, PlatformError>;
}

/// Starts processes.
pub(crate) trait ProcessLauncher {
    /// The handle to a started process.
    type Process: LaunchedProcess;

    /// The hold on a launch script.
    type ScriptHold: LaunchScriptHold;

    /// Whether the editor path is run through the command interpreter, so that the bridge
    /// must hold it open. A path that cannot be judged counts as a script, so that the
    /// launch is refused rather than run unchecked.
    fn should_hold_launch_script(&self, configured_editor_path: &str, editor_path: &Path) -> bool;

    /// Open a script so that it cannot change and remember its content.
    fn hold_launch_script(&self, editor_path: &Path) -> Result<Self::ScriptHold, LaunchRefusal>;

    /// Start the editor detached from the bridge's standard streams. For a script,
    /// `script_hold` must be the hold taken for this editor path.
    fn launch_editor(
        &self,
        launch_request: &EditorLaunchRequest,
        script_hold: Option<&Self::ScriptHold>,
    ) -> Result<Self::Process, LaunchRefusal>;
}

/// A wall-clock time broken into calendar fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalTime {
    /// Calendar year.
    pub(crate) year: u16,

    /// Month, 1 to 12.
    pub(crate) month: u8,

    /// Day of the month, 1 to 31.
    pub(crate) day: u8,

    /// Hour, 0 to 23.
    pub(crate) hour: u8,

    /// Minute, 0 to 59.
    pub(crate) minute: u8,

    /// Second, 0 to 59.
    pub(crate) second: u8,

    /// Millisecond, 0 to 999.
    pub(crate) millisecond: u16,
}

/// Resolve a path to an absolute path with links followed, the way the Python bridge's
/// `Path.resolve()` did. On Windows the extended-length prefix (`\\?\`) that
/// canonicalization adds is removed again, because the command interpreter cannot run a
/// script given with it.
pub(crate) fn resolve_path(unresolved_path: &Path) -> io::Result<PathBuf> {
    current::resolve_path(unresolved_path)
}

/// The path an open file really has, with every link followed and the extended-length prefix
/// kept. It is read from the open handle, so a link replaced after the file was opened cannot
/// change the answer.
#[cfg(windows)]
pub(crate) fn final_path_of_file(opened_file: &File) -> io::Result<PathBuf> {
    windows::final_path_of_file(opened_file)
}

/// The path an open file really has. Not supported on this platform.
#[cfg(not(windows))]
pub(crate) fn final_path_of_file(_opened_file: &File) -> io::Result<PathBuf> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// The state of Smart App Control, which can refuse to run an executable that is not signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SmartAppControlState {
    /// Smart App Control is off.
    Off,

    /// Smart App Control is on and refuses executables it does not trust.
    Enforced,

    /// Smart App Control is learning whether it should be turned on.
    Evaluation,

    /// The state could not be read, or the value is not one that is known.
    Unknown,
}

/// The image path of a running process, while it is still the process that was identified.
/// `Ok(None)` when it is not (any more); an error when it cannot be read.
#[cfg(windows)]
pub(crate) fn read_process_image_path(
    process_identity: &ProcessIdentity,
) -> Result<Option<PathBuf>, PlatformError> {
    windows::process::read_image_path(process_identity)
}

/// The image path of a running process. Not supported on this platform.
#[cfg(not(windows))]
pub(crate) fn read_process_image_path(
    process_identity: &ProcessIdentity,
) -> Result<Option<PathBuf>, PlatformError> {
    unsupported::read_image_path(process_identity)
}

/// The state of Smart App Control, read from the registry.
#[cfg(windows)]
pub(crate) fn smart_app_control_state() -> SmartAppControlState {
    windows::smart_app_control_state()
}

/// The state of Smart App Control. Not supported on this platform.
#[cfg(not(windows))]
pub(crate) fn smart_app_control_state() -> SmartAppControlState {
    SmartAppControlState::Unknown
}

/// The editor executable of the installed engine an `EngineAssociation` names, when one is
/// registered. Drives are never scanned.
#[cfg(windows)]
pub(crate) fn installed_editor_for_association(association: &str) -> Option<PathBuf> {
    windows::installed_editor_for_association(association)
}

/// The editor executable of the installed engine an `EngineAssociation` names. Not supported
/// on this platform.
#[cfg(not(windows))]
pub(crate) fn installed_editor_for_association(_association: &str) -> Option<PathBuf> {
    None
}

/// The editor executable of the installed engine a `.uproject` is associated with, found
/// through the `EngineAssociation` the file names. Drives are never scanned.
#[cfg(windows)]
pub(crate) fn installed_editor_for_uproject(uproject_path: &Path) -> Option<PathBuf> {
    windows::installed_editor_for_uproject(uproject_path)
}

/// The editor executable of the installed engine a `.uproject` is associated with. Not
/// supported on this platform.
#[cfg(not(windows))]
pub(crate) fn installed_editor_for_uproject(_uproject_path: &Path) -> Option<PathBuf> {
    None
}

/// The current time in the machine's local time zone.
///
/// Log lines and log file names use local time, as the Python bridge did.
#[cfg(windows)]
pub(crate) fn local_time() -> LocalTime {
    // SAFETY: SYSTEMTIME is plain data and GetLocalTime only writes to the pointed-to value.
    let mut system_time: SYSTEMTIME = unsafe { std::mem::zeroed() };
    // SAFETY: the pointer is valid for the duration of the call.
    unsafe { GetLocalTime(&mut system_time) };

    LocalTime {
        year: system_time.wYear,
        month: system_time.wMonth as u8,
        day: system_time.wDay as u8,
        hour: system_time.wHour as u8,
        minute: system_time.wMinute as u8,
        second: system_time.wSecond as u8,
        millisecond: system_time.wMilliseconds,
    }
}

/// The current time. Platforms without a local time zone lookup report UTC.
#[cfg(not(windows))]
pub(crate) fn local_time() -> LocalTime {
    utc_time_from_unix_milliseconds(unix_milliseconds_now())
}

/// The current time as a FILETIME (100 ns ticks since 1601), comparable with a process
/// creation time.
pub(crate) fn current_filetime() -> u64 {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() / NANOSECONDS_PER_FILETIME_TICK)
        // A clock set before the Unix epoch reads as the epoch itself.
        .unwrap_or(0);
    FILETIME_AT_UNIX_EPOCH + since_epoch as u64
}

/// Milliseconds since the Unix epoch, 0 if the clock is before it.
#[cfg(not(windows))]
fn unix_milliseconds_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        // A clock set before the Unix epoch reads as the epoch itself.
        .unwrap_or(0)
}

/// Text for a file's modification time in UTC (`2026-12-14T09:08:07Z`), or `<unavailable>`
/// when the time is not known or cannot be converted.
pub(crate) fn describe_utc_time(modified_time: Option<SystemTime>) -> String {
    let Some(milliseconds) = modified_time
        .and_then(|system_time| system_time.duration_since(UNIX_EPOCH).ok())
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
    else {
        return UNAVAILABLE_TIME_TEXT.to_owned();
    };
    let calendar_time = utc_time_from_unix_milliseconds(milliseconds);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        calendar_time.year,
        calendar_time.month,
        calendar_time.day,
        calendar_time.hour,
        calendar_time.minute,
        calendar_time.second
    )
}

/// Break a Unix time in milliseconds into UTC calendar fields.
fn utc_time_from_unix_milliseconds(milliseconds: u64) -> LocalTime {
    let total_seconds = milliseconds / MILLISECONDS_PER_SECOND;
    let days = (total_seconds / SECONDS_PER_DAY) as i64;
    let seconds_of_day = total_seconds % SECONDS_PER_DAY;

    // Civil date from a day count (proleptic Gregorian calendar). The remaining literals
    // are the fixed constants of the standard days-to-civil algorithm: the cycle lengths of
    // the Gregorian calendar and the month table that starts in March.
    let shifted_days = days + DAYS_FROM_CIVIL_ORIGIN_TO_UNIX_EPOCH;
    let era = shifted_days.div_euclid(DAYS_PER_ERA);
    let day_of_era = shifted_days.rem_euclid(DAYS_PER_ERA);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * YEARS_PER_ERA + i64::from(month <= 2);

    LocalTime {
        year: year as u16,
        month: month as u8,
        day: day as u8,
        hour: (seconds_of_day / SECONDS_PER_HOUR) as u8,
        minute: (seconds_of_day % SECONDS_PER_HOUR / SECONDS_PER_MINUTE) as u8,
        second: (seconds_of_day % SECONDS_PER_MINUTE) as u8,
        millisecond: (milliseconds % MILLISECONDS_PER_SECOND) as u16,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_zero_milliseconds_to_the_start_of_the_unix_epoch() {
        let calendar_time = utc_time_from_unix_milliseconds(0);
        assert_eq!(
            (calendar_time.year, calendar_time.month, calendar_time.day),
            (1970, 1, 1)
        );
        assert_eq!(
            (
                calendar_time.hour,
                calendar_time.minute,
                calendar_time.second
            ),
            (0, 0, 0)
        );
    }

    #[test]
    fn converts_a_leap_day_with_milliseconds_to_calendar_fields() {
        // 2024-02-29 13:45:07.123 UTC
        let calendar_time = utc_time_from_unix_milliseconds(1_709_214_307_123);
        assert_eq!(
            (calendar_time.year, calendar_time.month, calendar_time.day),
            (2024, 2, 29)
        );
        assert_eq!(
            (
                calendar_time.hour,
                calendar_time.minute,
                calendar_time.second
            ),
            (13, 45, 7)
        );
        assert_eq!(calendar_time.millisecond, 123);
    }

    #[test]
    fn local_time_reports_fields_within_their_ranges() {
        let calendar_time = local_time();
        assert!(calendar_time.year >= 2024);
        assert!((1..=12).contains(&calendar_time.month));
        assert!((1..=31).contains(&calendar_time.day));
        assert!(calendar_time.hour < 24 && calendar_time.minute < 60 && calendar_time.second < 61);
        assert!(calendar_time.millisecond < 1000);
    }
}
