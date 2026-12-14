//! The survivors file: the processes a bridge launched, kept next to the lock file so a
//! later bridge can take them over (or refuse to launch a second editor on top of them).
//!
//! The bytes follow Python's `json.dumps(indent=2)` (see `lock_record` for why the
//! serializer is by hand). The file is replaced atomically: a temp file in the same
//! directory, then a rename.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::lock_record::python_json_string;
use crate::platform::{DescendantQuery, ProcessIdentity, ProcessQuery};

/// Largest survivors file that is read.
pub(crate) const MAX_FILE_BYTES: u64 = 64 * 1024;

/// The only layout version this bridge reads and writes.
pub(crate) const FILE_VERSION: i64 = 1;

/// The key of the layout version.
const VERSION_KEY: &str = "Version";

/// The key of the project path.
const UPROJECT_PATH_KEY: &str = "UProjectPath";

/// The key of the process list.
const PROCESSES_KEY: &str = "Processes";

/// The key of a process's kind.
const KIND_KEY: &str = "Kind";

/// The key of a process's id.
const PID_KEY: &str = "Pid";

/// The key of a process's creation time.
const CREATION_TIME_KEY: &str = "CreationTime";

/// The key of a process's executable name.
const EXECUTABLE_NAME_KEY: &str = "ExecutableName";

/// The key of a launch announcement time.
const ANNOUNCED_AT_KEY: &str = "AnnouncedAt";

/// Lower-case prefix of an editor executable name.
const EDITOR_NAME_PREFIX: &str = "unrealeditor";

/// Lower-case suffix of an editor executable name.
const EXECUTABLE_SUFFIX: &str = ".exe";

/// Name pattern that matches every process.
const ANY_NAME_PATTERN: &str = "*";

/// Depth that reaches only the direct children of a process.
const DIRECT_CHILD_DEPTH: usize = 1;

/// Suffix appended to the lock file path to name the survivors file.
const SURVIVORS_FILE_SUFFIX: &str = ".survivors.json";

/// Why a process is in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SurvivorKind {
    /// A launch was announced, and the process may not exist yet.
    Launching,

    /// The editor process the bridge launched.
    Launched,

    /// The root of a launch tree that is not the editor itself (a script host).
    Root,

    /// A live descendant of the launched editor.
    EditorDescendant,
}

impl SurvivorKind {
    /// The string stored in the file.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            SurvivorKind::Launching => "LAUNCHING",
            SurvivorKind::Launched => "LAUNCHED",
            SurvivorKind::Root => "ROOT",
            SurvivorKind::EditorDescendant => "EDITOR_DESCENDANT",
        }
    }

    /// The kind a stored string names, if any.
    fn parse(text: &str) -> Option<Self> {
        match text {
            "LAUNCHING" => Some(SurvivorKind::Launching),
            "LAUNCHED" => Some(SurvivorKind::Launched),
            "ROOT" => Some(SurvivorKind::Root),
            "EDITOR_DESCENDANT" => Some(SurvivorKind::EditorDescendant),
            _ => None,
        }
    }
}

/// One process of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SurvivorRecord {
    /// Why the process is listed.
    pub(crate) kind: SurvivorKind,

    /// Process id.
    pub(crate) process_id: u32,

    /// Process creation time (FILETIME ticks); together with the pid it names the process.
    pub(crate) creation_time: u64,

    /// Executable file name.
    pub(crate) executable_name: String,

    /// When the launch was announced (FILETIME ticks, comparable with a creation time); only
    /// for `Launching`.
    pub(crate) announced_at: Option<u64>,
}

impl SurvivorRecord {
    /// The key records are sorted by.
    fn sort_key(&self) -> (&'static str, u32, u64) {
        (self.kind.as_str(), self.process_id, self.creation_time)
    }
}

/// The parsed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SurvivorFile {
    /// The project the file belongs to, as written by the bridge that made it.
    pub(crate) uproject_path: String,

    /// The processes, sorted by kind, pid and creation time.
    pub(crate) records: Vec<SurvivorRecord>,
}

/// What reading the file found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SurvivorFileState {
    /// There is no file.
    Missing,

    /// The file could not be trusted. It is left in place and ignored.
    Invalid,

    /// A well-formed file.
    Valid(SurvivorFile),
}

/// The survivors file's path for a lock file path: `<lock path>.survivors.json`.
pub(crate) fn survivors_path(lock_path: &Path) -> PathBuf {
    let mut name = lock_path.as_os_str().to_owned();
    name.push(SURVIVORS_FILE_SUFFIX);
    PathBuf::from(name)
}

/// Serialize the file the way Python's `json.dumps(indent=2)` does (no trailing newline).
pub(crate) fn serialize(uproject_path: &str, records: &[SurvivorRecord]) -> String {
    let mut sorted: Vec<&SurvivorRecord> = records.iter().collect();
    sorted.sort_by_key(|survivor_record| survivor_record.sort_key());

    let mut output = String::new();
    output.push_str("{\n  \"Version\": 1,\n  \"UProjectPath\": ");
    output.push_str(&python_json_string(uproject_path));
    output.push_str(",\n  \"Processes\": ");
    if sorted.is_empty() {
        output.push_str("[]");
    } else {
        output.push_str("[\n");
        for (index, survivor_record) in sorted.iter().enumerate() {
            if index > 0 {
                output.push_str(",\n");
            }
            output.push_str("    {\n");
            output.push_str(&format!(
                "      \"Kind\": \"{}\",\n",
                survivor_record.kind.as_str()
            ));
            output.push_str(&format!("      \"Pid\": {},\n", survivor_record.process_id));
            output.push_str(&format!(
                "      \"CreationTime\": {},\n",
                survivor_record.creation_time
            ));
            output.push_str(&format!(
                "      \"ExecutableName\": {}",
                python_json_string(&survivor_record.executable_name)
            ));
            if survivor_record.kind == SurvivorKind::Launching {
                output.push_str(&format!(
                    ",\n      \"AnnouncedAt\": {}",
                    survivor_record.announced_at.unwrap_or(0)
                ));
            }
            output.push_str("\n    }");
        }
        output.push_str("\n  ]");
    }
    output.push_str("\n}");
    output
}

/// A positive integer from a JSON number. Booleans and floats are not accepted.
fn positive_integer(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(number) => number.as_u64().filter(|candidate| *candidate > 0),
        _ => None,
    }
}

/// Whether the executable name is an editor binary.
fn is_editor_name(name: &str) -> bool {
    let lowered = name.to_ascii_lowercase();
    lowered.starts_with(EDITOR_NAME_PREFIX) && lowered.ends_with(EXECUTABLE_SUFFIX)
}

/// One process entry. The outer `None` means the file is untrustworthy, the inner `None`
/// means the entry is valid but dropped.
fn parse_entry(entry_value: &Value) -> Option<Option<SurvivorRecord>> {
    let object = entry_value.as_object()?;
    let survivor_kind = SurvivorKind::parse(object.get(KIND_KEY)?.as_str()?)?;
    let process_id = u32::try_from(positive_integer(object.get(PID_KEY))?).ok()?;
    let creation_time = positive_integer(object.get(CREATION_TIME_KEY))?;
    let executable_name = object.get(EXECUTABLE_NAME_KEY)?.as_str()?;
    if executable_name.is_empty() {
        return None;
    }
    let announced_at = if survivor_kind == SurvivorKind::Launching {
        Some(positive_integer(object.get(ANNOUNCED_AT_KEY))?)
    } else {
        None
    };
    if survivor_kind == SurvivorKind::EditorDescendant && !is_editor_name(executable_name) {
        // A descendant that is not an editor is not ours to track; drop it quietly.
        return Some(None);
    }
    Some(Some(SurvivorRecord {
        kind: survivor_kind,
        process_id,
        creation_time,
        executable_name: executable_name.to_owned(),
        announced_at,
    }))
}

/// Parse the bytes of a survivors file.
pub(crate) fn parse(bytes: &[u8]) -> SurvivorFileState {
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return SurvivorFileState::Invalid;
    }
    let Ok(Value::Object(root)) = serde_json::from_slice::<Value>(bytes) else {
        return SurvivorFileState::Invalid;
    };
    let version_matches = root
        .get(VERSION_KEY)
        .and_then(Value::as_i64)
        .is_some_and(|version| version == FILE_VERSION);
    if !version_matches {
        return SurvivorFileState::Invalid;
    }
    let Some(Value::Array(entries)) = root.get(PROCESSES_KEY) else {
        return SurvivorFileState::Invalid;
    };
    let uproject_path = root
        .get(UPROJECT_PATH_KEY)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut records = Vec::new();
    for entry in entries {
        match parse_entry(entry) {
            None => return SurvivorFileState::Invalid,
            Some(None) => {}
            Some(Some(survivor_record)) => records.push(survivor_record),
        }
    }
    records.sort_by_key(|survivor_record| survivor_record.sort_key());
    SurvivorFileState::Valid(SurvivorFile {
        uproject_path,
        records,
    })
}

/// Read the survivors file.
pub(crate) fn read(survivors_file_path: &Path) -> SurvivorFileState {
    let metadata = match std::fs::metadata(survivors_file_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return SurvivorFileState::Missing;
        }
        Err(_) => return SurvivorFileState::Invalid,
    };
    if metadata.len() > MAX_FILE_BYTES {
        return SurvivorFileState::Invalid;
    }
    match std::fs::read(survivors_file_path) {
        Ok(bytes) => parse(&bytes),
        Err(_) => SurvivorFileState::Invalid,
    }
}

/// Write the file atomically: a temp file next to it, then a rename. The temp file is
/// removed when anything fails.
pub(crate) fn write_atomically(
    survivors_file_path: &Path,
    uproject_path: &str,
    records: &[SurvivorRecord],
) -> std::io::Result<()> {
    let mut temp_name = survivors_file_path
        .file_name()
        .unwrap_or_default()
        .to_owned();
    temp_name.push(format!(".{}.tmp", std::process::id()));
    let temp_path = survivors_file_path.with_file_name(temp_name);
    let result = (|| {
        let mut temp_file = std::fs::File::create(&temp_path)?;
        temp_file.write_all(serialize(uproject_path, records).as_bytes())?;
        temp_file.sync_all()?;
        drop(temp_file);
        std::fs::rename(&temp_path, survivors_file_path)
    })();
    if result.is_err() {
        // Best effort: the write failure is the error worth reporting.
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

/// Remove the file (best effort). A missing file is fine.
pub(crate) fn remove(survivors_file_path: &Path) {
    // Best effort by contract; a failure leaves a stale file that is ignored later.
    let _ = std::fs::remove_file(survivors_file_path);
}

impl SurvivorRecord {
    /// The process this record names.
    pub(crate) fn identity(&self) -> ProcessIdentity {
        ProcessIdentity {
            process_id: self.process_id,
            creation_time: self.creation_time,
            executable_name: self.executable_name.clone(),
        }
    }

    /// A record of the given kind for a process.
    fn from_identity(survivor_kind: SurvivorKind, process_identity: ProcessIdentity) -> Self {
        Self {
            kind: survivor_kind,
            process_id: process_identity.process_id,
            creation_time: process_identity.creation_time,
            executable_name: process_identity.executable_name,
            announced_at: None,
        }
    }

    /// A record of the process a launch started.
    pub(crate) fn launched(process_identity: ProcessIdentity) -> Self {
        Self::from_identity(SurvivorKind::Launched, process_identity)
    }

    /// A record of a live descendant of an editor this bridge launched.
    pub(crate) fn editor_descendant(process_identity: ProcessIdentity) -> Self {
        Self::from_identity(SurvivorKind::EditorDescendant, process_identity)
    }
}

/// Whether the recorded process may still run. A process that cannot be judged counts as
/// running: nothing is launched on top of it.
pub(crate) fn is_record_live<Q: ProcessQuery>(
    processes: &Q,
    survivor_record: &SurvivorRecord,
) -> bool {
    !matches!(processes.is_alive(&survivor_record.identity()), Ok(false))
}

/// Turn the records of the file into what this bridge has to keep an eye on.
///
/// A `LAUNCHED` record of a process this bridge does not hold becomes a `ROOT`. A
/// `LAUNCHING` announcement of this bridge itself is dropped. One of another bridge stays
/// while that bridge may still be launching (or cannot be judged); once it has ended it
/// stands for the processes it started after the announcement, as `ROOT` records.
pub(crate) fn take_over<Q: ProcessQuery>(
    processes: &Q,
    records: Vec<SurvivorRecord>,
    held: Option<&ProcessIdentity>,
    own_process_id: u32,
) -> Vec<SurvivorRecord> {
    let mut taken = Vec::new();
    for survivor_record in records {
        match survivor_record.kind {
            SurvivorKind::Launched => {
                if held != Some(&survivor_record.identity()) {
                    taken.push(SurvivorRecord::from_identity(
                        SurvivorKind::Root,
                        survivor_record.identity(),
                    ));
                }
            }
            SurvivorKind::Root | SurvivorKind::EditorDescendant => taken.push(survivor_record),
            SurvivorKind::Launching => {
                if survivor_record.process_id == own_process_id {
                    continue;
                }
                if is_record_live(processes, &survivor_record) {
                    taken.push(survivor_record);
                    continue;
                }
                let patterns = [ANY_NAME_PATTERN.to_owned()];
                let descendant_query = DescendantQuery {
                    ancestor_process_id: survivor_record.process_id,
                    name_patterns: &patterns,
                    ancestor_creation_time: Some(survivor_record.creation_time),
                    created_after: survivor_record.announced_at,
                    max_depth: DIRECT_CHILD_DEPTH,
                };
                match processes.find_live_descendants(&descendant_query) {
                    Ok(started) => taken.extend(started.into_iter().map(|process_identity| {
                        SurvivorRecord::from_identity(SurvivorKind::Root, process_identity)
                    })),
                    // Not traceable yet: keep the announcement so the next look tries again.
                    Err(_) => taken.push(survivor_record),
                }
            }
        }
    }
    taken
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Baseline bytes for an ASCII project path.
    const BASELINE_ASCII: &str =
        include_str!("../../conformance/baseline/survivors/ascii.survivors.json");
    /// Baseline bytes for a non-ASCII project path.
    const BASELINE_NON_ASCII: &str =
        include_str!("../../conformance/baseline/survivors/non_ascii.survivors.json");
    /// Baseline bytes for a path with a surrogate pair.
    const BASELINE_SURROGATE: &str =
        include_str!("../../conformance/baseline/survivors/surrogate_pair.survivors.json");

    /// One launched editor record.
    fn sample() -> Vec<SurvivorRecord> {
        vec![SurvivorRecord {
            kind: SurvivorKind::Launched,
            process_id: 5252,
            creation_time: 133_000_000_000_000_000,
            executable_name: "UnrealEditor.exe".to_owned(),
            announced_at: None,
        }]
    }

    #[test]
    fn serialization_matches_the_baseline_bytes() {
        assert_eq!(
            serialize("C:\\Projects\\Sample\\Sample.uproject", &sample()).as_bytes(),
            BASELINE_ASCII.as_bytes()
        );
        assert_eq!(
            serialize(
                "C:\\Projects\\サンプル プロジェクト\\Sample.uproject",
                &sample()
            )
            .as_bytes(),
            BASELINE_NON_ASCII.as_bytes()
        );
        assert_eq!(
            serialize("C:\\Projects\\Emoji \u{1F600}\\Sample.uproject", &sample()).as_bytes(),
            BASELINE_SURROGATE.as_bytes()
        );
    }

    #[test]
    fn baselines_parse_back_to_the_sample() {
        for baseline in [BASELINE_ASCII, BASELINE_NON_ASCII, BASELINE_SURROGATE] {
            let SurvivorFileState::Valid(survivor_file) = parse(baseline.as_bytes()) else {
                panic!("baseline must be valid");
            };
            assert_eq!(survivor_file.records, sample());
        }
    }

    #[test]
    fn an_empty_list_prints_as_brackets() {
        assert_eq!(
            serialize("p", &[]),
            "{\n  \"Version\": 1,\n  \"UProjectPath\": \"p\",\n  \"Processes\": []\n}"
        );
    }

    #[test]
    fn records_are_sorted_and_the_announcement_carries_its_time() {
        let records = vec![
            SurvivorRecord {
                kind: SurvivorKind::Launched,
                process_id: 2,
                creation_time: 5,
                executable_name: "UnrealEditor.exe".to_owned(),
                announced_at: None,
            },
            SurvivorRecord {
                kind: SurvivorKind::Launching,
                process_id: 1,
                creation_time: 4,
                executable_name: "cmd.exe".to_owned(),
                announced_at: Some(99),
            },
        ];
        let text = serialize("p", &records);
        let launched = text.find("LAUNCHED").unwrap();
        let launching = text.find("LAUNCHING").unwrap();
        assert!(launched < launching);
        assert!(text.contains("\"AnnouncedAt\": 99"));
        let SurvivorFileState::Valid(survivor_file) = parse(text.as_bytes()) else {
            panic!("round trip must be valid");
        };
        assert_eq!(survivor_file.records.len(), 2);
    }

    #[test]
    fn untrusted_files_are_invalid() {
        let bad = [
            "not json",
            "[]",
            r#"{"Version": 2, "UProjectPath": "p", "Processes": []}"#,
            r#"{"Version": 1, "UProjectPath": "p", "Processes": {}}"#,
            concat!(
                r#"{"Version": 1, "UProjectPath": "p", "Processes": [{"Kind": "LAUNCHED", "Pid": "#,
                r#"1.0, "CreationTime": 5, "ExecutableName": "a.exe"}]}"#,
            ),
            concat!(
                r#"{"Version": 1, "UProjectPath": "p", "Processes": [{"Kind": "LAUNCHED", "Pid": "#,
                r#"true, "CreationTime": 5, "ExecutableName": "a.exe"}]}"#,
            ),
            concat!(
                r#"{"Version": 1, "UProjectPath": "p", "Processes": [{"Kind": "LAUNCHED", "Pid": "#,
                r#"0, "CreationTime": 5, "ExecutableName": "a.exe"}]}"#,
            ),
            concat!(
                r#"{"Version": 1, "UProjectPath": "p", "Processes": [{"Kind": "LAUNCHED", "Pid": "#,
                r#"1, "CreationTime": 5, "ExecutableName": ""}]}"#,
            ),
            concat!(
                r#"{"Version": 1, "UProjectPath": "p", "Processes": "#,
                r#"[{"Kind": "LAUNCHING", "Pid": "#,
                r#"1,"CreationTime": 5, "ExecutableName": "a.exe"}]}"#,
            ),
            concat!(
                r#"{"Version": 1, "UProjectPath": "p", "Processes": [{"Kind": "OTHER", "Pid": 1, "#,
                r#""CreationTime": 5, "ExecutableName": "a.exe"}]}"#,
            ),
        ];
        for text in bad {
            assert_eq!(parse(text.as_bytes()), SurvivorFileState::Invalid, "{text}");
        }
        assert_eq!(parse(&vec![b' '; 70_000]), SurvivorFileState::Invalid);
    }

    #[test]
    fn a_descendant_that_is_not_an_editor_is_dropped() {
        let text = concat!(
            r#"{"Version": 1, "UProjectPath": "p", "Processes": [{"Kind": "EDITOR_DESCENDANT", "#,
            r#""Pid": 1, "CreationTime": 5, "ExecutableName": "notepad.exe"}]}"#,
        );
        let SurvivorFileState::Valid(survivor_file) = parse(text.as_bytes()) else {
            panic!("must stay valid");
        };
        assert!(survivor_file.records.is_empty());
    }

    #[test]
    fn the_path_appends_a_suffix_to_the_lock_path() {
        assert!(survivors_path(Path::new("a/mcp_proxy.lock"))
            .to_string_lossy()
            .ends_with("mcp_proxy.lock.survivors.json"));
    }

    use crate::platform::PlatformError;

    /// A process table with a fixed set of live processes and children.
    struct FakeProcesses {
        /// Process ids that are alive.
        live: Vec<u32>,

        /// What the descendant lookup returns.
        children: Result<Vec<ProcessIdentity>, ()>,
    }

    impl ProcessQuery for FakeProcesses {
        fn identity(&self, _process_id: u32) -> Result<Option<ProcessIdentity>, PlatformError> {
            Ok(None)
        }
        fn is_alive(&self, process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
            Ok(self.live.contains(&process_identity.process_id))
        }
        fn is_descendant(&self, _process_id: u32, _ancestor: u32) -> Result<bool, PlatformError> {
            Ok(false)
        }
        fn find_live_descendants(
            &self,
            _query: &DescendantQuery<'_>,
        ) -> Result<Vec<ProcessIdentity>, PlatformError> {
            self.children
                .clone()
                .map_err(|()| PlatformError::Undecidable("test"))
        }
        fn find_live_processes(
            &self,
            _name_patterns: &[String],
        ) -> Result<Vec<ProcessIdentity>, PlatformError> {
            Ok(Vec::new())
        }
        fn read_command_line(
            &self,
            _identity: &ProcessIdentity,
        ) -> Result<Option<String>, PlatformError> {
            Ok(None)
        }
        fn terminate(&self, _identity: &ProcessIdentity) -> Result<bool, PlatformError> {
            Ok(false)
        }
    }

    /// An identity for the given process id.
    fn identity(process_id: u32) -> ProcessIdentity {
        ProcessIdentity {
            process_id,
            creation_time: 7,
            executable_name: "x.exe".to_owned(),
        }
    }

    /// A record of the given kind and process id.
    fn survivor_record(survivor_kind: SurvivorKind, process_id: u32) -> SurvivorRecord {
        SurvivorRecord {
            kind: survivor_kind,
            process_id,
            creation_time: 7,
            executable_name: "x.exe".to_owned(),
            announced_at: Some(100),
        }
    }

    /// A process table.
    fn table(live: &[u32], children: Result<Vec<ProcessIdentity>, ()>) -> FakeProcesses {
        FakeProcesses {
            live: live.to_vec(),
            children,
        }
    }

    #[test]
    fn a_launched_record_of_another_bridge_becomes_a_root() {
        let processes = table(&[], Ok(Vec::new()));
        let taken = take_over(
            &processes,
            vec![survivor_record(SurvivorKind::Launched, 5)],
            None,
            1,
        );
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].kind, SurvivorKind::Root);
        assert_eq!(taken[0].process_id, 5);
        assert_eq!(taken[0].announced_at, None);
    }

    #[test]
    fn a_launched_record_of_the_held_process_is_not_taken() {
        let processes = table(&[], Ok(Vec::new()));
        let held = identity(5);
        let taken = take_over(
            &processes,
            vec![survivor_record(SurvivorKind::Launched, 5)],
            Some(&held),
            1,
        );
        assert!(taken.is_empty());
    }

    #[test]
    fn root_and_descendant_records_are_kept() {
        let processes = table(&[], Ok(Vec::new()));
        let records = vec![
            survivor_record(SurvivorKind::Root, 5),
            survivor_record(SurvivorKind::EditorDescendant, 6),
        ];
        assert_eq!(take_over(&processes, records.clone(), None, 1), records);
    }

    #[test]
    fn an_announcement_of_this_bridge_is_dropped() {
        let processes = table(&[1], Ok(Vec::new()));
        let taken = take_over(
            &processes,
            vec![survivor_record(SurvivorKind::Launching, 1)],
            None,
            1,
        );
        assert!(taken.is_empty());
    }

    #[test]
    fn an_announcement_of_a_running_bridge_is_kept() {
        let processes = table(&[9], Ok(vec![identity(40)]));
        let announcement = survivor_record(SurvivorKind::Launching, 9);
        let taken = take_over(&processes, vec![announcement.clone()], None, 1);
        assert_eq!(taken, vec![announcement]);
    }

    #[test]
    fn an_announcement_of_an_ended_bridge_stands_for_what_it_started() {
        let processes = table(&[], Ok(vec![identity(40)]));
        let taken = take_over(
            &processes,
            vec![survivor_record(SurvivorKind::Launching, 9)],
            None,
            1,
        );
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].kind, SurvivorKind::Root);
        assert_eq!(taken[0].process_id, 40);
    }

    #[test]
    fn an_announcement_that_cannot_be_traced_is_kept_for_the_next_look() {
        let processes = table(&[], Err(()));
        let announcement = survivor_record(SurvivorKind::Launching, 9);
        let taken = take_over(&processes, vec![announcement.clone()], None, 1);
        assert_eq!(taken, vec![announcement]);
    }

    #[test]
    fn liveness_follows_the_process_table() {
        let processes = table(&[5], Ok(Vec::new()));
        assert!(is_record_live(
            &processes,
            &survivor_record(SurvivorKind::Root, 5)
        ));
        assert!(!is_record_live(
            &processes,
            &survivor_record(SurvivorKind::Root, 6)
        ));
    }
}
