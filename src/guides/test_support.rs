//! A scratch directory tree for the tests of the guide modules.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use super::discover::PLUGIN_DESCRIPTOR_FILE;

/// Makes directory names unique within the process.
static NEXT_SCRATCH_NUMBER: AtomicU32 = AtomicU32::new(0);

/// A directory that is removed when the value is dropped.
pub(crate) struct Scratch {
    /// The directory.
    pub(crate) directory_path: PathBuf,
}

impl Scratch {
    /// A new empty directory.
    pub(crate) fn new() -> Self {
        let number = NEXT_SCRATCH_NUMBER.fetch_add(1, Ordering::SeqCst);
        let directory_path =
            std::env::temp_dir().join(format!("uaip_guides_{}_{number}", std::process::id()));
        fs::create_dir_all(&directory_path).expect("the scratch directory is created");
        Self { directory_path }
    }

    /// Write a file below the scratch directory, creating its directories.
    pub(crate) fn write(&self, relative: &str, content: &str) -> PathBuf {
        let written_path = self.directory_path.join(relative);
        fs::create_dir_all(written_path.parent().expect("the file has a parent"))
            .expect("the directories are created");
        fs::write(&written_path, content).expect("the file is written");
        written_path
    }

    /// Make a plugin directory with its descriptor and return the directory.
    pub(crate) fn plugin(&self, relative: &str, version: &str) -> PathBuf {
        let descriptor = format!("{relative}/{PLUGIN_DESCRIPTOR_FILE}");
        self.write(&descriptor, &format!("{{\"VersionName\": \"{version}\"}}"));
        self.directory_path.join(relative)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Best effort: a leftover directory in the temp folder is harmless.
        let _ = fs::remove_dir_all(&self.directory_path);
    }
}
