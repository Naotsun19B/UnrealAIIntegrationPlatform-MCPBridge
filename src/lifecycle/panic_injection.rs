//! A test-only way to make the lifecycle actor panic while it handles one message.
//!
//! The conformance tests need a real panic inside the actor to check what the bridge does
//! afterwards (later requests are answered as internal errors, and the exit path still stops
//! the editor it launched and writes the survivors file). The entry exists only in a build
//! with the `panic-injection` feature; a normal or release build contains no trace of it,
//! because the whole body is compiled out and the environment variable is never read.
//!
//! The environment variable is read once, when the first message is handled, so a variable set
//! later has no effect. The unit tests of the crate never depend on it: they arm the panic for
//! their own thread, so a variable in the environment of a parallel run cannot reach them and
//! one test cannot make another test's actor panic.

#[cfg(feature = "panic-injection")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "panic-injection")]
use std::sync::OnceLock;

/// Environment variable that arms one panic. Its value is not looked at, only its presence.
#[cfg(feature = "panic-injection")]
pub(crate) const PANIC_VARIABLE: &str = "UAIP_BRIDGE_TEST_PANIC_IN_ACTOR";

/// Whether the environment armed the panic, read from the environment on first use and cleared
/// when the panic is raised so that it happens for one message only.
#[cfg(feature = "panic-injection")]
static IS_ARMED_BY_ENVIRONMENT: OnceLock<AtomicBool> = OnceLock::new();

#[cfg(all(test, feature = "panic-injection"))]
thread_local! {
    /// Whether the current test thread armed a panic for itself.
    static IS_ARMED_ON_THIS_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Panic once, when the build has the `panic-injection` feature and the variable was set when
/// the process started handling messages. The actor calls this at the start of each message it
/// handles, so the first message is the one that panics; later messages run normally.
#[cfg(feature = "panic-injection")]
pub(crate) fn panic_if_armed() {
    if is_armed_on_this_thread() || is_armed_by_environment() {
        panic!("a panic injected into the lifecycle actor for testing");
    }
}

/// Without the `panic-injection` feature the entry does nothing.
#[cfg(not(feature = "panic-injection"))]
#[inline(always)]
pub(crate) fn panic_if_armed() {}

/// Arm one panic for the current thread only, which is what the unit tests use.
#[cfg(all(test, feature = "panic-injection"))]
pub(crate) fn arm_for_this_thread() {
    IS_ARMED_ON_THIS_THREAD.with(|is_armed| is_armed.set(true));
}

/// Take the arming of the current thread, which is always off outside the unit tests.
#[cfg(feature = "panic-injection")]
fn is_armed_on_this_thread() -> bool {
    #[cfg(test)]
    {
        IS_ARMED_ON_THIS_THREAD.with(|is_armed| is_armed.replace(false))
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// Take the arming that came from the environment. The unit tests never read the environment.
#[cfg(feature = "panic-injection")]
fn is_armed_by_environment() -> bool {
    if cfg!(test) {
        return false;
    }
    let flag = IS_ARMED_BY_ENVIRONMENT
        .get_or_init(|| AtomicBool::new(std::env::var_os(PANIC_VARIABLE).is_some()));
    take_arming(flag) == ArmingTaken::Armed
}

/// Whether taking the arming of a flag found it set.
#[cfg(feature = "panic-injection")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
enum ArmingTaken {
    /// The flag was set; it is cleared now.
    Armed,

    /// The flag was not set.
    NotArmed,
}

/// Clear the flag and tell whether it was set, so that only one caller sees it set.
#[cfg(feature = "panic-injection")]
fn take_arming(flag: &AtomicBool) -> ArmingTaken {
    if flag.swap(false, Ordering::SeqCst) {
        ArmingTaken::Armed
    } else {
        ArmingTaken::NotArmed
    }
}

#[cfg(all(test, feature = "panic-injection"))]
mod tests {
    use super::*;

    #[test]
    fn an_armed_flag_is_taken_once() {
        let flag = AtomicBool::new(true);
        assert_eq!(take_arming(&flag), ArmingTaken::Armed);
        assert_eq!(take_arming(&flag), ArmingTaken::NotArmed);
    }

    #[test]
    fn a_flag_that_was_never_armed_is_not_taken() {
        let flag = AtomicBool::new(false);
        assert_eq!(take_arming(&flag), ArmingTaken::NotArmed);
    }

    #[test]
    fn the_thread_arming_fires_once_and_then_stays_quiet() {
        arm_for_this_thread();
        assert!(std::panic::catch_unwind(panic_if_armed).is_err());
        assert!(std::panic::catch_unwind(panic_if_armed).is_ok());
    }
}
