//! Shared helpers of the command line tests: a sandbox folder that holds a fake project, a fake
//! UAIP plugin and a copy of the built executable, and helpers that run the executable or start
//! processes that look like a running bridge.
//!
//! Nothing here touches the real user folders: every path is below the sandbox, and the
//! executable is run with a home folder inside the sandbox. The processes that are started are
//! copies of `cmd.exe` that wait for input; they are stopped when their handle is dropped.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

/// The file name of the bridge executable inside a deployment.
pub(crate) const BRIDGE_EXECUTABLE_NAME: &str = "uaip-mcp-bridge.exe";

/// The files the zip holds next to the executable whose names a 1.x release also used.
pub(crate) const PACKAGED_FILE_NAMES: [&str; 3] =
    ["compatibility.json", "config.json.example", "LICENSE"];

/// The descriptor file that marks a UAIP plugin folder.
const PLUGIN_DESCRIPTOR_NAME: &str = "UnrealAIIntegrationPlatform.uplugin";

/// The environment variables that tell the executable where the user's folders are.
const HOME_VARIABLES: [&str; 3] = ["USERPROFILE", "HOME", "LOCALAPPDATA"];

/// How long a started holder process is given to appear in the process list.
const HOLDER_START_DELAY: Duration = Duration::from_millis(400);

/// Counts the sandboxes of this test process, so that two tests never share a folder.
static NEXT_SANDBOX_NUMBER: AtomicU32 = AtomicU32::new(0);

/// What a run of the command line printed and how it ended.
pub(crate) struct CliRun {
    /// The exit code of the process.
    pub(crate) code: i32,

    /// Standard output followed by standard error.
    pub(crate) output: String,
}

/// A folder that holds everything of one test and is deleted when the test ends.
pub(crate) struct Sandbox {
    /// The root folder of the sandbox.
    root: PathBuf,
}

impl Sandbox {
    /// Create an empty sandbox below the system temporary folder.
    pub(crate) fn new(label: &str) -> Self {
        let sandbox_number = NEXT_SANDBOX_NUMBER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "uaip-cli-{label}-{}-{sandbox_number}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("the sandbox folder can be created");
        Self { root }
    }

    /// The root of the sandbox.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// A path below the root. Nothing is created.
    pub(crate) fn path(&self, relative_path: &str) -> PathBuf {
        self.root.join(relative_path)
    }

    /// Write a file below the root, creating the folders above it.
    pub(crate) fn write(&self, relative_path: &str, text: &str) -> PathBuf {
        let file_path = self.path(relative_path);
        fs::create_dir_all(file_path.parent().expect("a sandbox file has a parent"))
            .expect("the folders of the file can be created");
        fs::write(&file_path, text).expect("the file can be written");
        file_path
    }

    /// Write a UAIP plugin descriptor in a folder below the root and return the folder.
    pub(crate) fn write_plugin(&self, relative_folder: &str) -> PathBuf {
        let descriptor = format!("{relative_folder}/{PLUGIN_DESCRIPTOR_NAME}");
        self.write(&descriptor, "{\"FileVersion\": 3}");
        self.path(relative_folder)
    }

    /// Copy the built bridge executable to a folder below the root, the way an unpacked zip
    /// would hold it, and return the copy. The built executable itself is never run from here.
    pub(crate) fn stage_executable(&self, relative_folder: &str) -> PathBuf {
        let staged_path = self.path(relative_folder).join(BRIDGE_EXECUTABLE_NAME);
        fs::create_dir_all(staged_path.parent().expect("a staged file has a parent"))
            .expect("the staging folder can be created");
        fs::copy(env!("CARGO_BIN_EXE_uaip-mcp-bridge"), &staged_path)
            .expect("the built executable can be copied");
        // The other files of the zip that share their name with a file of a 1.x release.
        for packaged_name in PACKAGED_FILE_NAMES {
            self.write(
                &format!("{relative_folder}/{packaged_name}"),
                "from the new package",
            );
        }
        staged_path
    }

    /// Run an executable with the sandbox as the user's home and no input.
    pub(crate) fn run(
        &self,
        executable: &Path,
        arguments: &[&str],
        working_directory: &Path,
    ) -> CliRun {
        let home_directory = self.path("home");
        fs::create_dir_all(&home_directory).expect("the fake home folder can be created");
        let mut command = Command::new(executable);
        command
            .args(arguments)
            .current_dir(working_directory)
            .stdin(Stdio::null());
        for variable in HOME_VARIABLES {
            command.env(variable, &home_directory);
        }
        let output = command.output().expect("the executable can be started");
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        CliRun {
            code: output
                .status
                .code()
                .expect("the process ended with an exit code"),
            output: text,
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // A leftover folder in the temporary directory is harmless, so a failed delete is not
        // worth failing the test for.
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A process that looks like a running bridge to the in-use check. It is a copy of `cmd.exe`
/// placed at the wanted image path, waiting for input that never comes.
pub(crate) struct HeldProcess {
    /// The started process.
    child: Child,

    /// The input pipe, kept open so that the process keeps waiting.
    _input: ChildStdin,
}

impl HeldProcess {
    /// Start a waiting process whose image is `image_path`. `note` is part of its command line.
    pub(crate) fn start(image_path: &Path, note: &str) -> Self {
        let system_root = std::env::var_os("SystemRoot").expect("SystemRoot is set on Windows");
        let command_interpreter = Path::new(&system_root).join("System32").join("cmd.exe");
        fs::create_dir_all(image_path.parent().expect("an image has a parent"))
            .expect("the folder of the image can be created");
        fs::copy(&command_interpreter, image_path).expect("cmd.exe can be copied");

        let mut child = Command::new(image_path)
            .args(["/q", "/k", &format!("rem {note}")])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the holder process can be started");
        let input = child.stdin.take().expect("the input pipe was requested");
        thread::sleep(HOLDER_START_DELAY);
        Self {
            child,
            _input: input,
        }
    }

    /// The process id.
    pub(crate) fn process_id(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for HeldProcess {
    fn drop(&mut self) {
        // The process may have ended on its own; there is nothing to report either way.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A fake project with the UAIP plugin in its `Plugins` folder, and the staged executable.
pub(crate) struct Scenario {
    /// The sandbox that holds everything.
    pub(crate) sandbox: Sandbox,

    /// The `.uproject` of the project.
    pub(crate) project_file: PathBuf,

    /// The folder `install` deploys to when `--dest` is not given.
    pub(crate) default_destination: PathBuf,

    /// The staged executable, which is the one `install` runs from.
    pub(crate) executable: PathBuf,
}

impl Scenario {
    /// Build the project, the plugin and the staged executable.
    pub(crate) fn new(label: &str) -> Self {
        let sandbox = Sandbox::new(label);
        let project_file = sandbox.write("Game/Game.uproject", "{\"FileVersion\": 3}");
        sandbox.write_plugin("Game/Plugins/UnrealAIIntegrationPlatform");
        let default_destination = sandbox.path("Game/Plugins/UAIPMCPBridge");
        let executable = sandbox.stage_executable("package");
        Self {
            sandbox,
            project_file,
            default_destination,
            executable,
        }
    }

    /// Run a command of the staged executable for this project, from the sandbox root.
    pub(crate) fn run_command(&self, command: &str, extra_arguments: &[&str]) -> CliRun {
        let project_text = self.project_file.to_string_lossy().into_owned();
        let mut arguments = vec![command, "--project", &project_text];
        arguments.extend_from_slice(extra_arguments);
        self.sandbox
            .run(&self.executable, &arguments, self.sandbox.root())
    }

    /// Write a file of a 1.x deployment into the default destination.
    pub(crate) fn write_legacy_file(&self, relative_path: &str, text: &str) -> PathBuf {
        self.sandbox
            .write(&format!("Game/Plugins/UAIPMCPBridge/{relative_path}"), text)
    }
}
