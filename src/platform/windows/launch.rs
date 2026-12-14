//! Starting the editor and other programs.
//!
//! An `.exe` editor is started directly. A `.bat` or `.cmd` editor goes through the
//! command interpreter, which reinterprets many characters, so that launch takes three
//! steps: arguments holding a command interpreter metacharacter are refused, the script
//! that was held open since startup is compared with the file about to run, and every
//! element of the command line is wrapped in double quotes.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

use super::process::{read_process_snapshot, times_of_open_process};
use crate::platform::{
    EditorLaunchRequest, LaunchRefusal, LaunchRefusalKind, LaunchScriptHold, LaunchedProcess,
    PlatformError, ProcessIdentity, ProcessLauncher,
};

/// Characters the command interpreter reinterprets: variable expansion (`%`, and `!` with
/// delayed expansion), escaping (`^`), chaining and redirection (`& | < >`), the quote
/// itself, grouping (`( )`) and line breaks. No quoting makes them safe.
const CMD_METACHARACTERS: &str = "%!^&|<>\"()\r\n";

/// How the characters above are named in a refusal message.
const CMD_METACHARACTERS_DESCRIPTION: &str = "% ! ^ & | < > \" ( ) and line breaks";

/// Characters Windows strips from the end of a file name before running it, so
/// `Editor.bat.` runs `Editor.bat`.
const IGNORED_TRAILING_CHARACTERS: [char; 2] = ['.', ' '];

/// The largest script the bridge keeps a copy of to compare against. A larger file is not
/// held, so it is not run.
const MAX_HELD_SCRIPT_BYTES: u64 = 16 * 1024 * 1024;

/// How often a wait for a process to exit checks it.
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Image name recorded for a process started through a script, which is the command
/// interpreter's.
const SCRIPT_INTERPRETER_NAME: &str = "cmd.exe";

/// File extension, in lower case, of a program that is started directly.
const EXECUTABLE_EXTENSION: &str = ".exe";

/// Character that makes a project path unsafe: the editor could read it as part of a
/// `-Key=value` launch argument.
const ARGUMENT_ASSIGNMENT_CHARACTER: char = '=';

/// Characters that make an argument need quotes: white space and the quote itself.
const ARGUMENT_QUOTING_CHARACTERS: [char; 5] = [' ', '\t', '\n', '\u{b}', '"'];

/// Position of the project path among the launch arguments; it is always the first.
const PROJECT_PATH_ARGUMENT_INDEX: usize = 0;

/// Position the start of a file is read from.
const START_OF_FILE: SeekFrom = SeekFrom::Start(0);

/// A launch refusal of the given kind carrying the given message.
fn refusal(refusal_kind: LaunchRefusalKind, message: String) -> LaunchRefusal {
    LaunchRefusal {
        kind: refusal_kind,
        message,
    }
}

/// The file name of a script without its directory, or an empty string when it has none.
fn script_display_name(script_path: &Path) -> String {
    script_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Refusal message for a script the bridge does not hold open.
fn describe_unheld_script(script_path: &Path) -> String {
    format!(
        "editor_path ({}) is not an .exe, and the bridge could not keep it open for reading \
         since it started (another program may have it open for writing, or it could not be \
         read), so it was not run. Check the file and close any program writing to it, then \
         restart the bridge (reconnect the MCP client).",
        script_display_name(script_path)
    )
}

/// Refusal message for a script that differs from the one the bridge held.
fn describe_changed_script(script_path: &Path) -> String {
    format!(
        "editor_path ({}) changed on disk after the bridge started, so it was not run. Check \
         the file, then restart the bridge (reconnect the MCP client).",
        script_display_name(script_path)
    )
}

/// A launch script kept open with read-only sharing, together with its content when it was
/// opened. While the handle stays open no other program can write to or delete the file.
pub(crate) struct HeldScript {
    /// The resolved path the script was opened by.
    path: PathBuf,
    /// The open handle, until the hold is closed.
    file: Option<File>,
    /// The script's content when it was opened, which the launch compares against.
    startup_content: Vec<u8>,
}

impl HeldScript {
    /// Read the whole script through its open handle, refusing one above the size limit.
    fn read_content(script_file: &mut File) -> std::io::Result<Vec<u8>> {
        if script_file.metadata()?.len() > MAX_HELD_SCRIPT_BYTES {
            return Err(std::io::Error::other("the script is too large to hold"));
        }

        script_file.seek(START_OF_FILE)?;
        let mut content = Vec::new();
        script_file.read_to_end(&mut content)?;
        Ok(content)
    }
}

impl LaunchScriptHold for HeldScript {
    fn close(&mut self) {
        self.file = None;
    }
}

/// Whether two paths name the same file as Windows compares them: ignoring case.
fn is_same_path(first: &Path, second: &Path) -> bool {
    first.to_string_lossy().to_lowercase() == second.to_string_lossy().to_lowercase()
}

/// Whether the editor is started directly. Both the configured string, with the
/// characters Windows strips from the end of a name removed, and the resolved path must
/// end in `.exe`; a link or a trailing dot could otherwise make a script look like an
/// executable.
fn is_executable_launch(configured_editor_path: &str, editor_path: &Path) -> bool {
    let configured = configured_editor_path
        .trim_end_matches(IGNORED_TRAILING_CHARACTERS)
        .to_lowercase();
    let resolved = editor_path.to_string_lossy().to_lowercase();
    configured.ends_with(EXECUTABLE_EXTENSION) && resolved.ends_with(EXECUTABLE_EXTENSION)
}

/// Wrap one command line element in double quotes. An element holding a double quote is
/// refused, since it would end the quoting early.
fn quote_whole_element(element: &str) -> Option<String> {
    if element.contains('"') {
        return None;
    }
    Some(format!("\"{element}\""))
}

/// Quote one argument the way the C runtime reads a command line back: only when it needs
/// it, with quotes and the backslashes before them escaped.
fn quote_argument(argument: &str) -> String {
    let needs_quotes = argument.is_empty() || argument.contains(ARGUMENT_QUOTING_CHARACTERS);
    if !needs_quotes {
        return argument.to_string();
    }
    let mut quoted = String::from("\"");
    let mut pending_backslashes = 0usize;
    for character in argument.chars() {
        match character {
            '\\' => pending_backslashes += 1,
            '"' => {
                quoted.extend(std::iter::repeat_n('\\', pending_backslashes * 2 + 1));
                quoted.push('"');
                pending_backslashes = 0;
            }
            other => {
                quoted.extend(std::iter::repeat_n('\\', pending_backslashes));
                quoted.push(other);
                pending_backslashes = 0;
            }
        }
    }
    quoted.extend(std::iter::repeat_n('\\', pending_backslashes * 2));
    quoted.push('"');
    quoted
}

/// The arguments of an `.exe` launch: the first (the project path) always quoted, the
/// rest quoted only when they need it.
fn build_executable_arguments(launch_arguments: &[String]) -> String {
    launch_arguments
        .iter()
        .enumerate()
        .map(|(index, argument)| {
            if index == PROJECT_PATH_ARGUMENT_INDEX {
                format!("\"{argument}\"")
            } else {
                quote_argument(argument)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The arguments of a script launch: every element quoted whole.
fn build_script_arguments(launch_arguments: &[String]) -> Option<String> {
    let quoted: Option<Vec<String>> = launch_arguments
        .iter()
        .map(|argument| quote_whole_element(argument))
        .collect();
    quoted.map(|elements| elements.join(" "))
}

/// Refuse a launch argument the command interpreter would reinterpret. The message names
/// the argument by position and origin, never by its value.
fn refuse_metacharacters(
    launch_arguments: &[String],
    extra_argument_start: usize,
) -> Result<(), LaunchRefusal> {
    for (index, argument) in launch_arguments.iter().enumerate() {
        if !argument
            .chars()
            .any(|character| CMD_METACHARACTERS.contains(character))
        {
            continue;
        }
        let (origin, refusal_kind) = if index == PROJECT_PATH_ARGUMENT_INDEX {
            (
                "the uproject_path".to_string(),
                LaunchRefusalKind::ProjectPathArgument,
            )
        } else if index >= extra_argument_start {
            (
                format!("editor_extra_args element {}", index - extra_argument_start),
                LaunchRefusalKind::BatchArgument,
            )
        } else {
            (
                "an argument the bridge passes itself".to_string(),
                LaunchRefusalKind::BatchArgument,
            )
        };
        return Err(refusal(
            refusal_kind,
            format!(
                "editor_path is not an .exe, so cmd.exe would reinterpret argument {} ({origin}); \
                 remove the characters {CMD_METACHARACTERS_DESCRIPTION} from it, or point \
                 editor_path at the editor executable",
                index + 1
            ),
        ));
    }
    Ok(())
}

/// Compare the held script with the file about to run.
fn verify_launch_script(
    hold: Option<&HeldScript>,
    editor_path: &Path,
) -> Result<(), LaunchRefusal> {
    let unheld = || {
        refusal(
            LaunchRefusalKind::ScriptUnheld,
            describe_unheld_script(editor_path),
        )
    };
    let changed = || {
        refusal(
            LaunchRefusalKind::ScriptChanged,
            describe_changed_script(editor_path),
        )
    };

    let Some(hold) = hold else {
        return Err(unheld());
    };
    let Some(held_file) = hold.file.as_ref() else {
        return Err(unheld());
    };
    // The path may now lead to another file, for example through a retargeted link.
    let resolved = crate::platform::resolve_path(editor_path).map_err(|_| changed())?;
    if !is_same_path(&hold.path, &resolved) {
        return Err(changed());
    }
    // Read through the held handle itself, which names the file that was opened.
    let mut reader = held_file;
    let mut current = Vec::new();
    reader.seek(START_OF_FILE).map_err(|_| unheld())?;
    reader.read_to_end(&mut current).map_err(|_| unheld())?;
    if current != hold.startup_content {
        return Err(changed());
    }
    Ok(())
}

/// A process started by the bridge.
pub(crate) struct WindowsChild {
    /// The standard library's handle to the process.
    child: Child,
    /// Who the process is: pid, creation time and image name.
    identity: ProcessIdentity,
}

impl WindowsChild {
    /// Wrap a started process and read its identity. A creation time that cannot be read
    /// is recorded as 0.
    fn adopt(started_child: Child, fallback_name: &str) -> Self {
        let process_id = started_child.id();
        let creation_time = times_of_open_process(started_child.as_raw_handle() as HANDLE)
            .map(|times| times.creation_time)
            .unwrap_or(0);
        // Prefer the name the system reports; the started file's name is the fallback. A
        // snapshot that cannot be read falls back too, so its error is dropped here.
        let executable_name = read_process_snapshot()
            .ok()
            .and_then(|entries| {
                entries
                    .into_iter()
                    .find(|entry| entry.process_id == process_id)
            })
            .map(|entry| entry.executable_name)
            .unwrap_or_else(|| fallback_name.to_lowercase());
        WindowsChild {
            child: started_child,
            identity: ProcessIdentity {
                process_id,
                creation_time,
                executable_name,
            },
        }
    }
}

impl LaunchedProcess for WindowsChild {
    fn identity(&self) -> &ProcessIdentity {
        &self.identity
    }

    fn try_exit_code(&mut self) -> Result<Option<u32>, PlatformError> {
        let exit_status = self.child.try_wait()?;
        Ok(exit_status
            .map(|finished_status| finished_status.code().map_or(u32::MAX, |code| code as u32)))
    }

    fn kill(&mut self) -> Result<(), PlatformError> {
        if self.try_exit_code()?.is_some() {
            return Ok(());
        }
        self.child.kill()?;
        Ok(())
    }

    fn wait_timeout(&mut self, timeout: Duration) -> Result<Option<u32>, PlatformError> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(code) = self.try_exit_code()? {
                return Ok(Some(code));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            thread::sleep(WAIT_POLL_INTERVAL);
        }
    }
}

/// Start `program` with a command line tail given verbatim, detached from the bridge's
/// standard streams.
fn spawn_detached(
    program: &Path,
    command_line_tail: &str,
    working_directory: Option<&Path>,
) -> std::io::Result<Child> {
    let mut launch_command = Command::new(program);
    launch_command
        .raw_arg(command_line_tail)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(directory) = working_directory {
        launch_command.current_dir(directory);
    }
    launch_command.spawn()
}

/// The launcher backed by the Windows process APIs.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct WindowsLauncher;

impl ProcessLauncher for WindowsLauncher {
    type Process = WindowsChild;
    type ScriptHold = HeldScript;

    fn should_hold_launch_script(&self, configured_editor_path: &str, editor_path: &Path) -> bool {
        !is_executable_launch(configured_editor_path, editor_path)
    }

    fn hold_launch_script(&self, editor_path: &Path) -> Result<HeldScript, LaunchRefusal> {
        let unheld = || {
            refusal(
                LaunchRefusalKind::ScriptUnheld,
                describe_unheld_script(editor_path),
            )
        };
        // Sharing is read-only, so no other program can write to or delete the file while
        // the handle stays open. std opens it without inheritance.
        let mut script_file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(editor_path)
            .map_err(|_| unheld())?;
        let startup_content = HeldScript::read_content(&mut script_file).map_err(|_| unheld())?;
        Ok(HeldScript {
            path: editor_path.to_path_buf(),
            file: Some(script_file),
            startup_content,
        })
    }

    fn launch_editor(
        &self,
        launch_request: &EditorLaunchRequest,
        script_hold: Option<&HeldScript>,
    ) -> Result<WindowsChild, LaunchRefusal> {
        let mut launch_arguments = launch_request.bridge_arguments.clone();
        launch_arguments.extend(launch_request.extra_arguments.iter().cloned());

        if launch_request
            .uproject_path
            .to_string_lossy()
            .contains(ARGUMENT_ASSIGNMENT_CHARACTER)
        {
            return Err(refusal(
                LaunchRefusalKind::ProjectPathArgument,
                "uproject_path contains '=', which the editor could read as part of a -Key=value \
                 launch argument, so the editor was not launched; use a project path without '=' \
                 (uproject_path can be changed with uaip_reload_config)"
                    .to_string(),
            ));
        }

        let spawn_failure = |io_error: std::io::Error| {
            refusal(
                LaunchRefusalKind::EditorPathInvalid,
                format!("the editor could not be started: {io_error}"),
            )
        };

        if is_executable_launch(
            &launch_request.configured_editor_path,
            &launch_request.editor_path,
        ) {
            let tail = build_executable_arguments(&launch_arguments);
            let started_child =
                spawn_detached(&launch_request.editor_path, &tail, None).map_err(spawn_failure)?;
            let name = script_display_name(&launch_request.editor_path);
            return Ok(WindowsChild::adopt(started_child, &name));
        }

        refuse_metacharacters(&launch_arguments, launch_request.bridge_arguments.len())?;
        verify_launch_script(script_hold, &launch_request.editor_path)?;
        let tail = build_script_arguments(&launch_arguments).ok_or_else(|| {
            refusal(
                LaunchRefusalKind::BatchArgument,
                "a launch argument holds a double quote, so the editor was not launched"
                    .to_string(),
            )
        })?;
        // The hold stays open here and is closed by the caller once the editor has started.
        let started_child =
            spawn_detached(&launch_request.editor_path, &tail, None).map_err(spawn_failure)?;
        Ok(WindowsChild::adopt(started_child, SCRIPT_INTERPRETER_NAME))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Owned strings built from string literals.
    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn only_a_resolved_and_configured_exe_is_launched_directly() {
        assert!(is_executable_launch(
            "C:\\UE\\UnrealEditor.exe",
            Path::new("C:\\UE\\UnrealEditor.exe")
        ));
        assert!(!is_executable_launch(
            "C:\\UE\\Editor.bat",
            Path::new("C:\\UE\\Editor.bat")
        ));
        // A trailing dot is stripped by Windows, and a link can point an .exe name at a script.
        assert!(!is_executable_launch(
            "C:\\UE\\Editor.bat.",
            Path::new("C:\\UE\\Editor.bat")
        ));
        assert!(!is_executable_launch(
            "C:\\UE\\Link.exe",
            Path::new("C:\\UE\\Editor.cmd")
        ));
    }

    #[test]
    fn the_first_executable_argument_is_always_quoted() {
        let arguments = strings(&["C:\\P\\A.uproject", "-uaip-http-port=1", "-ExecCmds=a b"]);
        assert_eq!(
            build_executable_arguments(&arguments),
            "\"C:\\P\\A.uproject\" -uaip-http-port=1 \"-ExecCmds=a b\""
        );
    }

    #[test]
    fn quoting_escapes_quotes_and_trailing_backslashes() {
        assert_eq!(quote_argument("plain"), "plain");
        assert_eq!(quote_argument(""), "\"\"");
        assert_eq!(quote_argument("a b\\"), "\"a b\\\\\"");
        assert_eq!(quote_argument("say \"hi\""), "\"say \\\"hi\\\"\"");
    }

    #[test]
    fn every_script_element_is_quoted_whole() {
        let arguments = strings(&["C:\\P\\A.uproject", "-nopause"]);
        assert_eq!(
            build_script_arguments(&arguments).as_deref(),
            Some("\"C:\\P\\A.uproject\" \"-nopause\"")
        );
        assert_eq!(build_script_arguments(&strings(&["a\"b"])), None);
    }

    #[test]
    fn metacharacters_are_refused_by_origin_without_echoing_the_value() {
        let arguments = strings(&["C:\\P\\A.uproject", "-nopause", "-x=1&calc"]);
        let launch_refusal =
            refuse_metacharacters(&arguments, 2).expect_err("the metacharacter is refused");
        assert_eq!(launch_refusal.kind, LaunchRefusalKind::BatchArgument);
        assert!(launch_refusal.message.contains("argument 3"));
        assert!(launch_refusal
            .message
            .contains("editor_extra_args element 0"));
        assert!(!launch_refusal.message.contains("calc"));

        let project = strings(&["C:\\P\\50%.uproject"]);
        let project_refusal =
            refuse_metacharacters(&project, 1).expect_err("the percent sign is refused");
        assert_eq!(project_refusal.kind, LaunchRefusalKind::ProjectPathArgument);

        assert!(refuse_metacharacters(&strings(&["C:\\P\\A.uproject", "-nopause"]), 2).is_ok());
    }

    #[test]
    fn a_missing_hold_refuses_the_launch() {
        let launch_refusal = verify_launch_script(None, Path::new("C:\\UE\\Editor.bat"))
            .expect_err("a script without a hold is refused");
        assert_eq!(launch_refusal.kind, LaunchRefusalKind::ScriptUnheld);
    }
}
