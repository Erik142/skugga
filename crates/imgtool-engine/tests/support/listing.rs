//! Everything below a directory, to see that nothing changed.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub enum Entry {
    Directory,
    File(Vec<u8>),
    Link(PathBuf),
    Other,
}

/// Does not follow links.
pub fn listing(directory: &Path) -> BTreeMap<PathBuf, Entry> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        let kind = fs::symlink_metadata(&path).unwrap().file_type();
        let entry = if kind.is_dir() {
            found.extend(listing(&path));
            Entry::Directory
        } else if kind.is_file() {
            Entry::File(fs::read(&path).unwrap())
        } else if kind.is_symlink() {
            Entry::Link(fs::read_link(&path).unwrap())
        } else {
            Entry::Other
        };
        found.insert(path, entry);
    }
    found
}
