//! The exclusive lock on the project lock file.
//!
//! The lock covers one byte at a 1 GiB offset. The offset is far past any payload on
//! purpose: a Windows lock over byte 0 also stops third parties from reading the file,
//! and the payload has to stay readable for diagnostics. Locking beyond the end of the
//! file is allowed and does not grow it. The range is the same one the Python bridge
//! took with `msvcrt.locking(fd, LK_NBLCK, 1)`, so a Python bridge and this one exclude
//! each other.

use std::fs::{File, OpenOptions};
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Foundation::{GetLastError, ERROR_LOCK_VIOLATION, HANDLE};
use windows_sys::Win32::Storage::FileSystem::{
    LockFileEx, UnlockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
};
use windows_sys::Win32::System::IO::OVERLAPPED;

use crate::platform::{FileLock, PlatformError};

/// Offset of the single byte the lock is taken on.
const LOCK_BYTE_OFFSET: u32 = 1 << 30;

/// Number of bytes locked (the low 32 bits of the length).
const LOCK_BYTE_COUNT: u32 = 1;

/// High 32 bits of the length of the locked range.
const LOCK_BYTE_COUNT_HIGH: u32 = 0;

/// High 32 bits of the offset of the locked range.
const LOCK_BYTE_OFFSET_HIGH: u32 = 0;

/// The reserved `dwReserved` argument of `LockFileEx` and `UnlockFileEx`, which must be zero.
const LOCK_RESERVED: u32 = 0;

/// A lock on the lock file, held until the value is dropped or the process ends.
///
/// The lock survives a forcibly ended holder and is available to the next caller at once,
/// which is what stops a killed bridge from being a permanent barrier.
#[derive(Debug)]
pub(crate) struct WindowsFileLock {
    /// The locked file. Closing it releases the lock.
    file: File,
}

impl FileLock for WindowsFileLock {
    fn try_acquire(lock_file_path: &Path) -> Result<Option<Self>, PlatformError> {
        // The standard library opens files without handle inheritance, so a started
        // editor never receives this handle. The default share mode stays permissive:
        // others may read the payload while the lock is held.
        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_file_path)?;

        let mut overlapped = overlapped_at_lock_offset();
        let file_handle = lock_file.as_raw_handle() as HANDLE;
        // SAFETY: the handle is valid for the file's lifetime and the overlapped value
        // outlives the call, which does not wait.
        let locked = unsafe {
            LockFileEx(
                file_handle,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                LOCK_RESERVED,
                LOCK_BYTE_COUNT,
                LOCK_BYTE_COUNT_HIGH,
                &mut overlapped,
            )
        };
        if locked != 0 {
            return Ok(Some(WindowsFileLock { file: lock_file }));
        }

        // SAFETY: GetLastError only reads the calling thread's error code.
        let error_code = unsafe { GetLastError() };
        if error_code == ERROR_LOCK_VIOLATION {
            return Ok(None);
        }
        Err(PlatformError::Os(error_code))
    }

    fn file(&mut self) -> &mut File {
        &mut self.file
    }
}

impl Drop for WindowsFileLock {
    fn drop(&mut self) {
        let mut overlapped = overlapped_at_lock_offset();
        let file_handle = self.file.as_raw_handle() as HANDLE;
        // Best effort: closing the file releases the lock anyway, and there is nothing a
        // failure here could usefully retry.
        // SAFETY: the handle is valid until the file is dropped after this call.
        unsafe {
            UnlockFileEx(
                file_handle,
                LOCK_RESERVED,
                LOCK_BYTE_COUNT,
                LOCK_BYTE_COUNT_HIGH,
                &mut overlapped,
            );
        }
    }
}

/// An `OVERLAPPED` that places a range at the lock offset. The position is passed here
/// and not through the file position.
fn overlapped_at_lock_offset() -> OVERLAPPED {
    // SAFETY: OVERLAPPED is plain data for which all-zero is a valid value.
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    overlapped.Anonymous.Anonymous.Offset = LOCK_BYTE_OFFSET;
    overlapped.Anonymous.Anonymous.OffsetHigh = LOCK_BYTE_OFFSET_HIGH;
    overlapped
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    /// A lock file path in the temporary directory that is unique to this process and test.
    fn temp_lock_path(name: &str) -> std::path::PathBuf {
        let mut lock_file_path = std::env::temp_dir();
        lock_file_path.push(format!(
            "uaip-bridge-lock-test-{}-{name}",
            std::process::id()
        ));
        lock_file_path
    }

    #[test]
    fn a_second_handle_in_the_same_process_is_refused() {
        let lock_file_path = temp_lock_path("second");
        let first = WindowsFileLock::try_acquire(&lock_file_path).expect("first lock");
        assert!(first.is_some());
        let second = WindowsFileLock::try_acquire(&lock_file_path).expect("second attempt");
        assert!(second.is_none());
        drop(first);
        let third = WindowsFileLock::try_acquire(&lock_file_path).expect("third attempt");
        assert!(third.is_some());
        drop(third);
        // Best effort: a leftover file in the temporary directory does not affect the result.
        let _ = std::fs::remove_file(&lock_file_path);
    }

    #[test]
    fn the_payload_stays_readable_while_locked() {
        let lock_file_path = temp_lock_path("payload");
        let mut file_lock = WindowsFileLock::try_acquire(&lock_file_path)
            .expect("lock")
            .expect("free");
        file_lock
            .file()
            .write_all(b"{\"bridge_pid\": 1}")
            .expect("write");
        let mut text = String::new();
        File::open(&lock_file_path)
            .expect("open")
            .read_to_string(&mut text)
            .expect("read");
        assert_eq!(text, "{\"bridge_pid\": 1}");
        drop(file_lock);
        // Best effort: a leftover file in the temporary directory does not affect the result.
        let _ = std::fs::remove_file(&lock_file_path);
    }
}
