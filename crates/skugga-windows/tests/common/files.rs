//! The files of a volume or snapshot, as its file system shows them.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};

use super::reference::{WINDOW, ZEROS};

/// Only Windows itself may open this folder. It is where the snapshots are kept.
const OF_WINDOWS: &str = "System Volume Information";

/// What a file holds. Hashes are only comparable within one run of a test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileContent {
    pub len: u64,
    pub hash: u64,
}

/// Reads every file below `root`. The paths of the result start below it.
pub fn read_files(root: &Path) -> BTreeMap<PathBuf, FileContent> {
    let mut files = BTreeMap::new();
    read_folder(root, Path::new(""), &mut files);
    files
}

fn read_folder(root: &Path, folder: &Path, files: &mut BTreeMap<PathBuf, FileContent>) {
    // Joined also if `folder` is empty, because only a separator at the end makes a device its root
    // folder.
    let path = root.join(folder);
    let entries = fs::read_dir(&path).unwrap_or_else(|error| panic!("{path:?}: {error}"));
    for entry in entries.map(Result::unwrap) {
        let name = folder.join(entry.file_name());
        let kind = entry.file_type().unwrap();
        if kind.is_file() {
            files.insert(name, read_file(&entry.path()));
        } else if !kind.is_dir() {
            panic!("{name:?} is neither a file nor a folder");
        } else if name != Path::new(OF_WINDOWS) {
            read_folder(root, &name, files);
        }
    }
}

fn read_file(path: &Path) -> FileContent {
    let mut file = File::open(path).unwrap_or_else(|error| panic!("{path:?}: {error}"));
    let mut hasher = DefaultHasher::new();
    let mut piece = Vec::with_capacity(WINDOW);
    let mut len = 0;
    loop {
        piece.clear();
        let read = (&mut file).take(WINDOW as u64).read_to_end(&mut piece);
        len += read.unwrap_or_else(|error| panic!("{path:?}: {error}")) as u64;
        if piece.is_empty() {
            let hash = hasher.finish();
            return FileContent { len, hash };
        }
        // Hashing is slow without optimisation, and the largest files are zero.
        let is_zero = piece[..] == ZEROS[..piece.len()];
        hasher.write_u8(is_zero.into());
        if !is_zero {
            hasher.write(&piece);
        }
    }
}
