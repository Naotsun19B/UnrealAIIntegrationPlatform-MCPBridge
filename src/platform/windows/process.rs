//! Process questions answered from a snapshot of the process list.
//!
//! The snapshot gives parent ids and image names without opening any process. A process
//! is opened only to read its creation time, with `PROCESS_QUERY_LIMITED_INFORMATION`,
//! which a non-elevated process gets for its own descendants. Nothing here needs
//! administrator rights, and every failure is reported as "could not be decided".

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_void, CStr, OsString};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, FILETIME, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};

use crate::platform::{
    DescendantQuery, PlatformError, ProcessIdentity, ProcessQuery, UnopenableProcess,
};

/// Size of the buffer an image path is read into, in UTF-16 units (the longest path Windows
/// allows).
const IMAGE_PATH_MAX_UNITS: usize = 32_767;

/// Default for how many parent steps an ancestry walk takes.
const MAX_ANCESTRY_DEPTH: usize = 16;

/// Pids that are roots of the tree; their own recorded parents are meaningless.
const ROOT_PROCESS_IDS: [u32; 2] = [0, 4];

/// Name pattern character that matches any run of characters, including none.
const WILDCARD_ANY_SEQUENCE: char = '*';

/// Name pattern character that matches exactly one character.
const WILDCARD_ANY_SINGLE: char = '?';

/// `STILL_ACTIVE`, the exit code a running process reports. A process that really exited
/// with this code reads as running; nothing the bridge starts does that.
const STILL_ACTIVE_CODE: u32 = 259;

/// Exit code given to a process the bridge terminates.
const TERMINATION_EXIT_CODE: u32 = 1;

/// `ProcessCommandLineInformation` (Windows 8.1 and later). Answered for a handle opened
/// with `PROCESS_QUERY_LIMITED_INFORMATION`, without reading the target's memory.
const PROCESS_COMMAND_LINE_INFORMATION: i32 = 60;

/// NTSTATUS values `NtQueryInformationProcess` returns when the buffer is too small and
/// the required size has been written: `STATUS_INFO_LENGTH_MISMATCH`,
/// `STATUS_BUFFER_TOO_SMALL` and `STATUS_BUFFER_OVERFLOW`.
const BUFFER_SIZE_STATUS_CODES: [u32; 3] = [0xC000_0004, 0xC000_0023, 0x8000_0005];

/// First buffer size tried for a command line, in bytes.
const COMMAND_LINE_INITIAL_BUFFER_BYTES: usize = 4096;

/// How many buffer sizes are tried before giving up.
const MAX_COMMAND_LINE_ALLOCATIONS: usize = 3;

/// Most characters a command line can have on Windows.
const MAX_COMMAND_LINE_CHARACTERS: usize = 32_767;

/// Size of one UTF-16 code unit, in bytes.
const UTF16_UNIT_BYTES: usize = 2;

/// Size of a pointer in this process, in bytes.
const POINTER_SIZE_BYTES: usize = std::mem::size_of::<usize>();

/// Size of the `UNICODE_STRING` header, in bytes: two `USHORT`s padded to pointer size,
/// then the pointer to the characters.
const UNICODE_STRING_HEADER_BYTES: usize = 2 * POINTER_SIZE_BYTES;

/// Size of one word of the buffer a command line is read into, in bytes. The buffer is
/// made of `u64` words so that the `UNICODE_STRING` pointer inside it stays aligned.
const BUFFER_WORD_BYTES: usize = std::mem::size_of::<u64>();

/// The module `NtQueryInformationProcess` is resolved from, as a NUL-terminated string.
const NTDLL_MODULE_NAME: &str = "ntdll.dll\0";

/// The exported name of `NtQueryInformationProcess`.
const NT_QUERY_INFORMATION_PROCESS_NAME: &CStr = c"NtQueryInformationProcess";

/// One process as a snapshot of the process list reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcessEntry {
    /// Process id.
    pub(crate) process_id: u32,

    /// Pid of the process that created this one, as recorded at creation. That parent may
    /// have exited since, and its process_id may now belong to another process.
    parent_process_id: u32,

    /// Lower-cased image name.
    pub(crate) executable_name: String,
}

/// What opening a process told us about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProcessTimes {
    /// Creation time as a FILETIME.
    pub(crate) creation_time: u64,

    /// Whether the process has not exited yet. A process that exited can still be opened
    /// while someone holds a handle to it.
    is_running: bool,
}

/// Why a process could not be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueryFailure {
    /// No process has that process_id any more.
    Gone,

    /// A process has that process_id, but it could not be opened or read.
    Denied,
}

/// Ancestry and liveness questions over one snapshot of the process list.
///
/// Holds no operating system handles itself: the snapshot is plain data, and opening a
/// process is delegated to the query function, so the rules can be tested without a real
/// process tree.
///
/// Process creation times come from the system clock, which advances in ticks of up to
/// about 15 ms, so a parent and the child it starts at once can share a creation time.
/// Every ordering check therefore accepts equal times.
struct ProcessTree<Q> {
    /// Every process in the snapshot, by process_id.
    entries: HashMap<u32, ProcessEntry>,

    /// Opens a process by process_id and reads its creation time and whether it still runs.
    query_process: Q,

    /// Answers already obtained, so one question never opens the same process twice.
    cache: RefCell<HashMap<u32, Result<ProcessTimes, QueryFailure>>>,
}

impl<Q: Fn(u32) -> Result<ProcessTimes, QueryFailure>> ProcessTree<Q> {
    /// Wrap a snapshot with the function that opens processes.
    fn new(entries: Vec<ProcessEntry>, query_process: Q) -> Self {
        ProcessTree {
            entries: entries
                .into_iter()
                .map(|process_entry| (process_entry.process_id, process_entry))
                .collect(),
            query_process,
            cache: RefCell::new(HashMap::new()),
        }
    }

    /// Whether `process_id` descends from `ancestor_process_id`.
    ///
    /// Reaching a process that is not in the snapshot (its parent exited), a root
    /// process, or the depth cap means "not a descendant": the chain of an unrelated
    /// process normally ends at an exited parent, and treating that as undecidable would
    /// leave nothing ever decided as "not ours". Only when the walk reaches the ancestor
    /// are the processes on the chain opened, which rules out a process_id reused on the chain.
    fn is_descendant(
        &self,
        process_id: u32,
        ancestor_process_id: u32,
    ) -> Result<bool, PlatformError> {
        if process_id == ancestor_process_id {
            return Ok(false);
        }

        if !self.entries.contains_key(&process_id) {
            return Err(PlatformError::Undecidable(
                "the process is not in the snapshot",
            ));
        }

        let Some(chain) =
            self.chain_to_ancestor(process_id, ancestor_process_id, MAX_ANCESTRY_DEPTH)
        else {
            return Ok(false);
        };
        let ancestor_times = self
            .query(ancestor_process_id)
            .map_err(|_| PlatformError::Undecidable("the ancestor cannot be opened"))?;
        match self.chain_times(&chain) {
            Err(QueryFailure::Gone) => Ok(false),
            Err(QueryFailure::Denied) => Err(PlatformError::Undecidable(
                "a process on the chain cannot be opened",
            )),
            Ok(process_times) => Ok(Self::is_chain_ordered(
                &process_times,
                ancestor_times.creation_time,
                None,
            )),
        }
    }

    /// The running descendants of the ancestor whose image name matches a pattern.
    ///
    /// A descendant must reach the ancestor within `max_depth` parent steps over processes
    /// still in the snapshot, every process on its chain must have been created no later
    /// than the one below it, and the process directly under the ancestor must have been
    /// created no earlier than the ancestor. Fails when the answer cannot be trusted.
    fn find_live_descendants(
        &self,
        descendant_query: &DescendantQuery<'_>,
    ) -> Result<Vec<ProcessIdentity>, PlatformError> {
        let ancestor_times = self.query(descendant_query.ancestor_process_id);
        let mut upper_bound: Option<u64> = None;
        let mut lower_bound = match descendant_query.ancestor_creation_time {
            None => {
                ancestor_times
                    .map_err(|_| PlatformError::Undecidable("the ancestor cannot be opened"))?
                    .creation_time
            }
            Some(given) => {
                if ancestor_times == Err(QueryFailure::Denied) {
                    return Err(PlatformError::Undecidable(
                        "the process holding the ancestor's pid cannot be opened",
                    ));
                }

                if let Ok(process_times) = ancestor_times {
                    if process_times.creation_time != given {
                        upper_bound = Some(process_times.creation_time);
                    }
                }
                given
            }
        };
        if let Some(created_after) = descendant_query.created_after {
            lower_bound = lower_bound.max(created_after);
        }

        let mut descendants = Vec::new();
        for process_entry in self.entries.values() {
            if process_entry.process_id == descendant_query.ancestor_process_id
                || ROOT_PROCESS_IDS.contains(&process_entry.process_id)
            {
                continue;
            }

            if !is_matching_any_pattern(
                &process_entry.executable_name,
                descendant_query.name_patterns,
            ) {
                continue;
            }

            let Some(chain) = self.chain_to_ancestor(
                process_entry.process_id,
                descendant_query.ancestor_process_id,
                descendant_query.max_depth,
            ) else {
                continue;
            };
            let process_times = match self.chain_times(&chain) {
                // A process on the chain exited after the snapshot was taken. If it was
                // the candidate it is not live; if it was an intermediate process the
                // chain can no longer be followed.
                Err(QueryFailure::Gone) => continue,
                Err(QueryFailure::Denied) => {
                    return Err(PlatformError::Undecidable(
                        "a process on a matching chain cannot be opened",
                    ))
                }
                Ok(process_times) => process_times,
            };
            if !Self::is_chain_ordered(&process_times, lower_bound, upper_bound)
                || !process_times[0].is_running
            {
                continue;
            }

            descendants.push(ProcessIdentity {
                process_id: process_entry.process_id,
                creation_time: process_times[0].creation_time,
                executable_name: process_entry.executable_name.clone(),
            });
        }
        descendants.sort_by_key(|process_identity| process_identity.process_id);
        Ok(descendants)
    }

    /// The identity of the process that has `process_id` now; `None` when it is gone.
    fn identity_of(&self, process_id: u32) -> Result<Option<ProcessIdentity>, PlatformError> {
        let Some(process_entry) = self.entries.get(&process_id) else {
            return Ok(None);
        };
        match self.query(process_id) {
            Err(QueryFailure::Gone) => Ok(None),
            Err(QueryFailure::Denied) => {
                Err(PlatformError::Undecidable("the process cannot be opened"))
            }
            Ok(process_times) => Ok(Some(ProcessIdentity {
                process_id,
                creation_time: process_times.creation_time,
                executable_name: process_entry.executable_name.clone(),
            })),
        }
    }

    /// Whether the identified process still runs. `Ok(false)` when no process has the process_id,
    /// one with a different image name has it (needs no access to the process), or one
    /// with the same name but another creation time has it. An error when a process with
    /// the same name has the process_id but cannot be opened.
    fn is_alive(&self, process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
        let Some(process_entry) = self.entries.get(&process_identity.process_id) else {
            return Ok(false);
        };
        if process_entry.executable_name != process_identity.executable_name {
            return Ok(false);
        }

        match self.query(process_identity.process_id) {
            Err(QueryFailure::Gone) => Ok(false),
            Err(QueryFailure::Denied) => {
                Err(PlatformError::Undecidable("the process cannot be opened"))
            }
            Ok(process_times) => Ok(
                process_times.creation_time == process_identity.creation_time
                    && process_times.is_running,
            ),
        }
    }

    /// Every running process whose image name matches a pattern. A process that exited
    /// after the snapshot, or that cannot be opened, is left out rather than failing the
    /// listing: without its creation time it cannot be told apart from a later process
    /// that reuses its process_id, so nothing could safely be done with it anyway.
    fn find_live_processes(&self, name_patterns: &[String]) -> Vec<ProcessIdentity> {
        let mut live: Vec<ProcessIdentity> = self
            .entries
            .values()
            .filter(|process_entry| !ROOT_PROCESS_IDS.contains(&process_entry.process_id))
            .filter(|process_entry| {
                is_matching_any_pattern(&process_entry.executable_name, name_patterns)
            })
            .filter_map(|process_entry| match self.query(process_entry.process_id) {
                Ok(process_times) if process_times.is_running => Some(ProcessIdentity {
                    process_id: process_entry.process_id,
                    creation_time: process_times.creation_time,
                    executable_name: process_entry.executable_name.clone(),
                }),
                _ => None,
            })
            .collect();
        live.sort_by_key(|process_identity| process_identity.process_id);
        live
    }

    /// Every process whose image name matches a pattern and which could not be opened.
    fn find_unopenable_processes(&self, name_patterns: &[String]) -> Vec<UnopenableProcess> {
        let mut unopenable: Vec<UnopenableProcess> = self
            .entries
            .values()
            .filter(|process_entry| !ROOT_PROCESS_IDS.contains(&process_entry.process_id))
            .filter(|process_entry| {
                is_matching_any_pattern(&process_entry.executable_name, name_patterns)
            })
            .filter(|process_entry| {
                self.query(process_entry.process_id) == Err(QueryFailure::Denied)
            })
            .map(|process_entry| UnopenableProcess {
                process_id: process_entry.process_id,
                executable_name: process_entry.executable_name.clone(),
            })
            .collect();
        unopenable.sort_by_key(|unopenable_process| unopenable_process.process_id);
        unopenable
    }

    /// Open the process, or answer from the cache when it was opened before.
    fn query(&self, process_id: u32) -> Result<ProcessTimes, QueryFailure> {
        if let Some(answer) = self.cache.borrow().get(&process_id) {
            return *answer;
        }

        let answer = (self.query_process)(process_id);
        self.cache.borrow_mut().insert(process_id, answer);
        answer
    }

    /// `process_id, its parent, ..., the child of ancestor_process_id` when the walk reaches
    /// `ancestor_process_id` within `max_depth` parent steps. `None` when the walk ends first: at
    /// a parent missing from the snapshot, at a root process_id, or at the depth cap.
    fn chain_to_ancestor(
        &self,
        process_id: u32,
        ancestor_process_id: u32,
        max_depth: usize,
    ) -> Option<Vec<u32>> {
        let mut chain = vec![process_id];
        let mut current = process_id;
        for _ in 0..max_depth {
            let parent_process_id = self.entries.get(&current)?.parent_process_id;
            if parent_process_id == ancestor_process_id {
                return Some(chain);
            }

            if ROOT_PROCESS_IDS.contains(&parent_process_id)
                || !self.entries.contains_key(&parent_process_id)
            {
                return None;
            }

            chain.push(parent_process_id);
            current = parent_process_id;
        }
        None
    }

    /// Open every process on the chain, bottom first, stopping at the first failure.
    fn chain_times(&self, chain: &[u32]) -> Result<Vec<ProcessTimes>, QueryFailure> {
        chain
            .iter()
            .map(|&process_id| self.query(process_id))
            .collect()
    }

    /// Whether the chain's creation times are consistent with real parent links: each
    /// process created no later than the one below it, the top one no earlier than
    /// `lower_bound` and, if given, no later than `upper_bound`.
    fn is_chain_ordered(
        chain_process_times: &[ProcessTimes],
        lower_bound: u64,
        upper_bound: Option<u64>,
    ) -> bool {
        let Some(top) = chain_process_times.last() else {
            return false;
        };
        if top.creation_time < lower_bound {
            return false;
        }

        if upper_bound.is_some_and(|bound| top.creation_time > bound) {
            return false;
        }

        chain_process_times
            .windows(2)
            .all(|pair| pair[1].creation_time <= pair[0].creation_time)
    }
}

/// A tree whose processes are opened through the system.
type SystemProcessTree = ProcessTree<fn(u32) -> Result<ProcessTimes, QueryFailure>>;

/// The process questions, answered by the operating system.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct WindowsProcesses;

impl ProcessQuery for WindowsProcesses {
    fn identity(&self, process_id: u32) -> Result<Option<ProcessIdentity>, PlatformError> {
        snapshot_tree()?.identity_of(process_id)
    }

    fn is_alive(&self, process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
        snapshot_tree()?.is_alive(process_identity)
    }

    fn is_descendant(
        &self,
        process_id: u32,
        ancestor_process_id: u32,
    ) -> Result<bool, PlatformError> {
        snapshot_tree()?.is_descendant(process_id, ancestor_process_id)
    }

    fn find_live_descendants(
        &self,
        descendant_query: &DescendantQuery<'_>,
    ) -> Result<Vec<ProcessIdentity>, PlatformError> {
        snapshot_tree()?.find_live_descendants(descendant_query)
    }

    fn find_live_processes(
        &self,
        name_patterns: &[String],
    ) -> Result<Vec<ProcessIdentity>, PlatformError> {
        Ok(snapshot_tree()?.find_live_processes(name_patterns))
    }

    fn find_unopenable_processes(
        &self,
        name_patterns: &[String],
    ) -> Result<Vec<UnopenableProcess>, PlatformError> {
        Ok(snapshot_tree()?.find_unopenable_processes(name_patterns))
    }

    fn read_command_line(
        &self,
        process_identity: &ProcessIdentity,
    ) -> Result<Option<String>, PlatformError> {
        let nt_query = resolve_nt_query_information_process().ok_or(PlatformError::Undecidable(
            "ntdll does not offer the command line query",
        ))?;
        // SAFETY: OpenProcess has no preconditions.
        let raw_handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                process_identity.process_id,
            )
        };
        let Some(owned_handle) = own_handle(raw_handle) else {
            return Ok(None);
        };
        let process = owned_handle.as_raw_handle() as HANDLE;
        // The creation time is checked through the same handle the command line is read
        // from, so a process that took the process_id after the identity was recorded is never
        // read in its place.
        match times_of_open_process(process) {
            Some(process_times)
                if process_times.creation_time == process_identity.creation_time
                    && process_times.is_running => {}
            _ => return Ok(None),
        }
        query_command_line(nt_query, process)
            .map(Some)
            .ok_or(PlatformError::Undecidable(
                "the command line could not be read",
            ))
    }

    fn terminate(&self, process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
        // SAFETY: OpenProcess has no preconditions.
        let raw_handle = unsafe {
            OpenProcess(
                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                process_identity.process_id,
            )
        };
        let Some(owned_handle) = own_handle(raw_handle) else {
            // SAFETY: GetLastError only reads the calling thread's error code.
            let error_code = unsafe { GetLastError() };
            return if error_code == ERROR_INVALID_PARAMETER {
                Ok(false)
            } else {
                Err(PlatformError::Os(error_code))
            };
        };
        let process = owned_handle.as_raw_handle() as HANDLE;
        // The check and the termination use one handle, so the process_id cannot be reused
        // between them.
        match times_of_open_process(process) {
            Some(process_times)
                if process_times.creation_time == process_identity.creation_time
                    && process_times.is_running => {}
            Some(_) => return Ok(false),
            None => return Err(PlatformError::Undecidable("the process cannot be read")),
        }

        // SAFETY: the handle was opened with PROCESS_TERMINATE.
        if unsafe { TerminateProcess(process, TERMINATION_EXIT_CODE) } == 0 {
            // SAFETY: GetLastError only reads the calling thread's error code.
            return Err(PlatformError::Os(unsafe { GetLastError() }));
        }
        Ok(true)
    }
}

/// The image path of the identified process, read through the same handle that confirms it is
/// still that process. `Ok(None)` when it is gone or its id belongs to another process now.
pub(crate) fn read_image_path(
    process_identity: &ProcessIdentity,
) -> Result<Option<PathBuf>, PlatformError> {
    // SAFETY: OpenProcess has no preconditions.
    let raw_handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            process_identity.process_id,
        )
    };
    let Some(owned_handle) = own_handle(raw_handle) else {
        // SAFETY: GetLastError only reads the calling thread's error code.
        let error_code = unsafe { GetLastError() };
        return if error_code == ERROR_INVALID_PARAMETER {
            Ok(None)
        } else {
            Err(PlatformError::Os(error_code))
        };
    };
    let process = owned_handle.as_raw_handle() as HANDLE;
    match times_of_open_process(process) {
        Some(process_times)
            if process_times.creation_time == process_identity.creation_time
                && process_times.is_running => {}
        Some(_) => return Ok(None),
        None => return Err(PlatformError::Undecidable("the process cannot be read")),
    }

    let mut buffer = vec![0_u16; IMAGE_PATH_MAX_UNITS];
    let mut length = buffer.len() as u32;
    // SAFETY: the handle is open for query, and the buffer is valid for `length` units.
    let is_queried = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            buffer.as_mut_ptr(),
            &mut length,
        )
    };
    if is_queried == 0 {
        // SAFETY: GetLastError only reads the calling thread's error code.
        return Err(PlatformError::Os(unsafe { GetLastError() }));
    }
    let units = (length as usize).min(buffer.len());
    Ok(Some(PathBuf::from(OsString::from_wide(&buffer[..units]))))
}

/// A pattern that matches exactly one image name, ignoring case.
pub(crate) fn executable_name_pattern(executable_name: &str) -> String {
    executable_name.to_lowercase()
}

/// Creation time and running state through an open process handle.
pub(crate) fn times_of_open_process(process: HANDLE) -> Option<ProcessTimes> {
    let zero_filetime = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut creation, mut exit, mut kernel, mut user) =
        (zero_filetime, zero_filetime, zero_filetime, zero_filetime);
    // SAFETY: the handle is open and every out pointer is valid for the call.
    let has_times =
        unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) };
    if has_times == 0 {
        return None;
    }

    let mut exit_code: u32 = 0;
    // SAFETY: as above.
    if unsafe { GetExitCodeProcess(process, &mut exit_code) } == 0 {
        return None;
    }
    Some(ProcessTimes {
        creation_time: filetime_to_u64(&creation),
        is_running: exit_code == STILL_ACTIVE_CODE,
    })
}

/// List every process with its parent id and image name.
pub(crate) fn read_process_snapshot() -> Result<Vec<ProcessEntry>, PlatformError> {
    // SAFETY: the call takes no pointers.
    let raw_snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    let Some(snapshot) = own_handle(raw_snapshot) else {
        // SAFETY: GetLastError only reads the calling thread's error code.
        return Err(PlatformError::Os(unsafe { GetLastError() }));
    };
    let snapshot_handle = snapshot.as_raw_handle() as HANDLE;

    // SAFETY: PROCESSENTRY32W is plain data for which all-zero is a valid value.
    let mut snapshot_entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    snapshot_entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    let mut entries = Vec::new();
    // SAFETY: the snapshot is open and the entry is valid with its size set.
    let mut has_entry = unsafe { Process32FirstW(snapshot_handle, &mut snapshot_entry) } != 0;
    while has_entry {
        let name_length = snapshot_entry
            .szExeFile
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(snapshot_entry.szExeFile.len());
        entries.push(ProcessEntry {
            process_id: snapshot_entry.th32ProcessID,
            parent_process_id: snapshot_entry.th32ParentProcessID,
            executable_name: String::from_utf16_lossy(&snapshot_entry.szExeFile[..name_length])
                .to_lowercase(),
        });
        // SAFETY: as above.
        has_entry = unsafe { Process32NextW(snapshot_handle, &mut snapshot_entry) } != 0;
    }

    // SAFETY: GetLastError only reads the calling thread's error code.
    let error_code = unsafe { GetLastError() };
    if error_code != ERROR_NO_MORE_FILES {
        return Err(PlatformError::Os(error_code));
    }
    Ok(entries)
}

/// Whether an image name matches a pattern with `*` and `?`, ignoring case. The patterns
/// the bridge uses are exact file names, which hold neither character.
fn is_name_matching(name: &str, pattern: &str) -> bool {
    let name_characters: Vec<char> = name.to_lowercase().chars().collect();
    let pattern_characters: Vec<char> = pattern.to_lowercase().chars().collect();

    let (mut name_index, mut pattern_index) = (0, 0);
    let mut backtrack: Option<(usize, usize)> = None;
    while name_index < name_characters.len() {
        if pattern_index < pattern_characters.len()
            && (pattern_characters[pattern_index] == WILDCARD_ANY_SINGLE
                || pattern_characters[pattern_index] == name_characters[name_index])
        {
            name_index += 1;
            pattern_index += 1;
        } else if pattern_index < pattern_characters.len()
            && pattern_characters[pattern_index] == WILDCARD_ANY_SEQUENCE
        {
            backtrack = Some((pattern_index, name_index));
            pattern_index += 1;
        } else if let Some((star_pattern, star_name)) = backtrack {
            pattern_index = star_pattern + 1;
            name_index = star_name + 1;
            backtrack = Some((star_pattern, star_name + 1));
        } else {
            return false;
        }
    }
    pattern_characters[pattern_index..]
        .iter()
        .all(|&character| character == WILDCARD_ANY_SEQUENCE)
}

/// Whether an image name matches at least one of the patterns.
fn is_matching_any_pattern(name: &str, patterns: &[String]) -> bool {
    patterns
        .iter()
        .any(|pattern| is_name_matching(name, pattern))
}

/// Convert a FILETIME to the 64-bit count of 100 ns ticks it holds.
fn filetime_to_u64(filetime: &FILETIME) -> u64 {
    (u64::from(filetime.dwHighDateTime) << 32) | u64::from(filetime.dwLowDateTime)
}

/// Take ownership of a handle the system returned, or `None` for a null or invalid one.
fn own_handle(raw_handle: HANDLE) -> Option<OwnedHandle> {
    if raw_handle.is_null() || raw_handle == INVALID_HANDLE_VALUE {
        return None;
    }

    // SAFETY: the handle was just returned by the system and nothing else owns it.
    Some(unsafe { OwnedHandle::from_raw_handle(raw_handle as RawHandle) })
}

/// Open `process_id` for limited query and read its creation time and exit status.
fn query_process(process_id: u32) -> Result<ProcessTimes, QueryFailure> {
    // SAFETY: OpenProcess has no preconditions.
    let raw_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
    let Some(process_handle) = own_handle(raw_handle) else {
        // OpenProcess reports a process_id no process has with ERROR_INVALID_PARAMETER;
        // anything else means a process is there but could not be opened.
        // SAFETY: GetLastError only reads the calling thread's error code.
        let error_code = unsafe { GetLastError() };
        return Err(if error_code == ERROR_INVALID_PARAMETER {
            QueryFailure::Gone
        } else {
            QueryFailure::Denied
        });
    };
    times_of_open_process(process_handle.as_raw_handle() as HANDLE).ok_or(QueryFailure::Denied)
}

/// Take a fresh snapshot and wrap it with the system's process query.
fn snapshot_tree() -> Result<SystemProcessTree, PlatformError> {
    Ok(ProcessTree::new(read_process_snapshot()?, query_process))
}

/// Decode the buffer `ProcessCommandLineInformation` fills: a `UNICODE_STRING` followed by
/// its characters.
///
/// The `UNICODE_STRING` is two `USHORT`s (length and maximum length, in bytes) and a
/// pointer aligned to pointer size. The pointer is an address in this process; it must
/// point inside the same buffer, which starts at `buffer_address`, or the buffer is
/// rejected rather than read outside it. `None` for a malformed buffer, and an empty
/// string for an empty command line.
fn decode_command_line_buffer(raw: &[u8], buffer_address: usize) -> Option<String> {
    if raw.len() < UNICODE_STRING_HEADER_BYTES {
        return None;
    }

    // The first `USHORT` of the header is the length of the characters, in bytes.
    let length_in_bytes = usize::from(u16::from_le_bytes([raw[0], raw[1]]));
    if length_in_bytes % UTF16_UNIT_BYTES != 0 {
        return None;
    }

    if length_in_bytes == 0 {
        return Some(String::new());
    }

    let mut address_bytes = [0u8; POINTER_SIZE_BYTES];
    address_bytes.copy_from_slice(&raw[POINTER_SIZE_BYTES..UNICODE_STRING_HEADER_BYTES]);
    let string_address = usize::from_le_bytes(address_bytes);
    let string_offset = string_address.checked_sub(buffer_address)?;
    let string_end = string_offset.checked_add(length_in_bytes)?;
    if string_offset < UNICODE_STRING_HEADER_BYTES || string_end > raw.len() {
        return None;
    }

    let units: Vec<u16> = raw[string_offset..string_end]
        .as_chunks::<{ UTF16_UNIT_BYTES }>()
        .0
        .iter()
        .map(|unit_bytes| u16::from_le_bytes(*unit_bytes))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

/// The signature of `NtQueryInformationProcess`.
type NtQueryInformationProcess =
    unsafe extern "system" fn(HANDLE, i32, *mut c_void, u32, *mut u32) -> u32;

/// Resolve `NtQueryInformationProcess` from ntdll at run time, so that nothing links
/// against it and a system without it only loses command lines.
fn resolve_nt_query_information_process() -> Option<NtQueryInformationProcess> {
    let module_name: Vec<u16> = NTDLL_MODULE_NAME.encode_utf16().collect();
    // SAFETY: the name is a valid NUL-terminated wide string.
    let module = unsafe { GetModuleHandleW(module_name.as_ptr()) };
    if module.is_null() {
        return None;
    }

    // SAFETY: the name is a valid NUL-terminated string and the module is loaded.
    let function =
        unsafe { GetProcAddress(module, NT_QUERY_INFORMATION_PROCESS_NAME.as_ptr().cast()) }?;
    // SAFETY: NtQueryInformationProcess has exactly this signature.
    Some(unsafe {
        std::mem::transmute::<unsafe extern "system" fn() -> isize, NtQueryInformationProcess>(
            function,
        )
    })
}

/// Read the command line of an open process. Starts with a buffer that fits a usual
/// command line and grows it to the size the call asks for, a bounded number of times and
/// never past the longest command line Windows accepts.
fn query_command_line(nt_query: NtQueryInformationProcess, process: HANDLE) -> Option<String> {
    let max_buffer_bytes =
        UNICODE_STRING_HEADER_BYTES + UTF16_UNIT_BYTES * MAX_COMMAND_LINE_CHARACTERS;
    let mut buffer_bytes = COMMAND_LINE_INITIAL_BUFFER_BYTES;
    for _ in 0..MAX_COMMAND_LINE_ALLOCATIONS {
        // A u64 buffer keeps the UNICODE_STRING pointer aligned.
        let mut buffer = vec![0u64; buffer_bytes.div_ceil(BUFFER_WORD_BYTES)];
        let usable_bytes = buffer.len() * BUFFER_WORD_BYTES;
        let mut required: u32 = 0;
        // SAFETY: the buffer is valid for `usable_bytes` bytes and the handle is open.
        let status = unsafe {
            nt_query(
                process,
                PROCESS_COMMAND_LINE_INFORMATION,
                buffer.as_mut_ptr().cast(),
                usable_bytes as u32,
                &mut required,
            )
        };
        if status == 0 {
            let buffer_address = buffer.as_ptr() as usize;
            let raw: Vec<u8> = buffer.iter().flat_map(|word| word.to_le_bytes()).collect();
            return decode_command_line_buffer(&raw, buffer_address);
        }

        let required = required as usize;
        if !BUFFER_SIZE_STATUS_CODES.contains(&status)
            || required <= usable_bytes
            || required > max_buffer_bytes
        {
            return None;
        }
        buffer_bytes = required;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A snapshot entry with the given process_id, parent process_id and image name.
    fn entry(process_id: u32, parent_process_id: u32, name: &str) -> ProcessEntry {
        ProcessEntry {
            process_id,
            parent_process_id,
            executable_name: name.to_string(),
        }
    }

    /// An open-process answer for a process that runs and was created at `creation_time`.
    fn running(creation_time: u64) -> Result<ProcessTimes, QueryFailure> {
        Ok(ProcessTimes {
            creation_time,
            is_running: true,
        })
    }

    /// Owned patterns built from string slices.
    fn patterns(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    /// 100 (bridge) -> 200 (cmd.exe) -> 300 (unrealeditor.exe) -> 400 (werfault.exe)
    fn sample_tree() -> ProcessTree<impl Fn(u32) -> Result<ProcessTimes, QueryFailure>> {
        ProcessTree::new(
            vec![
                entry(100, 1, "bridge.exe"),
                entry(200, 100, "cmd.exe"),
                entry(300, 200, "unrealeditor.exe"),
                entry(400, 300, "werfault.exe"),
                entry(500, 1, "unrealeditor.exe"),
            ],
            |process_id| match process_id {
                100 => running(10),
                200 => running(20),
                300 => running(30),
                400 => running(40),
                500 => running(50),
                _ => Err(QueryFailure::Gone),
            },
        )
    }

    #[test]
    fn a_process_that_refuses_to_be_opened_is_reported_apart_from_the_live_ones() {
        let process_tree = ProcessTree::new(
            vec![
                entry(100, 1, "python.exe"),
                entry(200, 1, "py.exe"),
                entry(300, 1, "python.exe"),
                entry(400, 1, "services.exe"),
            ],
            |process_id| match process_id {
                100 => running(10),
                300 => Err(QueryFailure::Gone),
                _ => Err(QueryFailure::Denied),
            },
        );
        let name_patterns = patterns(&["py*.exe"]);

        let live = process_tree.find_live_processes(&name_patterns);
        let unopenable = process_tree.find_unopenable_processes(&name_patterns);

        assert_eq!(live.len(), 1);
        assert_eq!(live[0].process_id, 100);
        assert_eq!(
            unopenable,
            vec![UnopenableProcess {
                process_id: 200,
                executable_name: "py.exe".to_owned(),
            }]
        );
    }

    #[test]
    fn names_match_case_insensitively_with_wildcards() {
        assert!(is_name_matching("UnrealEditor.exe", "unrealeditor*.exe"));
        assert!(is_name_matching(
            "unrealeditor-win64-debuggame.exe",
            "unrealeditor*.exe"
        ));
        assert!(!is_name_matching("unrealeditorx.dll", "unrealeditor*.exe"));
        assert!(is_name_matching("anything.exe", "*"));
        assert!(is_name_matching(
            "werfault.exe",
            &executable_name_pattern("WerFault.exe")
        ));
        assert!(!is_name_matching(
            "werfaultx.exe",
            &executable_name_pattern("WerFault.exe")
        ));
    }

    #[test]
    fn finds_descendants_through_an_intermediate_process() {
        let tree = sample_tree();
        let descendant_query = DescendantQuery {
            ancestor_process_id: 100,
            name_patterns: &patterns(&["unrealeditor*.exe", "werfault.exe"]),
            ancestor_creation_time: None,
            created_after: None,
            max_depth: MAX_ANCESTRY_DEPTH,
        };
        let found: Vec<u32> = tree
            .find_live_descendants(&descendant_query)
            .expect("the sample tree has an openable ancestor")
            .iter()
            .map(|process_identity| process_identity.process_id)
            .collect();
        assert_eq!(found, vec![300, 400]);
    }

    #[test]
    fn the_depth_limit_cuts_the_walk() {
        let tree = sample_tree();
        let descendant_query = DescendantQuery {
            ancestor_process_id: 100,
            name_patterns: &patterns(&["*"]),
            ancestor_creation_time: None,
            created_after: None,
            max_depth: 1,
        };
        let found: Vec<u32> = tree
            .find_live_descendants(&descendant_query)
            .expect("the sample tree has an openable ancestor")
            .iter()
            .map(|process_identity| process_identity.process_id)
            .collect();
        assert_eq!(found, vec![200]);
    }

    #[test]
    fn a_child_older_than_a_reused_ancestor_pid_is_not_counted() {
        // The ancestor recorded creation time 5 has exited and process_id 100 now belongs to a
        // process created at 10: only children created no later than 10 are the old one's.
        let tree = sample_tree();
        let descendant_query = DescendantQuery {
            ancestor_process_id: 100,
            name_patterns: &patterns(&["*"]),
            ancestor_creation_time: Some(5),
            created_after: None,
            max_depth: 1,
        };
        let found = tree
            .find_live_descendants(&descendant_query)
            .expect("the sample tree has an openable ancestor");
        assert_eq!(found.len(), 0);
    }

    #[test]
    fn an_unopenable_ancestor_without_a_creation_time_is_undecidable() {
        let tree = ProcessTree::new(vec![entry(1000, 1, "a.exe")], |_| Err(QueryFailure::Denied));
        let descendant_query = DescendantQuery {
            ancestor_process_id: 1000,
            name_patterns: &patterns(&["*"]),
            ancestor_creation_time: None,
            created_after: None,
            max_depth: 4,
        };
        assert!(tree.find_live_descendants(&descendant_query).is_err());
    }

    #[test]
    fn descent_follows_recorded_parents() {
        let tree = sample_tree();
        assert!(tree
            .is_descendant(400, 100)
            .expect("the whole chain is openable"));
        assert!(!tree
            .is_descendant(500, 100)
            .expect("an unrelated process is decided as not a descendant"));
        assert!(!tree
            .is_descendant(100, 100)
            .expect("a process is never its own descendant"));
        assert!(tree.is_descendant(999, 100).is_err());
    }

    #[test]
    fn liveness_needs_the_same_name_and_creation_time() {
        let tree = sample_tree();
        let same = ProcessIdentity {
            process_id: 300,
            creation_time: 30,
            executable_name: "unrealeditor.exe".to_string(),
        };
        assert!(tree
            .is_alive(&same)
            .expect("the process with the same identity is openable"));
        let reused = ProcessIdentity {
            creation_time: 31,
            ..same.clone()
        };
        assert!(!tree
            .is_alive(&reused)
            .expect("a different creation time is decided as not alive"));
        let renamed = ProcessIdentity {
            executable_name: "other.exe".to_string(),
            ..same
        };
        assert!(!tree
            .is_alive(&renamed)
            .expect("a different image name is decided as not alive"));
    }

    #[test]
    fn decodes_a_command_line_buffer_and_rejects_pointers_outside_it() {
        let pointer_size = std::mem::size_of::<usize>();
        let header = 2 * pointer_size;
        let text: Vec<u8> = "ab"
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        let base = 0x1000usize;
        let mut raw = vec![0u8; header + text.len()];
        raw[0..2].copy_from_slice(&(text.len() as u16).to_le_bytes());
        raw[2..4].copy_from_slice(&(text.len() as u16).to_le_bytes());
        raw[pointer_size..header].copy_from_slice(&(base + header).to_le_bytes());
        raw[header..].copy_from_slice(&text);
        assert_eq!(
            decode_command_line_buffer(&raw, base).as_deref(),
            Some("ab")
        );

        raw[pointer_size..header].copy_from_slice(&(base + header + 4).to_le_bytes());
        assert_eq!(decode_command_line_buffer(&raw, base), None);
    }
}
