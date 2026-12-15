//! Finds out whether the deployment folder is in use before anything in it is replaced or
//! removed.
//!
//! A process counts as using the folder when its image is the bridge executable (or one moved
//! aside) or the virtual environment's Python in the folder, or when its command line names the
//! 1.x entry script in the folder. A process whose image or command line cannot be read cannot be
//! ruled out, so it is reported as unconfirmed and the caller stops: "could not find out" is never
//! treated as "free".

use std::fmt;
use std::path::{Path, PathBuf};

use crate::cli::known_files::{
    is_backup_executable_name, BRIDGE_EXECUTABLE_FILE_NAME, VIRTUAL_ENVIRONMENT_DIRECTORY_NAME,
};
use crate::platform::{PlatformError, ProcessIdentity, ProcessQuery};

/// Image names that may be the bridge or an interpreter running its 1.x scripts.
const CANDIDATE_NAME_PATTERNS: &[&str] = &["uaip-mcp-bridge*.exe", "py*.exe", "uv.exe"];

/// Image-name prefixes of an interpreter or launcher whose command line is looked at.
const INTERPRETER_NAME_PREFIXES: &[&str] = &["py", "uv"];

/// The entry script of the 1.x bridge.
const ENTRY_SCRIPT_FILE_NAME: &str = "thin_proxy.py";

/// The folder of a virtual environment that holds its interpreter.
const VIRTUAL_ENVIRONMENT_SCRIPTS_DIRECTORY_NAME: &str = "Scripts";

/// The interpreter file of a virtual environment.
const VIRTUAL_ENVIRONMENT_PYTHON_FILE_NAME: &str = "python.exe";

/// Why a process that the system refuses to open is unconfirmed.
const UNOPENABLE_DETAIL: &str = "the system refuses to open it";

/// The label used when the list of processes itself cannot be read.
const PROCESS_LIST_LABEL: &str = "process list";

/// How a process's image path is read. It is a parameter so that tests need no real process.
pub(crate) type ImagePathReader<'a> =
    &'a dyn Fn(&ProcessIdentity) -> Result<Option<PathBuf>, PlatformError>;

/// What ties a process to the folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UsingReason {
    /// It runs the bridge executable of the folder, or one moved aside there.
    BridgeExecutable,

    /// It runs the Python of the folder's virtual environment.
    VirtualEnvironmentPython,

    /// Its command line names the 1.x entry script of the folder.
    EntryScript,
}

/// Why a process is, or may be, using the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProcessNote {
    /// The process is known to use the folder.
    Using {
        /// Its process id.
        process_id: u32,

        /// Its image name.
        executable_name: String,

        /// What ties it to the folder.
        reason: UsingReason,
    },

    /// The process could not be inspected, so it cannot be ruled out.
    Unreadable {
        /// Its process id, or 0 when the process list itself could not be read.
        process_id: u32,

        /// Its image name, or a label for what could not be read.
        executable_name: String,

        /// Why it could not be read.
        detail: String,
    },
}

impl fmt::Display for ProcessNote {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Using {
                process_id,
                executable_name,
                reason,
            } => write!(
                formatter,
                "PID {process_id} ({executable_name}): {}",
                match reason {
                    UsingReason::BridgeExecutable => "runs the bridge executable of the folder",
                    UsingReason::VirtualEnvironmentPython => {
                        "runs the Python of the folder's virtual environment"
                    }
                    UsingReason::EntryScript => "runs the 1.x entry script of the folder",
                }
            ),
            Self::Unreadable {
                process_id,
                executable_name,
                detail,
            } => write!(
                formatter,
                "PID {process_id} ({executable_name}): cannot be confirmed ({detail})"
            ),
        }
    }
}

/// What the in-use check found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct InUseReport {
    /// Processes known to use the folder.
    pub(crate) holders: Vec<ProcessNote>,

    /// Processes that could not be inspected.
    pub(crate) unreadable: Vec<ProcessNote>,
}

impl InUseReport {
    /// Whether nothing uses the folder and nothing was left unconfirmed.
    pub(crate) fn is_clear(&self) -> bool {
        self.holders.is_empty() && self.unreadable.is_empty()
    }

    /// Every note, the holders first.
    pub(crate) fn notes(&self) -> impl Iterator<Item = &ProcessNote> {
        self.holders.iter().chain(self.unreadable.iter())
    }
}

/// The paths of the folder that matter, in the form they are compared in.
struct FolderIdentity {
    /// The bridge executable.
    executable_text: String,

    /// The virtual environment's interpreter.
    python_text: String,

    /// The 1.x entry script.
    entry_script_text: String,

    /// The folder itself.
    folder_text: String,
}

impl FolderIdentity {
    /// The comparison forms of the paths in a destination folder.
    fn new(destination: &Path) -> Self {
        let python_path = destination
            .join(VIRTUAL_ENVIRONMENT_DIRECTORY_NAME)
            .join(VIRTUAL_ENVIRONMENT_SCRIPTS_DIRECTORY_NAME)
            .join(VIRTUAL_ENVIRONMENT_PYTHON_FILE_NAME);
        Self {
            executable_text: comparable_text(&destination.join(BRIDGE_EXECUTABLE_FILE_NAME)),
            python_text: comparable_text(&python_path),
            entry_script_text: comparable_text(&destination.join(ENTRY_SCRIPT_FILE_NAME)),
            folder_text: comparable_text(destination),
        }
    }

    /// What an image path (already in comparable form) ties its process to, if anything.
    fn classify_image(&self, image_text: &str) -> Option<UsingReason> {
        if image_text == self.executable_text {
            return Some(UsingReason::BridgeExecutable);
        }
        if image_text == self.python_text {
            return Some(UsingReason::VirtualEnvironmentPython);
        }

        let (parent_text, file_name) = image_text.rsplit_once('\\')?;
        (parent_text == self.folder_text && is_backup_executable_name(file_name))
            .then_some(UsingReason::BridgeExecutable)
    }
}

/// What looking at one candidate process found.
enum CandidateVerdict {
    /// It has nothing to do with the folder.
    Unrelated,

    /// It uses the folder.
    Using(UsingReason),

    /// It could not be inspected, with the reason.
    Unreadable(String),
}

/// Look for processes that use the folder. The process with `own_process_id` is left out: it is
/// this command itself.
pub(crate) fn check_destination_in_use(
    processes: &dyn ProcessQuery,
    read_image_path: ImagePathReader<'_>,
    destination: &Path,
    own_process_id: u32,
) -> InUseReport {
    let mut in_use_report = InUseReport::default();
    let name_patterns: Vec<String> = CANDIDATE_NAME_PATTERNS
        .iter()
        .map(|pattern| (*pattern).to_owned())
        .collect();
    let listings = processes
        .find_live_processes(&name_patterns)
        .and_then(|candidates| {
            let unopenable = processes.find_unopenable_processes(&name_patterns)?;
            Ok((candidates, unopenable))
        });
    let (candidates, unopenable) = match listings {
        Ok(listings) => listings,
        Err(platform_error) => {
            in_use_report.unreadable.push(ProcessNote::Unreadable {
                process_id: 0,
                executable_name: PROCESS_LIST_LABEL.to_owned(),
                detail: platform_error.to_string(),
            });
            return in_use_report;
        }
    };

    for refused in unopenable {
        in_use_report.unreadable.push(ProcessNote::Unreadable {
            process_id: refused.process_id,
            executable_name: refused.executable_name,
            detail: UNOPENABLE_DETAIL.to_owned(),
        });
    }

    let folder = FolderIdentity::new(destination);
    for candidate in candidates
        .iter()
        .filter(|candidate| candidate.process_id != own_process_id)
    {
        let process_id = candidate.process_id;
        let executable_name = candidate.executable_name.clone();
        match inspect_candidate(processes, read_image_path, &folder, candidate) {
            CandidateVerdict::Unrelated => {}
            CandidateVerdict::Using(reason) => in_use_report.holders.push(ProcessNote::Using {
                process_id,
                executable_name,
                reason,
            }),
            CandidateVerdict::Unreadable(detail) => {
                in_use_report.unreadable.push(ProcessNote::Unreadable {
                    process_id,
                    executable_name,
                    detail,
                })
            }
        }
    }
    in_use_report
}

/// Whether a file cannot be opened for exclusive use, because another process holds it open or
/// because that cannot be told. A file that does not exist is not held.
pub(crate) fn is_file_held_open(file_path: &Path) -> bool {
    if !file_path.exists() {
        return false;
    }
    open_exclusively(file_path).is_err()
}

/// Open a file with no sharing, which fails while any other process has it open.
#[cfg(windows)]
fn open_exclusively(file_path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(file_path)
}

/// Open a file for reading. Without the Windows sharing rules there is nothing to detect.
#[cfg(not(windows))]
fn open_exclusively(file_path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(file_path)
}

/// Decide whether one candidate process uses the folder.
fn inspect_candidate(
    processes: &dyn ProcessQuery,
    read_image_path: ImagePathReader<'_>,
    folder: &FolderIdentity,
    candidate: &ProcessIdentity,
) -> CandidateVerdict {
    let image_path = match read_image_path(candidate) {
        Ok(Some(image_path)) => image_path,
        // It ended, or its id now belongs to another process, since it was listed.
        Ok(None) => return CandidateVerdict::Unrelated,
        Err(platform_error) => {
            return CandidateVerdict::Unreadable(format!("image path: {platform_error}"));
        }
    };
    if let Some(reason) = folder.classify_image(&comparable_text(&image_path)) {
        return CandidateVerdict::Using(reason);
    }

    let lowercase_name = candidate.executable_name.to_lowercase();
    let is_interpreter = INTERPRETER_NAME_PREFIXES
        .iter()
        .any(|prefix| lowercase_name.starts_with(prefix));
    if !is_interpreter {
        return CandidateVerdict::Unrelated;
    }

    match processes.read_command_line(candidate) {
        Ok(Some(command_line)) => {
            if comparable_text_of(&command_line).contains(&folder.entry_script_text) {
                CandidateVerdict::Using(UsingReason::EntryScript)
            } else {
                CandidateVerdict::Unrelated
            }
        }
        Ok(None) => CandidateVerdict::Unrelated,
        Err(platform_error) => {
            CandidateVerdict::Unreadable(format!("command line: {platform_error}"))
        }
    }
}

/// A path in the form paths are compared in: lower case, backslashes, no extended-length prefix.
fn comparable_text(compared_path: &Path) -> String {
    comparable_text_of(&compared_path.to_string_lossy())
}

/// The same for text that holds a path or a command line.
fn comparable_text_of(text: &str) -> String {
    text.replace('/', "\\")
        .replace("\\\\?\\", "")
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::UnopenableProcess;
    use std::collections::HashMap;

    /// A process list with canned answers.
    struct FakeProcesses {
        /// The processes `find_live_processes` returns.
        listed: Vec<ProcessIdentity>,

        /// The processes `find_unopenable_processes` returns.
        unopenable: Vec<UnopenableProcess>,

        /// Command lines by process id; a missing id reads as an error.
        command_lines: HashMap<u32, String>,

        /// Whether listing the processes fails.
        does_listing_fail: bool,
    }

    impl FakeProcesses {
        fn listing(listed: Vec<ProcessIdentity>) -> Self {
            Self {
                listed,
                unopenable: Vec::new(),
                command_lines: HashMap::new(),
                does_listing_fail: false,
            }
        }
    }

    impl ProcessQuery for FakeProcesses {
        fn identity(&self, _process_id: u32) -> Result<Option<ProcessIdentity>, PlatformError> {
            Ok(None)
        }

        fn is_alive(&self, _process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
            Ok(true)
        }

        fn is_descendant(
            &self,
            _process_id: u32,
            _ancestor_process_id: u32,
        ) -> Result<bool, PlatformError> {
            Ok(false)
        }

        fn find_live_descendants(
            &self,
            _descendant_query: &crate::platform::DescendantQuery<'_>,
        ) -> Result<Vec<ProcessIdentity>, PlatformError> {
            Ok(Vec::new())
        }

        fn find_live_processes(
            &self,
            _name_patterns: &[String],
        ) -> Result<Vec<ProcessIdentity>, PlatformError> {
            if self.does_listing_fail {
                return Err(PlatformError::Unsupported);
            }
            Ok(self.listed.clone())
        }

        fn find_unopenable_processes(
            &self,
            _name_patterns: &[String],
        ) -> Result<Vec<UnopenableProcess>, PlatformError> {
            Ok(self.unopenable.clone())
        }

        fn read_command_line(
            &self,
            process_identity: &ProcessIdentity,
        ) -> Result<Option<String>, PlatformError> {
            self.command_lines
                .get(&process_identity.process_id)
                .cloned()
                .map(Some)
                .ok_or(PlatformError::Unsupported)
        }

        fn terminate(&self, _process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
            Ok(false)
        }
    }

    fn process(process_id: u32, executable_name: &str) -> ProcessIdentity {
        ProcessIdentity {
            process_id,
            creation_time: 1,
            executable_name: executable_name.to_owned(),
        }
    }

    fn image_at(path: &str) -> impl Fn(&ProcessIdentity) -> Result<Option<PathBuf>, PlatformError> {
        let image_path = PathBuf::from(path);
        move |_: &ProcessIdentity| Ok(Some(image_path.clone()))
    }

    #[test]
    fn a_process_running_the_destination_executable_is_a_holder() {
        let processes = FakeProcesses::listing(vec![process(10, "uaip-mcp-bridge.exe")]);
        let reader = image_at("C:/Deploy/UAIP-MCP-Bridge.EXE");

        let in_use_report =
            check_destination_in_use(&processes, &reader, Path::new("C:\\Deploy"), 1);

        assert_eq!(in_use_report.holders.len(), 1);
        assert!(in_use_report.unreadable.is_empty());
    }

    #[test]
    fn the_same_executable_name_elsewhere_is_not_a_holder() {
        let processes = FakeProcesses::listing(vec![process(10, "uaip-mcp-bridge.exe")]);
        let reader = image_at("C:\\Other\\uaip-mcp-bridge.exe");

        let in_use_report =
            check_destination_in_use(&processes, &reader, Path::new("C:\\Deploy"), 1);

        assert!(in_use_report.is_clear());
    }

    #[test]
    fn the_own_process_is_left_out() {
        let processes = FakeProcesses::listing(vec![process(7, "uaip-mcp-bridge.exe")]);
        let reader = image_at("C:\\Deploy\\uaip-mcp-bridge.exe");

        let in_use_report =
            check_destination_in_use(&processes, &reader, Path::new("C:\\Deploy"), 7);

        assert!(in_use_report.is_clear());
    }

    #[test]
    fn a_python_running_the_entry_script_or_the_virtual_environment_is_a_holder() {
        let mut processes = FakeProcesses::listing(vec![
            process(20, "python.exe"),
            process(21, "python.exe"),
            process(22, "python.exe"),
        ]);
        processes.command_lines.insert(
            20,
            "python.exe \"C:\\Deploy\\thin_proxy.py\" --x".to_owned(),
        );
        processes
            .command_lines
            .insert(21, "python.exe other.py".to_owned());
        let reader = |process_identity: &ProcessIdentity| {
            Ok(Some(if process_identity.process_id == 22 {
                PathBuf::from("C:\\Deploy\\.venv\\Scripts\\python.exe")
            } else {
                PathBuf::from("C:\\Python\\python.exe")
            }))
        };

        let in_use_report =
            check_destination_in_use(&processes, &reader, Path::new("C:\\Deploy"), 1);

        let holder_ids: Vec<u32> = in_use_report
            .holders
            .iter()
            .map(|process_note| match process_note {
                ProcessNote::Using { process_id, .. }
                | ProcessNote::Unreadable { process_id, .. } => *process_id,
            })
            .collect();
        assert_eq!(holder_ids, vec![20, 22]);
        assert!(in_use_report.unreadable.is_empty());
    }

    #[test]
    fn a_process_that_cannot_be_read_is_unconfirmed_not_free() {
        let processes = FakeProcesses::listing(vec![process(30, "python.exe")]);
        let reader = image_at("C:\\Python\\python.exe");

        let in_use_report =
            check_destination_in_use(&processes, &reader, Path::new("C:\\Deploy"), 1);

        assert!(!in_use_report.is_clear());
        assert_eq!(in_use_report.unreadable.len(), 1);
        assert!(in_use_report.unreadable[0].to_string().contains("PID 30"));
    }

    #[test]
    fn a_process_the_system_refuses_to_open_is_unconfirmed_not_free() {
        let mut processes = FakeProcesses::listing(Vec::new());
        processes.unopenable = vec![UnopenableProcess {
            process_id: 31,
            executable_name: "py.exe".to_owned(),
        }];
        let reader = image_at("C:\\none.exe");

        let in_use_report =
            check_destination_in_use(&processes, &reader, Path::new("C:\\Deploy"), 1);

        assert!(!in_use_report.is_clear());
        assert!(in_use_report.unreadable[0].to_string().contains("PID 31"));
    }

    #[test]
    fn a_failing_process_list_is_unconfirmed() {
        let mut processes = FakeProcesses::listing(Vec::new());
        processes.does_listing_fail = true;
        let reader = image_at("C:\\none.exe");

        let in_use_report =
            check_destination_in_use(&processes, &reader, Path::new("C:\\Deploy"), 1);

        assert_eq!(in_use_report.unreadable.len(), 1);
    }

    #[test]
    fn a_process_that_ended_meanwhile_is_ignored() {
        let processes = FakeProcesses::listing(vec![process(40, "uaip-mcp-bridge.exe")]);
        let reader = |_: &ProcessIdentity| Ok(None);

        let in_use_report =
            check_destination_in_use(&processes, &reader, Path::new("C:\\Deploy"), 1);

        assert!(in_use_report.is_clear());
    }

    #[test]
    fn an_executable_moved_aside_in_the_folder_is_a_holder() {
        let processes = FakeProcesses::listing(vec![process(50, "uaip-mcp-bridge.2.0.old.exe")]);
        let reader = image_at("C:\\Deploy\\uaip-mcp-bridge.2.0.0.20261214.old.exe");

        let in_use_report =
            check_destination_in_use(&processes, &reader, Path::new("C:\\Deploy"), 1);

        assert_eq!(in_use_report.holders.len(), 1);
    }

    #[test]
    fn a_missing_file_is_not_held_and_a_free_one_is_not_either() {
        let scratch_directory = crate::guides::test_support::Scratch::new();
        let free_file = scratch_directory.write("free.txt", "x");

        assert!(!is_file_held_open(
            &scratch_directory.directory_path.join("missing.txt")
        ));
        assert!(!is_file_held_open(&free_file));
    }
}
