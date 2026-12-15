//! Windows implementation of the platform traits.
//!
//! A Windows API that fails is reported as undecidable, and callers treat that as "do not
//! close and do not launch", never as permission.

mod console;
mod engine;
mod launch;
mod lock;
pub(crate) mod process;
mod tcp_table;

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Storage::FileSystem::{
    GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED, VOLUME_NAME_DOS,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD,
};

use crate::platform::descriptor::read_descriptor_text;
use crate::platform::SmartAppControlState;

// Re-exported for the lifecycle code; not all are referenced yet.
pub(crate) use self::console::forward_console_close;
pub(crate) use self::launch::WindowsLauncher;
pub(crate) use self::lock::WindowsFileLock;
pub(crate) use self::process::{executable_name_pattern, WindowsProcesses};
pub(crate) use self::tcp_table::WindowsPortOwner;

/// Prefix canonicalization puts before a local path.
const EXTENDED_LENGTH_PREFIX: &str = r"\\?\";

/// Prefix canonicalization puts before a network path (`\\server\share`).
const EXTENDED_LENGTH_UNC_PREFIX: &str = r"\\?\UNC\";

/// Registry key that holds the Smart App Control policy.
const CODE_INTEGRITY_POLICY_KEY: &str = "SYSTEM\\CurrentControlSet\\Control\\CI\\Policy";

/// Name of the value that holds the Smart App Control state.
const SMART_APP_CONTROL_VALUE: &str = "VerifiedAndReputablePolicyState";

/// Smart App Control state value: off.
const SMART_APP_CONTROL_OFF: u32 = 0;

/// Smart App Control state value: on and refusing untrusted executables.
const SMART_APP_CONTROL_ENFORCED: u32 = 1;

/// Smart App Control state value: evaluating whether to turn on.
const SMART_APP_CONTROL_EVALUATION: u32 = 2;

/// Size of the first buffer for a final path, in UTF-16 units.
const INITIAL_FINAL_PATH_UNITS: usize = 1024;

/// Canonicalize a path and remove the extended-length prefix (`\\?\`, or `\\?\UNC\` for a
/// network path) that canonicalization adds.
pub(crate) fn resolve_path(unresolved_path: &Path) -> io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(unresolved_path)?;
    let text = canonical.to_string_lossy();
    if let Some(rest) = text.strip_prefix(EXTENDED_LENGTH_UNC_PREFIX) {
        return Ok(PathBuf::from(format!(r"\\{rest}")));
    }

    if let Some(rest) = text.strip_prefix(EXTENDED_LENGTH_PREFIX) {
        return Ok(PathBuf::from(rest));
    }
    Ok(canonical)
}

/// The path an open file really has, read from its handle.
pub(crate) fn final_path_of_file(opened_file: &File) -> io::Result<PathBuf> {
    let raw_handle = opened_file.as_raw_handle();
    let mut buffer = vec![0_u16; INITIAL_FINAL_PATH_UNITS];
    loop {
        // SAFETY: the handle stays valid while `opened_file` is borrowed, and the buffer is
        // valid for the number of UTF-16 units that is passed.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                raw_handle,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if length < buffer.len() {
            return Ok(PathBuf::from(OsString::from_wide(&buffer[..length])));
        }
        // The call reports the size it needs, terminator included, when the buffer is too small.
        buffer.resize(length, 0);
    }
}

/// The state of Smart App Control. A value that cannot be read, or is not one of the known
/// states, is reported as unknown: nothing is assumed about it.
pub(crate) fn smart_app_control_state() -> SmartAppControlState {
    match read_local_machine_dword(CODE_INTEGRITY_POLICY_KEY, SMART_APP_CONTROL_VALUE) {
        Some(SMART_APP_CONTROL_OFF) => SmartAppControlState::Off,
        Some(SMART_APP_CONTROL_ENFORCED) => SmartAppControlState::Enforced,
        Some(SMART_APP_CONTROL_EVALUATION) => SmartAppControlState::Evaluation,
        _ => SmartAppControlState::Unknown,
    }
}

/// Read one `REG_DWORD` value below `HKEY_LOCAL_MACHINE`.
fn read_local_machine_dword(key_path: &str, value_name: &str) -> Option<u32> {
    let wide_key_path: Vec<u16> = key_path.encode_utf16().chain(std::iter::once(0)).collect();
    let wide_value_name: Vec<u16> = value_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: both names are NUL-terminated and the out pointer is valid.
    let open_status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            wide_key_path.as_ptr(),
            0,
            KEY_READ,
            &mut key,
        )
    };
    if open_status != ERROR_SUCCESS {
        return None;
    }

    let mut value: u32 = 0;
    let mut value_type: u32 = 0;
    let mut size_in_bytes = std::mem::size_of::<u32>() as u32;
    // SAFETY: the key is open, and the value buffer is valid for `size_in_bytes` bytes.
    let query_status = unsafe {
        RegQueryValueExW(
            key,
            wide_value_name.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            std::ptr::from_mut(&mut value).cast(),
            &mut size_in_bytes,
        )
    };
    // SAFETY: the key was opened above and is closed once.
    unsafe { RegCloseKey(key) };
    (query_status == ERROR_SUCCESS && value_type == REG_DWORD).then_some(value)
}

/// The editor executable of the installed engine an `EngineAssociation` names.
pub(crate) fn installed_editor_for_association(association: &str) -> Option<PathBuf> {
    engine::find_editor_executable(association, false)
        .ok()
        .map(|(editor_path, _searched)| editor_path)
}

/// The editor executable of the installed engine the `.uproject` at the path is associated
/// with. `None` when the file cannot be read, names no usable association, or the engine is
/// not registered.
pub(crate) fn installed_editor_for_uproject(uproject_path: &Path) -> Option<PathBuf> {
    let descriptor_text = read_descriptor_text(uproject_path).ok()?;
    let association = engine::engine_association_from_uproject(&descriptor_text).ok()?;
    installed_editor_for_association(&association)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_paths_carry_no_extended_length_prefix() {
        let resolved = resolve_path(Path::new(".")).expect("the current directory resolves");
        assert!(!resolved
            .to_string_lossy()
            .starts_with(EXTENDED_LENGTH_PREFIX));
        assert!(resolved.is_absolute());
    }
}
