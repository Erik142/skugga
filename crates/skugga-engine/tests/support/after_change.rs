//! What a change leaves in a directory, to compare with what it leaves if a restore follows.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::listing::{Entry, listing};

pub type Change = fn(&Path) -> io::Result<()>;

pub fn relative_listing(directory: &Path) -> BTreeMap<PathBuf, Entry> {
    let entries = listing(directory).into_iter();
    let relative = |path: PathBuf| path.strip_prefix(directory).unwrap().to_owned();
    entries
        .map(|(path, entry)| (relative(path), entry))
        .collect()
}

/// What `change` leaves in a directory if no restore follows.
pub fn after_change(exists: bool, change: Change) -> BTreeMap<PathBuf, Entry> {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("disk.img");
    if exists {
        fs::write(&path, "precious").unwrap();
    }
    change(&path).unwrap();
    relative_listing(directory.path())
}
