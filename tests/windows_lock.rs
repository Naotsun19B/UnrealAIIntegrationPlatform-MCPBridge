//! Windows integration tests of the project lock: what a child process does and does not get
//! from the lock, and that a killed holder frees it.
//!
//! The tests start real processes, but only copies of this test executable in a helper role
//! (see `helper_role`); no editor is started. The product's own platform module is compiled
//! into this test crate, so the lock under test is the code the bridge ships.

#![cfg(windows)]
#![expect(
    dead_code,
    unused_imports,
    reason = "the whole platform module is compiled in; these tests use only its lock"
)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[path = "../src/platform/mod.rs"]
mod platform;

use platform::current::WindowsFileLock;
use platform::FileLock;

/// Environment variable that tells a helper process which role to play.
const ROLE_VARIABLE: &str = "UAIP_TEST_ROLE";

/// Environment variable that carries the lock file path to a helper process.
const LOCK_PATH_VARIABLE: &str = "UAIP_TEST_LOCK_PATH";

/// Role: wait for a long time without doing anything.
const ROLE_SLEEPER: &str = "sleeper";

/// Role: take the lock, say so on standard output, then hold it.
const ROLE_LOCK_HOLDER: &str = "lock_holder";

/// What a lock holder prints once it holds the lock.
const LOCKED_LINE: &str = "locked";

/// How long a helper waits before ending on its own, so a leaked one does not live on.
const HELPER_LIFETIME: Duration = Duration::from_secs(60);

/// How long the tests wait for something a helper does.
const WAIT_LIMIT: Duration = Duration::from_secs(20);

/// Arguments that make a copy of this executable run only the helper entry point, with its
/// standard output passed through to the test that started it.
const HELPER_ARGUMENTS: [&str; 4] = ["--exact", "helper_role", "--ignored", "--nocapture"];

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

/// Not a test of its own: the entry point of the helper processes, which are this executable
/// started with `--ignored`. Without a role it does nothing.
#[test]
#[ignore = "entry point of the helper processes of the other tests"]
fn helper_role() {
    let Ok(role) = std::env::var(ROLE_VARIABLE) else {
        return;
    };
    match role.as_str() {
        ROLE_SLEEPER => std::thread::sleep(HELPER_LIFETIME),
        ROLE_LOCK_HOLDER => {
            let lock_path = std::env::var(LOCK_PATH_VARIABLE).expect("the holder is given a path");
            let file_lock = WindowsFileLock::try_acquire(Path::new(&lock_path))
                .expect("the lock file can be opened")
                .expect("the lock is free for the holder");
            println!("{LOCKED_LINE}");
            std::thread::sleep(HELPER_LIFETIME);
            drop(file_lock);
        }
        other => panic!("unknown helper role {other}"),
    }
}

/// Start a copy of this test executable in the given helper role.
fn start_helper(role: &str, lock_path: &Path) -> Child {
    Command::new(std::env::current_exe().expect("the test executable has a path"))
        .args(HELPER_ARGUMENTS)
        .env(ROLE_VARIABLE, role)
        .env(LOCK_PATH_VARIABLE, lock_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("a helper process can be started")
}

/// Path of a lock file in the temporary folder, unique to this process and `name`.
fn temp_lock_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("uaip-lock-it-{}-{name}.lock", std::process::id()))
}

/// Wait until the holder helper reports that it holds the lock.
fn wait_until_locked(holder: &mut Child) {
    let holder_stdout = holder.stdout.take().expect("the holder's output is piped");
    let deadline = Instant::now() + WAIT_LIMIT;
    for line in BufReader::new(holder_stdout).lines() {
        if line.expect("the holder's output is text") == LOCKED_LINE {
            return;
        }
        assert!(Instant::now() < deadline, "the holder never took the lock");
    }
    panic!("the holder ended before it took the lock");
}

/// Whether the lock at `lock_path` can be taken right now.
fn is_lock_free(lock_path: &Path) -> bool {
    WindowsFileLock::try_acquire(lock_path)
        .expect("the lock file can be opened")
        .is_some()
}

#[test]
fn a_child_process_does_not_inherit_the_lock_handle() {
    let lock_path = temp_lock_path("inherit");
    let file_lock = WindowsFileLock::try_acquire(&lock_path)
        .expect("the lock file can be opened")
        .expect("the lock is free");

    // The child starts while the lock is held, as an editor would.
    let mut child_guard = ChildGuard(vec![start_helper(ROLE_SLEEPER, &lock_path)]);
    drop(file_lock);

    // The parent let go while the child is alive: had the child inherited the handle, the
    // lock would still be held through it.
    assert!(
        child_guard.0[0]
            .try_wait()
            .expect("the child's state can be queried")
            .is_none(),
        "the child must still run for this check to mean anything"
    );
    assert!(is_lock_free(&lock_path));

    drop(child_guard);
    // Best-effort cleanup of a temporary file; a leftover file fails nothing.
    let _ = std::fs::remove_file(&lock_path);
}

#[test]
fn a_second_process_is_refused_while_the_holder_lives() {
    let lock_path = temp_lock_path("second");
    let mut holder = start_helper(ROLE_LOCK_HOLDER, &lock_path);
    wait_until_locked(&mut holder);
    let child_guard = ChildGuard(vec![holder]);

    let attempt = WindowsFileLock::try_acquire(&lock_path).expect("the lock file can be opened");
    assert!(attempt.is_none(), "the holder in another process owns it");

    drop(child_guard);
    // Best-effort cleanup of a temporary file; a leftover file fails nothing.
    let _ = std::fs::remove_file(&lock_path);
}

#[test]
fn the_lock_is_free_again_once_the_holder_is_killed() {
    let lock_path = temp_lock_path("killed");
    let mut holder = start_helper(ROLE_LOCK_HOLDER, &lock_path);
    wait_until_locked(&mut holder);
    assert!(!is_lock_free(&lock_path), "held while the holder runs");

    holder.kill().expect("the holder can be killed");
    holder.wait().expect("the holder's end can be awaited");

    assert!(is_lock_free(&lock_path));
    // Best-effort cleanup of a temporary file; a leftover file fails nothing.
    let _ = std::fs::remove_file(&lock_path);
}
