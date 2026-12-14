//! Detecting that the running executable was replaced on disk.
//!
//! The bridge keeps running the code it started with. When an update replaces the file, the
//! person has to reconnect the MCP client to run the new version, so the status and reload
//! answers say so. The fingerprint is the path, the size and the modification time.

use std::path::PathBuf;
use std::time::SystemTime;

/// Said when the executable on disk is no longer the one that started.
pub(crate) const REPLACED_NOTE: &str = "The bridge executable on disk was replaced after this \
    bridge started. This process still runs the version it started with; reconnect the MCP client \
    (restart the AI tool) to run the new one.";

/// What the executable looked like at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExeFingerprint {
    /// Path of the running executable, when the operating system reported it.
    path: Option<PathBuf>,

    /// Size of the file in bytes, when it could be read.
    length: Option<u64>,

    /// Modification time of the file, when it could be read.
    modified: Option<SystemTime>,
}

impl ExeFingerprint {
    /// Record the running executable.
    pub(crate) fn capture() -> Self {
        let path = std::env::current_exe().ok();
        let (length, modified) = Self::observe(path.as_ref());
        Self {
            path,
            length,
            modified,
        }
    }

    /// A fingerprint that reports the running executable as replaced, for tests of the answers
    /// that carry the replacement notice.
    #[cfg(test)]
    pub(crate) fn replaced_for_tests() -> Self {
        let mut fingerprint = Self::capture();
        fingerprint.length = fingerprint.length.map(|length| length + 1);
        fingerprint
    }

    /// Whether the file at the startup path differs from what was recorded. A file that
    /// cannot be read now counts as unchanged when it could not be read at startup either.
    pub(crate) fn is_replaced(&self) -> bool {
        Self::observe(self.path.as_ref()) != (self.length, self.modified)
    }

    /// The size and modification time of the file at `path`, or `None`s when it cannot be read.
    fn observe(path: Option<&PathBuf>) -> (Option<u64>, Option<SystemTime>) {
        path.and_then(|path| std::fs::metadata(path).ok())
            .map_or((None, None), |metadata| {
                (Some(metadata.len()), metadata.modified().ok())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_untouched_executable_is_not_replaced() {
        assert!(!ExeFingerprint::capture().is_replaced());
    }

    #[test]
    fn a_changed_size_is_a_replacement() {
        let mut fingerprint = ExeFingerprint::capture();
        fingerprint.length = fingerprint.length.map(|length| length + 1);
        assert!(fingerprint.is_replaced());
    }
}
