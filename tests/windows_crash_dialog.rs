//! Windows integration test of the crash dialog sweep against real processes.
//!
//! No editor is started. The "editor" and the "crash reporters" are copies of this test
//! executable under the image names the sweep looks for; they only wait. The product's own
//! platform and sweep modules are compiled into this test crate.

#![cfg(windows)]
#![expect(
    dead_code,
    unused_imports,
    reason = "whole modules are compiled in; these tests use only part of them"
)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[path = "../src/platform/mod.rs"]
mod platform;

/// The logging calls of the sweep, which a test has no use for.
mod log {
    /// Drop a debug record.
    pub(crate) fn debug(_logger: &str, _message: &str) {}

    /// Drop an info record.
    pub(crate) fn info(_logger: &str, _message: &str) {}

    /// Drop a warning record.
    pub(crate) fn warning(_logger: &str, _message: &str) {}
}

/// The product's lifecycle module, reduced to the crash dialog sweep.
mod lifecycle {
    /// The product's crash dialog sweep, compiled into this test crate.
    #[path = "../../src/lifecycle/crash_dialog.rs"]
    pub mod crash_dialog;
}

use lifecycle::crash_dialog::{CrashDialogSweeper, SweepTarget};
use platform::current::{executable_name_pattern, WindowsProcesses};
use platform::{ProcessIdentity, ProcessQuery};

/// Environment variable that tells a helper process which role to play.
const ROLE_VARIABLE: &str = "UAIP_TEST_ROLE";

/// Environment variable that carries the path of the reporter image to the fake editor.
const REPORTER_PATH_VARIABLE: &str = "UAIP_TEST_REPORTER_PATH";

/// Role: wait for a long time without doing anything.
const ROLE_SLEEPER: &str = "sleeper";

/// Role: start the reporter image as a child, say so on standard output, then wait.
const ROLE_FAKE_EDITOR: &str = "fake_editor";

/// What the fake editor prints once its reporter runs.
const READY_LINE: &str = "ready";

/// Image name of the fake editor.
const EDITOR_IMAGE_NAME: &str = "FakeUnrealEditor.exe";

/// Image name of a crash reporter that the sweep closes.
const REPORTER_IMAGE_NAME: &str = "CrashReportClient.exe";

/// How long a helper waits before ending on its own, so a leaked one does not live on.
const HELPER_LIFETIME: Duration = Duration::from_secs(60);

/// How long the test waits for something a helper does.
const WAIT_LIMIT: Duration = Duration::from_secs(20);

/// How long the test sleeps between two checks of a helper.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Arguments that make a copy of this executable run only the helper entry point.
const HELPER_ARGUMENTS: [&str; 3] = ["--exact", "helper_role", "--ignored"];

/// Argument that lets the helper's standard output reach the test that started it.
const NO_CAPTURE_ARGUMENT: &str = "--nocapture";

/// Kills the helper processes when the test ends, whatever way it ends.
struct ChildGuard(
    /// The helper processes to kill.
    Vec<Child>,
);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        for child in &mut self.0 {
            // The child may have exited already; there is nothing more to do for it.
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Not a test of its own: the entry point of the helper processes, which are copies of this
/// executable started with `--ignored`. Without a role it does nothing.
#[test]
#[ignore = "entry point of the helper processes of the other tests"]
fn helper_role() {
    let Ok(role) = std::env::var(ROLE_VARIABLE) else {
        return;
    };
    match role.as_str() {
        ROLE_SLEEPER => std::thread::sleep(HELPER_LIFETIME),
        ROLE_FAKE_EDITOR => {
            let reporter_path =
                std::env::var(REPORTER_PATH_VARIABLE).expect("a reporter image is given");
            // The reporter is left running on purpose: the test kills this process and expects
            // the reporter to outlive it, as a crash reporter outlives a crashed editor.
            #[expect(
                clippy::zombie_processes,
                reason = "the reporter must outlive its parent"
            )]
            let _reporter_child = Command::new(reporter_path)
                .args(HELPER_ARGUMENTS)
                .env(ROLE_VARIABLE, ROLE_SLEEPER)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("the reporter can be started");
            println!("{READY_LINE}");
            std::thread::sleep(HELPER_LIFETIME);
        }
        other => panic!("unknown helper role {other}"),
    }
}

/// A copy of this test executable under `image_name` in `directory`.
fn copy_image(directory: &Path, image_name: &str) -> PathBuf {
    let target = directory.join(image_name);
    std::fs::copy(
        std::env::current_exe().expect("the test executable has a path"),
        &target,
    )
    .expect("the executable can be copied");
    target
}

/// Start a copy of this test executable, under `image`, in the sleeper role.
fn start_sleeper(image: &Path) -> Child {
    Command::new(image)
        .args(HELPER_ARGUMENTS)
        .env(ROLE_VARIABLE, ROLE_SLEEPER)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("a sleeper can be started")
}

/// Wait until the process is gone; false when it still runs after the wait limit.
fn is_gone_within_limit(
    windows_processes: &WindowsProcesses,
    process_identity: &ProcessIdentity,
) -> bool {
    let deadline = Instant::now() + WAIT_LIMIT;
    while Instant::now() < deadline {
        if matches!(windows_processes.is_alive(process_identity), Ok(false)) {
            return true;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    false
}

#[test]
fn a_reporter_of_the_fake_editor_is_closed_and_a_stranger_is_not() {
    let directory = std::env::temp_dir().join(format!("uaip-dialog-it-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("the test folder can be created");
    let editor_image = copy_image(&directory, EDITOR_IMAGE_NAME);
    let reporter_image = copy_image(&directory, REPORTER_IMAGE_NAME);

    // The "editor" starts a reporter below itself, and a reporter of nobody's is started
    // by the test.
    let mut editor_process = Command::new(&editor_image)
        .args(HELPER_ARGUMENTS)
        .arg(NO_CAPTURE_ARGUMENT)
        .env(ROLE_VARIABLE, ROLE_FAKE_EDITOR)
        .env(REPORTER_PATH_VARIABLE, &reporter_image)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the fake editor can be started");
    let editor_output = editor_process
        .stdout
        .take()
        .expect("the editor's output is piped");
    let is_ready = BufReader::new(editor_output)
        .lines()
        .map_while(Result::ok)
        .any(|line| line == READY_LINE);
    assert!(is_ready, "the fake editor started its reporter");
    let stranger_process = start_sleeper(&reporter_image);
    let mut child_guard = ChildGuard(vec![editor_process, stranger_process]);

    let windows_processes = WindowsProcesses;
    let editor_identity = windows_processes
        .identity(child_guard.0[0].id())
        .expect("the fake editor can be queried")
        .expect("the fake editor runs");

    // The editor ends the way a crashed one does, leaving its reporter behind.
    child_guard.0[0]
        .kill()
        .expect("the fake editor can be killed");
    child_guard.0[0]
        .wait()
        .expect("the fake editor's end can be awaited");

    let patterns = vec![executable_name_pattern(EDITOR_IMAGE_NAME)];
    let sweep_target = SweepTarget {
        launched: Some(&editor_identity),
        is_attached: false,
        editor_patterns: &patterns,
    };
    let mut crash_dialog_sweeper = CrashDialogSweeper::new();
    let sweep_report =
        crash_dialog_sweeper.sweep(&windows_processes, &sweep_target, "integration test");

    assert_eq!(
        sweep_report.closed.len(),
        1,
        "exactly the editor's reporter is closed"
    );
    assert!(sweep_report.closed[0]
        .executable_name
        .eq_ignore_ascii_case(REPORTER_IMAGE_NAME));
    assert_ne!(sweep_report.closed[0].process_id, child_guard.0[1].id());
    assert!(
        child_guard.0[1]
            .try_wait()
            .expect("the stranger's state can be queried")
            .is_none(),
        "the stranger's reporter is still running"
    );
    assert!(
        is_gone_within_limit(&windows_processes, &sweep_report.closed[0]),
        "the closed reporter is gone"
    );

    drop(child_guard);
    // Best-effort cleanup of a temporary folder; a leftover folder fails nothing.
    let _ = std::fs::remove_dir_all(&directory);
}
