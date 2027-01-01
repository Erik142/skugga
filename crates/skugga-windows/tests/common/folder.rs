//! An empty folder, on a disk that the computer had before.

use std::fs;
use std::path::{Path, PathBuf};

/// Deleted with everything in it when it is dropped.
pub struct Folder(PathBuf);

impl Folder {
    /// `name` has to differ between the tests of a process.
    pub fn new(name: &str) -> Self {
        let name = format!("skugga-{name}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir(&folder).unwrap();
        Self(folder)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
