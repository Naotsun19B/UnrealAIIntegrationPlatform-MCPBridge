//! Closing the crash dialogs a crashed editor leaves behind.
//!
//! Only descendants of an editor this bridge launched are closed. A crash reporter that an
//! attended editor runs as a standing monitor is closed only after the editor it monitors
//! has exited. A reporter outside the process tree (a monitor restarts itself and its
//! first instance exits) is matched to an exited editor this bridge launched through its
//! `-MONITOR=<pid>` argument and its creation time. Anything that cannot be confirmed is
//! left alone: a dialog left open costs a slower relaunch, one closed by mistake cannot
//! be undone.

use std::collections::HashSet;

use crate::log;
use crate::platform::{current_filetime, DescendantQuery, ProcessIdentity, ProcessQuery};

/// Logger name of this module.
const LOGGER: &str = "uaip.lifecycle";

/// The image name pattern of every editor build.
const UNREAL_EDITOR_NAME_PATTERN: &str = "unrealeditor*.exe";

/// Image names of the windows a crash leaves behind.
pub(crate) const DIALOG_NAMES: [&str; 3] = [
    "WerFault.exe",
    "CrashReportClient.exe",
    "CrashReportClientEditor.exe",
];

/// The subset that reports crashes for an editor and may run as a monitor.
pub(crate) const REPORTER_NAMES: [&str; 2] =
    ["CrashReportClient.exe", "CrashReportClientEditor.exe"];

/// The argument prefix by which a crash reporter names the editor it monitors.
const MONITOR_ARGUMENT_PREFIX: &str = "-monitor=";

/// Suffix of an executable file name.
const EXECUTABLE_SUFFIX: &str = ".exe";

/// How many launched editors are remembered at once.
pub(crate) const MAX_MONITORED_EDITOR_RECORDS: usize = 8;

/// How deep below the editor a dialog is looked for.
const DIALOG_SEARCH_DEPTH: usize = 4;

/// The process id after `-MONITOR=` in a command line, when the line names exactly one
/// distinct value. The prefix is matched case-insensitively as a whole whitespace token,
/// and the value must be pure ASCII decimal and positive.
pub(crate) fn parse_monitored_process_id(command_line: &str) -> Option<u32> {
    let mut found: Option<u32> = None;
    for token in command_line.split_whitespace() {
        let Some(prefix) = token.get(..MONITOR_ARGUMENT_PREFIX.len()) else {
            continue;
        };
        if !prefix.eq_ignore_ascii_case(MONITOR_ARGUMENT_PREFIX) {
            continue;
        }
        let digits = &token[MONITOR_ARGUMENT_PREFIX.len()..];
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let value: u32 = digits.parse().ok().filter(|value| *value > 0)?;
        match found {
            Some(existing) if existing != value => return None,
            _ => found = Some(value),
        }
    }
    found
}

/// Whether an image name is a crash reporter.
fn is_reporter(name: &str) -> bool {
    REPORTER_NAMES
        .iter()
        .any(|reporter| reporter.eq_ignore_ascii_case(name))
}

/// The image name patterns a process started by the launched editor is recorded under:
/// any `UnrealEditor*.exe`, plus the configured editor executable itself when
/// `editor_path` names one.
pub(crate) fn editor_descendant_names(editor_path: &str) -> Vec<String> {
    let mut names = vec![UNREAL_EDITOR_NAME_PATTERN.to_owned()];
    let file_name = editor_path.rsplit(['\\', '/']).next().unwrap_or_default();
    if file_name.to_ascii_lowercase().ends_with(EXECUTABLE_SUFFIX) {
        let pattern = crate::platform::current::executable_name_pattern(file_name);
        if !names.contains(&pattern) {
            names.push(pattern);
        }
    }
    names
}

/// Whether an image name matches a pattern with `*` and `?`, ignoring case.
fn is_name_matching(name: &str, pattern: &str) -> bool {
    fn is_matching(name: &[char], pattern: &[char]) -> bool {
        match pattern.split_first() {
            None => name.is_empty(),
            Some(('*', rest)) => (0..=name.len()).any(|skip| is_matching(&name[skip..], rest)),
            Some((&expected, rest)) => match name.split_first() {
                Some((&actual, tail)) => {
                    (expected == '?' || expected == actual) && is_matching(tail, rest)
                }
                None => false,
            },
        }
    }
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    is_matching(&name, &pattern)
}

/// Whether an image name matches any of the patterns.
fn is_matching_any(name: &str, patterns: &[String]) -> bool {
    patterns
        .iter()
        .any(|pattern| is_name_matching(name, pattern))
}

/// An editor this bridge launched, with the last moment its pid was known to be its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditorRecord {
    /// The editor process.
    pub(crate) editor: ProcessIdentity,

    /// A FILETIME at which the editor still held its pid.
    pub(crate) held_until: u64,
}

/// The editors this bridge launched, remembered for cleaning up after a crash.
#[derive(Debug, Default)]
pub(crate) struct LaunchedEditorMemory {
    /// The remembered editors.
    records: Vec<EditorRecord>,
}

impl LaunchedEditorMemory {
    /// An empty memory.
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Remember an editor as holding its pid at `held_until`. A later moment replaces an
    /// earlier one, never the reverse. The records confirmed longest ago are forgotten
    /// beyond the limit.
    pub(crate) fn remember(&mut self, editor: ProcessIdentity, held_until: u64) {
        match self
            .records
            .iter_mut()
            .find(|editor_record| editor_record.editor == editor)
        {
            Some(editor_record) => {
                editor_record.held_until = editor_record.held_until.max(held_until)
            }
            None => self.records.push(EditorRecord { editor, held_until }),
        }
        if self.records.len() > MAX_MONITORED_EDITOR_RECORDS {
            self.records
                .sort_by_key(|editor_record| std::cmp::Reverse(editor_record.held_until));
            self.records.truncate(MAX_MONITORED_EDITOR_RECORDS);
        }
    }

    /// The remembered editors.
    pub(crate) fn records(&self) -> &[EditorRecord] {
        &self.records
    }
}

/// What a sweep did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SweepReport {
    /// Dialogs that were terminated.
    pub(crate) closed: Vec<ProcessIdentity>,

    /// Dialogs left alone because they could not be confirmed as safe to close.
    pub(crate) skipped: usize,
}

/// What a sweep is told about the launch it concerns.
pub(crate) struct SweepTarget<'a> {
    /// The process this bridge holds, if any.
    pub(crate) launched: Option<&'a ProcessIdentity>,

    /// The editor was started outside this bridge, so there is nothing to dismiss.
    pub(crate) is_attached: bool,

    /// Image name patterns of editors (see [`editor_descendant_names`]).
    pub(crate) editor_patterns: &'a [String],
}

/// Closes crash dialogs and remembers the editors it concerns between calls.
#[derive(Debug, Default)]
pub(crate) struct CrashDialogSweeper {
    /// The editors this sweeper remembers.
    memory: LaunchedEditorMemory,

    /// The launched pid whose dialog listing failure was already reported as a warning.
    listing_failure_process_id: Option<u32>,
}

impl CrashDialogSweeper {
    /// A sweeper that remembers nothing yet.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The remembered editors.
    #[cfg(test)]
    pub(crate) fn memory(&self) -> &LaunchedEditorMemory {
        &self.memory
    }

    /// Terminate the crash dialogs shown over the editor this bridge launched, and nothing
    /// else. `reason` only identifies the call site in the log.
    pub(crate) fn sweep<Q: ProcessQuery>(
        &mut self,
        processes: &Q,
        sweep_target: &SweepTarget<'_>,
        reason: &str,
    ) -> SweepReport {
        let mut sweep_report = SweepReport::default();
        if sweep_target.is_attached {
            log::debug(
                LOGGER,
                &format!(
                    "Not dismissing crash dialogs ({reason}): the editor was started outside this \
                    bridge."
                ),
            );
            return sweep_report;
        }
        let Some(launched) = sweep_target.launched else {
            log::debug(
                LOGGER,
                &format!(
                    "Not looking for crash dialogs under a launched editor ({reason}): this \
                    bridge holds no editor process."
                ),
            );
            self.dismiss_respawned_monitor_reporters(
                processes,
                &HashSet::new(),
                reason,
                &mut sweep_report,
            );
            return sweep_report;
        };
        let listed = self.dismiss_descendant_dialogs(
            processes,
            sweep_target,
            launched,
            reason,
            &mut sweep_report,
        );
        self.remember_launched_editors(processes, sweep_target, launched);
        self.dismiss_respawned_monitor_reporters(processes, &listed, reason, &mut sweep_report);
        sweep_report
    }

    /// Terminate the dialogs below the held process; return the pids that were listed
    /// (decided here, whether closed or kept).
    fn dismiss_descendant_dialogs<Q: ProcessQuery>(
        &mut self,
        processes: &Q,
        sweep_target: &SweepTarget<'_>,
        launched: &ProcessIdentity,
        reason: &str,
        sweep_report: &mut SweepReport,
    ) -> HashSet<u32> {
        let patterns: Vec<String> = DIALOG_NAMES
            .iter()
            .map(|name| crate::platform::current::executable_name_pattern(name))
            .collect();
        let descendant_query = DescendantQuery {
            ancestor_process_id: launched.process_id,
            name_patterns: &patterns,
            ancestor_creation_time: Some(launched.creation_time),
            created_after: Some(launched.creation_time),
            max_depth: DIALOG_SEARCH_DEPTH,
        };
        let Ok(mut dialogs) = processes.find_live_descendants(&descendant_query) else {
            self.report_listing_failure(launched.process_id, reason);
            return HashSet::new();
        };
        if dialogs.is_empty() {
            log::debug(
                LOGGER,
                &format!(
                    "No crash dialog of the editor this bridge launched (pid={}) is open \
                    ({reason}).",
                    launched.process_id
                ),
            );
            return HashSet::new();
        }
        dialogs.sort_by_key(|dialog| dialog.process_id);
        let protected = reporters_of_live_editors(processes, sweep_target, launched, &dialogs);
        for dialog in &dialogs {
            if protected.contains(&dialog.process_id) {
                log::debug(
                    LOGGER,
                    &format!(
                        "Not terminating crash reporter {} (pid={}, {reason}): the editor that \
                        started it is still running, or that could not be ruled out.",
                        dialog.executable_name, dialog.process_id
                    ),
                );
                sweep_report.skipped += 1;
                continue;
            }
            terminate_dialog(processes, dialog, reason, sweep_report);
        }
        dialogs.iter().map(|dialog| dialog.process_id).collect()
    }

    /// Warn once per launched process that its dialogs could not be listed; later failures
    /// go to debug, since the startup wait looks on every poll.
    fn report_listing_failure(&mut self, launched_process_id: u32, reason: &str) {
        if self.listing_failure_process_id == Some(launched_process_id) {
            log::debug(
                LOGGER,
                &format!(
                    "The crash dialogs of the editor this bridge launched \
                    (pid={launched_process_id}) still cannot be listed ({reason})."
                ),
            );
            return;
        }
        self.listing_failure_process_id = Some(launched_process_id);
        log::warning(
            LOGGER,
            &format!(
                "Could not list the processes started by the editor this bridge launched \
                (pid={launched_process_id}), so no crash dialog of it can be dismissed \
                ({reason}). A crash dialog left open keeps the next editor from starting until \
                it is closed by hand."
            ),
        );
    }

    /// Record the editors of the held launch with a moment at which each still held its pid.
    /// The moment is read before anything is observed, so it never lies after the moment the
    /// observation proves. A listing that fails records nothing below the launched process.
    fn remember_launched_editors<Q: ProcessQuery>(
        &mut self,
        processes: &Q,
        sweep_target: &SweepTarget<'_>,
        launched: &ProcessIdentity,
    ) {
        let observed_at = current_filetime();
        if is_matching_any(&launched.executable_name, sweep_target.editor_patterns) {
            self.memory.remember(launched.clone(), observed_at);
        }
        let descendant_query = DescendantQuery {
            ancestor_process_id: launched.process_id,
            name_patterns: sweep_target.editor_patterns,
            ancestor_creation_time: Some(launched.creation_time),
            created_after: None,
            max_depth: DIALOG_SEARCH_DEPTH,
        };
        if let Ok(editors) = processes.find_live_descendants(&descendant_query) {
            for editor in editors {
                self.memory.remember(editor, observed_at);
            }
        }
    }

    /// Terminate the crash reporters whose `-MONITOR=` argument names an exited editor this
    /// bridge launched, when the reporter was created no earlier than that editor and no
    /// later than the last moment its pid was known to be the editor's.
    fn dismiss_respawned_monitor_reporters<Q: ProcessQuery>(
        &self,
        processes: &Q,
        listed: &HashSet<u32>,
        reason: &str,
        sweep_report: &mut SweepReport,
    ) {
        // An editor that is running, or whose liveness cannot be read, keeps its reporters.
        let exited: Vec<&EditorRecord> = self
            .memory
            .records()
            .iter()
            .filter(|editor_record| matches!(processes.is_alive(&editor_record.editor), Ok(false)))
            .collect();
        if exited.is_empty() {
            return;
        }
        let patterns: Vec<String> = REPORTER_NAMES
            .iter()
            .map(|name| crate::platform::current::executable_name_pattern(name))
            .collect();
        let Ok(mut reporters) = processes.find_live_processes(&patterns) else {
            log::debug(
                LOGGER,
                &format!(
                    "Could not list the crash reporters, so none is matched to an exited editor \
                    by -MONITOR= ({reason})."
                ),
            );
            return;
        };
        reporters.sort_by_key(|reporter| reporter.process_id);
        for reporter in &reporters {
            if listed.contains(&reporter.process_id) {
                continue;
            }
            if monitored_exited_editor(processes, reporter, &exited).is_none() {
                continue;
            }
            terminate_dialog(processes, reporter, reason, sweep_report);
        }
    }
}

/// The exited editor whose pid the reporter's `-MONITOR=` argument names. Only the editors
/// the reporter could belong to by its creation time are considered, and the command line
/// is read only when there is one.
fn monitored_exited_editor<'a, Q: ProcessQuery>(
    processes: &Q,
    reporter: &ProcessIdentity,
    exited: &[&'a EditorRecord],
) -> Option<&'a EditorRecord> {
    let candidates: Vec<&EditorRecord> = exited
        .iter()
        .copied()
        .filter(|editor_record| {
            editor_record.editor.creation_time <= reporter.creation_time
                && reporter.creation_time <= editor_record.held_until
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let command_line = match processes.read_command_line(reporter) {
        Ok(Some(command_line)) => command_line,
        _ => {
            log::debug(
                LOGGER,
                &format!(
                    "Not terminating crash reporter {} (pid={}): its command line cannot be read.",
                    reporter.executable_name, reporter.process_id
                ),
            );
            return None;
        }
    };
    let Some(monitored_process_id) = parse_monitored_process_id(&command_line) else {
        log::debug(
            LOGGER,
            &format!(
                "Not terminating crash reporter {} (pid={}): its command line names no monitored \
                process.",
                reporter.executable_name, reporter.process_id
            ),
        );
        return None;
    };
    candidates
        .into_iter()
        .find(|editor_record| editor_record.editor.process_id == monitored_process_id)
}

/// The pids of the listed reporters that must not be closed because their editor may be
/// alive. Every listed reporter is kept while an editor-named process of the launch runs
/// (the launched process itself, or a descendant of it); whatever cannot be decided is kept.
/// WerFault is never returned: it is not a monitor, and the editor it belongs to being alive
/// is the very situation the dismissal exists for.
fn reporters_of_live_editors<Q: ProcessQuery>(
    processes: &Q,
    sweep_target: &SweepTarget<'_>,
    launched: &ProcessIdentity,
    dialogs: &[ProcessIdentity],
) -> HashSet<u32> {
    let reporter_process_ids: HashSet<u32> = dialogs
        .iter()
        .filter(|dialog| is_reporter(&dialog.executable_name))
        .map(|dialog| dialog.process_id)
        .collect();
    if reporter_process_ids.is_empty() {
        return reporter_process_ids;
    }
    let descendant_query = DescendantQuery {
        ancestor_process_id: launched.process_id,
        name_patterns: sweep_target.editor_patterns,
        ancestor_creation_time: Some(launched.creation_time),
        created_after: None,
        max_depth: DIALOG_SEARCH_DEPTH,
    };
    match processes.find_live_descendants(&descendant_query) {
        Err(_) => return reporter_process_ids,
        Ok(editors) if !editors.is_empty() => return reporter_process_ids,
        Ok(_) => {}
    }
    if is_matching_any(&launched.executable_name, sweep_target.editor_patterns)
        && !matches!(processes.is_alive(launched), Ok(false))
    {
        return reporter_process_ids;
    }
    HashSet::new()
}

/// Terminate one dialog by pid if it is still the process that was listed.
fn terminate_dialog<Q: ProcessQuery>(
    processes: &Q,
    dialog: &ProcessIdentity,
    reason: &str,
    sweep_report: &mut SweepReport,
) {
    // Re-check right before terminating: the pid may have been reused meanwhile.
    if !matches!(processes.is_alive(dialog), Ok(true)) {
        log::debug(
            LOGGER,
            &format!(
                "Not terminating crash dialog {} (pid={}, {reason}): it is no longer the running \
                process that was listed, or it cannot be read.",
                dialog.executable_name, dialog.process_id
            ),
        );
        sweep_report.skipped += 1;
        return;
    }
    match processes.terminate(dialog) {
        Ok(true) => {
            log::info(
                LOGGER,
                &format!(
                    "Terminated crash dialog process {} (pid={}, {reason}).",
                    dialog.executable_name, dialog.process_id
                ),
            );
            sweep_report.closed.push(dialog.clone());
        }
        Ok(false) => {
            log::warning(
                LOGGER,
                &format!(
                    "Could not terminate crash dialog {} (pid={}, {reason}).",
                    dialog.executable_name, dialog.process_id
                ),
            );
            sweep_report.skipped += 1;
        }
        Err(error) => {
            log::warning(
                LOGGER,
                &format!(
                    "Could not terminate crash dialog {} (pid={}, {reason}): {error}",
                    dialog.executable_name, dialog.process_id
                ),
            );
            sweep_report.skipped += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::PlatformError;
    use std::cell::{Cell, RefCell};

    /// An identity whose creation time follows its process id.
    fn identity(process_id: u32, name: &str) -> ProcessIdentity {
        ProcessIdentity {
            process_id,
            creation_time: u64::from(process_id) * 10,
            executable_name: name.to_owned(),
        }
    }

    /// A process table that records what is terminated.
    #[derive(Default)]
    struct FakeProcesses {
        /// Dialogs below the launched process.
        dialogs: Vec<ProcessIdentity>,

        /// Editors below the launched process.
        editors: Vec<ProcessIdentity>,

        /// Every reporter in the process list.
        reporters: Vec<ProcessIdentity>,

        /// Process ids that are alive.
        alive: Vec<u32>,

        /// Command lines by process id.
        command_lines: Vec<(u32, String)>,

        /// Whether the dialog listing fails.
        is_dialog_listing_failing: bool,

        /// How many dialog listings were made.
        dialog_listings: Cell<usize>,

        /// Process ids that were terminated.
        terminated: RefCell<Vec<u32>>,
    }

    impl ProcessQuery for FakeProcesses {
        fn identity(&self, _process_id: u32) -> Result<Option<ProcessIdentity>, PlatformError> {
            Ok(None)
        }
        fn is_alive(&self, process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
            Ok(self.alive.contains(&process_identity.process_id))
        }
        fn is_descendant(
            &self,
            _process_id: u32,
            _ancestor_pid: u32,
        ) -> Result<bool, PlatformError> {
            Ok(true)
        }
        fn find_live_descendants(
            &self,
            descendant_query: &DescendantQuery<'_>,
        ) -> Result<Vec<ProcessIdentity>, PlatformError> {
            if descendant_query
                .name_patterns
                .iter()
                .any(|name| name == "werfault.exe")
            {
                self.dialog_listings.set(self.dialog_listings.get() + 1);
                if self.is_dialog_listing_failing {
                    return Err(PlatformError::Undecidable("test"));
                }
                Ok(self.dialogs.clone())
            } else {
                Ok(self.editors.clone())
            }
        }
        fn find_live_processes(
            &self,
            _name_patterns: &[String],
        ) -> Result<Vec<ProcessIdentity>, PlatformError> {
            Ok(self.reporters.clone())
        }
        fn read_command_line(
            &self,
            process_identity: &ProcessIdentity,
        ) -> Result<Option<String>, PlatformError> {
            Ok(self
                .command_lines
                .iter()
                .find(|(process_id, _)| *process_id == process_identity.process_id)
                .map(|(_, line)| line.clone()))
        }
        fn terminate(&self, process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
            self.terminated
                .borrow_mut()
                .push(process_identity.process_id);
            Ok(true)
        }
    }

    /// Run one sweep and return the report.
    fn sweep_with(
        crash_dialog_sweeper: &mut CrashDialogSweeper,
        fake_processes: &FakeProcesses,
        launched: Option<&ProcessIdentity>,
        is_attached: bool,
    ) -> SweepReport {
        let patterns = editor_descendant_names("C:\\UE\\Engine\\Binaries\\Win64\\UnrealEditor.exe");
        crash_dialog_sweeper.sweep(
            fake_processes,
            &SweepTarget {
                launched,
                is_attached,
                editor_patterns: &patterns,
            },
            "test",
        )
    }

    #[test]
    fn the_monitored_process_id_is_read_from_a_whole_token() {
        assert_eq!(
            parse_monitored_process_id("crc.exe -MONITOR=123 -x"),
            Some(123)
        );
        assert_eq!(
            parse_monitored_process_id("crc.exe -monitor=123"),
            Some(123)
        );
        assert_eq!(
            parse_monitored_process_id("crc.exe -monitor=123 -Monitor=123"),
            Some(123)
        );
    }

    #[test]
    fn ambiguous_or_malformed_values_give_nothing() {
        assert_eq!(
            parse_monitored_process_id("crc.exe -MONITOR=1 -MONITOR=2"),
            None
        );
        assert_eq!(parse_monitored_process_id("crc.exe -MONITOR=0"), None);
        assert_eq!(parse_monitored_process_id("crc.exe -MONITOR="), None);
        assert_eq!(parse_monitored_process_id("crc.exe -MONITOR=12x"), None);
        assert_eq!(
            parse_monitored_process_id("crc.exe -MONITOR=\u{ff11}\u{ff12}"),
            None
        );
        assert_eq!(parse_monitored_process_id("crc.exe x-MONITOR=5"), None);
        assert_eq!(parse_monitored_process_id("crc.exe"), None);
        assert_eq!(
            parse_monitored_process_id("crc.exe -MONITOR=99999999999"),
            None
        );
    }

    #[test]
    fn the_memory_keeps_at_most_eight_editors_confirmed_most_recently() {
        let mut launched_editor_memory = LaunchedEditorMemory::new();
        for process_id in 1..=12u32 {
            launched_editor_memory.remember(
                identity(process_id, "unrealeditor.exe"),
                u64::from(process_id),
            );
        }
        assert_eq!(
            launched_editor_memory.records().len(),
            MAX_MONITORED_EDITOR_RECORDS
        );
        assert!(launched_editor_memory
            .records()
            .iter()
            .all(|editor_record| editor_record.editor.process_id > 4));
    }

    #[test]
    fn a_later_moment_replaces_an_earlier_one_but_not_the_reverse() {
        let mut launched_editor_memory = LaunchedEditorMemory::new();
        let editor = identity(1, "unrealeditor.exe");
        launched_editor_memory.remember(editor.clone(), 50);
        launched_editor_memory.remember(editor.clone(), 20);
        assert_eq!(launched_editor_memory.records()[0].held_until, 50);
        launched_editor_memory.remember(editor, 70);
        assert_eq!(launched_editor_memory.records()[0].held_until, 70);
    }

    #[test]
    fn editor_names_include_the_configured_executable() {
        let names =
            editor_descendant_names("C:\\UE\\Engine\\Binaries\\Win64\\UnrealEditor-Cmd.exe");
        assert!(is_matching_any("UnrealEditor-Win64-DebugGame.exe", &names));
        assert!(is_matching_any("unrealeditor-cmd.exe", &names));
        assert_eq!(editor_descendant_names("run.bat").len(), 1);
    }

    #[test]
    fn a_plain_error_dialog_is_closed() {
        let launched = identity(100, "unrealeditor.exe");
        let processes = FakeProcesses {
            dialogs: vec![identity(200, "werfault.exe")],
            alive: vec![200],
            ..FakeProcesses::default()
        };
        let sweep_report = sweep_with(
            &mut CrashDialogSweeper::new(),
            &processes,
            Some(&launched),
            false,
        );
        assert_eq!(sweep_report.closed.len(), 1);
        assert_eq!(*processes.terminated.borrow(), vec![200]);
    }

    #[test]
    fn nothing_is_swept_for_an_attached_editor() {
        let launched = identity(100, "unrealeditor.exe");
        let processes = FakeProcesses {
            dialogs: vec![identity(200, "werfault.exe")],
            alive: vec![200],
            ..FakeProcesses::default()
        };
        let sweep_report = sweep_with(
            &mut CrashDialogSweeper::new(),
            &processes,
            Some(&launched),
            true,
        );
        assert!(sweep_report.closed.is_empty());
        assert_eq!(processes.dialog_listings.get(), 0);
    }

    #[test]
    fn the_reporter_of_a_running_launched_editor_is_left_alone() {
        let launched = identity(100, "unrealeditor.exe");
        let processes = FakeProcesses {
            dialogs: vec![identity(200, "crashreportclient.exe")],
            alive: vec![200, 100],
            ..FakeProcesses::default()
        };
        let sweep_report = sweep_with(
            &mut CrashDialogSweeper::new(),
            &processes,
            Some(&launched),
            false,
        );
        assert!(sweep_report.closed.is_empty());
        assert_eq!(sweep_report.skipped, 1);
    }

    #[test]
    fn every_reporter_is_kept_while_an_editor_below_the_launched_process_runs() {
        // The launched process is a wrapper, not an editor.
        let launched = identity(100, "cmd.exe");
        let processes = FakeProcesses {
            dialogs: vec![
                identity(200, "crashreportclient.exe"),
                identity(201, "crashreportclienteditor.exe"),
                identity(202, "werfault.exe"),
            ],
            editors: vec![identity(150, "unrealeditor.exe")],
            alive: vec![200, 201, 202, 150],
            ..FakeProcesses::default()
        };
        let sweep_report = sweep_with(
            &mut CrashDialogSweeper::new(),
            &processes,
            Some(&launched),
            false,
        );
        assert_eq!(*processes.terminated.borrow(), vec![202]);
        assert_eq!(sweep_report.skipped, 2);
    }

    #[test]
    fn the_reporter_is_closed_once_no_editor_of_the_launch_runs() {
        let launched = identity(100, "cmd.exe");
        let processes = FakeProcesses {
            dialogs: vec![identity(200, "crashreportclient.exe")],
            alive: vec![200],
            ..FakeProcesses::default()
        };
        let sweep_report = sweep_with(
            &mut CrashDialogSweeper::new(),
            &processes,
            Some(&launched),
            false,
        );
        assert_eq!(sweep_report.closed.len(), 1);
    }

    #[test]
    fn a_dialog_that_vanished_before_the_recheck_is_not_terminated() {
        let launched = identity(100, "unrealeditor.exe");
        let processes = FakeProcesses {
            dialogs: vec![identity(200, "werfault.exe")],
            ..FakeProcesses::default()
        };
        let sweep_report = sweep_with(
            &mut CrashDialogSweeper::new(),
            &processes,
            Some(&launched),
            false,
        );
        assert!(sweep_report.closed.is_empty());
        assert!(processes.terminated.borrow().is_empty());
    }

    #[test]
    fn a_listing_failure_is_reported_once_per_launched_process_id() {
        let first = identity(100, "unrealeditor.exe");
        let second = identity(101, "unrealeditor.exe");
        let processes = FakeProcesses {
            is_dialog_listing_failing: true,
            ..FakeProcesses::default()
        };
        let mut crash_dialog_sweeper = CrashDialogSweeper::new();
        sweep_with(&mut crash_dialog_sweeper, &processes, Some(&first), false);
        assert_eq!(crash_dialog_sweeper.listing_failure_process_id, Some(100));
        sweep_with(&mut crash_dialog_sweeper, &processes, Some(&first), false);
        assert_eq!(crash_dialog_sweeper.listing_failure_process_id, Some(100));
        sweep_with(&mut crash_dialog_sweeper, &processes, Some(&second), false);
        assert_eq!(crash_dialog_sweeper.listing_failure_process_id, Some(101));
    }

    #[test]
    fn an_editor_named_launched_process_is_remembered_and_a_wrapper_is_not() {
        let processes = FakeProcesses {
            alive: vec![100],
            ..FakeProcesses::default()
        };
        let mut crash_dialog_sweeper = CrashDialogSweeper::new();
        sweep_with(
            &mut crash_dialog_sweeper,
            &processes,
            Some(&identity(100, "unrealeditor.exe")),
            false,
        );
        assert_eq!(crash_dialog_sweeper.memory().records().len(), 1);
        assert_eq!(
            crash_dialog_sweeper.memory().records()[0].editor.process_id,
            100
        );

        let mut other = CrashDialogSweeper::new();
        sweep_with(
            &mut other,
            &processes,
            Some(&identity(300, "cmd.exe")),
            false,
        );
        assert!(other.memory().records().is_empty());
    }

    /// A sweeper that remembers the editor.
    fn sweeper_remembering(editor: &ProcessIdentity, held_until: u64) -> CrashDialogSweeper {
        let mut crash_dialog_sweeper = CrashDialogSweeper::new();
        crash_dialog_sweeper
            .memory
            .remember(editor.clone(), held_until);
        crash_dialog_sweeper
    }

    #[test]
    fn a_reporter_outside_the_tree_of_an_exited_editor_is_closed() {
        let editor = identity(100, "unrealeditor.exe");
        let processes = FakeProcesses {
            reporters: vec![identity(200, "crashreportclient.exe")],
            alive: vec![200],
            command_lines: vec![(200, "crc.exe -MONITOR=100".to_owned())],
            ..FakeProcesses::default()
        };
        let mut crash_dialog_sweeper = sweeper_remembering(&editor, 5000);
        let sweep_report = sweep_with(&mut crash_dialog_sweeper, &processes, None, false);
        assert_eq!(*processes.terminated.borrow(), vec![200]);
        assert_eq!(sweep_report.closed.len(), 1);
    }

    #[test]
    fn a_reporter_outside_the_tree_of_a_running_editor_is_left_alone() {
        let editor = identity(100, "unrealeditor.exe");
        let processes = FakeProcesses {
            reporters: vec![identity(200, "crashreportclient.exe")],
            alive: vec![200, 100],
            command_lines: vec![(200, "crc.exe -MONITOR=100".to_owned())],
            ..FakeProcesses::default()
        };
        let mut crash_dialog_sweeper = sweeper_remembering(&editor, 5000);
        sweep_with(&mut crash_dialog_sweeper, &processes, None, false);
        assert!(processes.terminated.borrow().is_empty());
    }

    #[test]
    fn a_reporter_created_outside_the_editors_span_is_left_alone() {
        let editor = identity(100, "unrealeditor.exe");
        for creation_time in [500u64, 6000] {
            let mut reporter = identity(200, "crashreportclient.exe");
            reporter.creation_time = creation_time;
            let processes = FakeProcesses {
                reporters: vec![reporter],
                alive: vec![200],
                command_lines: vec![(200, "crc.exe -MONITOR=100".to_owned())],
                ..FakeProcesses::default()
            };
            let mut crash_dialog_sweeper = sweeper_remembering(&editor, 5000);
            sweep_with(&mut crash_dialog_sweeper, &processes, None, false);
            assert!(processes.terminated.borrow().is_empty());
        }
    }

    #[test]
    fn a_reporter_naming_another_process_or_no_command_line_is_left_alone() {
        let editor = identity(100, "unrealeditor.exe");
        let processes = FakeProcesses {
            reporters: vec![
                identity(200, "crashreportclient.exe"),
                identity(201, "crashreportclient.exe"),
            ],
            alive: vec![200, 201],
            command_lines: vec![(200, "crc.exe -MONITOR=999".to_owned())],
            ..FakeProcesses::default()
        };
        let mut crash_dialog_sweeper = sweeper_remembering(&editor, 5000);
        sweep_with(&mut crash_dialog_sweeper, &processes, None, false);
        assert!(processes.terminated.borrow().is_empty());
    }

    #[test]
    fn a_reporter_already_decided_as_a_descendant_is_not_decided_again() {
        let launched = identity(100, "unrealeditor.exe");
        let reporter = identity(200, "crashreportclient.exe");
        let processes = FakeProcesses {
            dialogs: vec![reporter.clone()],
            reporters: vec![reporter],
            // The launched editor still runs, so the reporter is its monitor.
            alive: vec![200, 100],
            command_lines: vec![(200, "crc.exe -MONITOR=50".to_owned())],
            ..FakeProcesses::default()
        };
        let mut crash_dialog_sweeper = sweeper_remembering(&identity(50, "unrealeditor.exe"), 9000);
        sweep_with(
            &mut crash_dialog_sweeper,
            &processes,
            Some(&launched),
            false,
        );
        assert!(processes.terminated.borrow().is_empty());
    }
}
