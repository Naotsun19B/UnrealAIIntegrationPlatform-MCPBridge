//! Forwarding the console's closing notifications, so that the bridge cleans up before it ends.

use std::sync::OnceLock;
use std::thread;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{FALSE, TRUE};
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

/// What to call when the console asks the process to end.
static ON_CLOSE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Receives every console notification on a thread the system creates.
///
/// All of them (Ctrl-C, Ctrl-Break, closing the console, logging off, shutting down) ask the
/// process to end, so they are treated alike. The thread never returns: the system ends the
/// process as soon as the handler of a closing console returns, which would cut the cleanup
/// short. The process ends when the main thread is done, or when the system's grace period is
/// over.
unsafe extern "system" fn handle_notification(_notification: u32) -> BOOL {
    let Some(on_close) = ON_CLOSE.get() else {
        return FALSE;
    };
    on_close();
    loop {
        thread::park();
    }
}

/// Call `on_close` when the console asks the process to end. Only the first call registers.
pub(crate) fn forward_console_close(on_close: impl Fn() + Send + Sync + 'static) {
    if ON_CLOSE.set(Box::new(on_close)).is_err() {
        return;
    }
    // SAFETY: The handler is a function that lives as long as the process. When the
    // registration fails, the notifications keep their default effect of ending the process.
    unsafe { SetConsoleCtrlHandler(Some(handle_notification), TRUE) };
}
