//! Finding the files of a repository directory.

use std::fs::{self, DirEntry, Metadata};
use std::io;
use std::path::Path;

use skugga_format::header::ObjectId;

use super::flush::name_path;
use super::{LocalStorage, is_directory};
use crate::storage::{ObjectKind, ObjectName};

impl LocalStorage {
    /// The entries of all directories that can hold files of this kind.
    pub(super) fn candidates(&self, kind: ObjectKind) -> io::Result<Vec<DirEntry>> {
        let directory = match kind {
            ObjectKind::Pack => return pack_entries(&self.root.join("packs")),
            ObjectKind::Index => "index",
            ObjectKind::Manifest => "manifests",
            ObjectKind::Tombstone => "tombstones",
            ObjectKind::Tmp => "tmp",
        };
        entries(&self.root.join(directory))
    }

    /// The entries whose names match the pattern for this kind.
    pub(super) fn named(&self, kind: ObjectKind) -> io::Result<Vec<(ObjectName, Metadata)>> {
        // A share that disappeared must not look like a repository without files.
        fs::metadata(&self.root)?;
        self.described(self.candidates(kind)?, kind)
    }

    /// Those of the entries that are still there and whose names match.
    pub(super) fn described(
        &self,
        candidates: Vec<DirEntry>,
        kind: ObjectKind,
    ) -> io::Result<Vec<(ObjectName, Metadata)>> {
        let candidates = candidates.into_iter();
        let named = candidates.filter_map(|entry| Some((self.identify(&entry, kind)?, entry)));
        // Not `entry.metadata()`, which Windows answers from what the listing returned.
        let described =
            named.filter_map(|(name, entry)| match fs::symlink_metadata(entry.path()) {
                // Deleted after the directory was read, which readers cannot prevent.
                Err(error) if is_absent(&error) => None,
                metadata => {
                    Some(name_path(metadata, &entry.path()).map(|metadata| (name, metadata)))
                }
            });
        described.collect()
    }

    /// Returns `None` if the name of the entry does not match.
    fn identify(&self, entry: &DirEntry, kind: ObjectKind) -> Option<ObjectName> {
        let path = entry.path();
        // The comparison below decides; this only has to find the id.
        let stem = path.file_stem().and_then(|stem| stem.to_str());
        let id = stem.and_then(ObjectId::from_hex)?;
        let name = match kind {
            ObjectKind::Pack => ObjectName::Pack(id),
            ObjectKind::Index => ObjectName::Index(id),
            ObjectKind::Manifest => ObjectName::Manifest(id),
            ObjectKind::Tombstone => ObjectName::Tombstone(id),
            ObjectKind::Tmp => ObjectName::Tmp(id),
        };
        (self.path(&name) == path).then_some(name)
    }
}

/// Whether this one entry is gone, and not the share or directory around it.
pub(super) fn is_absent(error: &io::Error) -> bool {
    // `ENOENT` and `ERROR_FILE_NOT_FOUND`. `ErrorKind::NotFound` is wider on Windows.
    error.raw_os_error() == Some(2)
}

/// The entries of a directory; none if it does not exist. A link to one is refused, because what
/// is found can be deleted.
pub(super) fn entries(directory: &Path) -> io::Result<Vec<DirEntry>> {
    match fs::symlink_metadata(directory) {
        Err(error) if is_absent(&error) => return Ok(Vec::new()),
        // Refuses whatever else is there.
        _ => is_directory(directory)?,
    };
    // Nothing removes directories, so every error here is one of the storage.
    name_path(
        fs::read_dir(directory).and_then(Iterator::collect),
        directory,
    )
}

/// The entries of the directories below `packs/`. Others that are there, such as what a NAS
/// keeps about its files, are not opened.
fn pack_entries(packs: &Path) -> io::Result<Vec<DirEntry>> {
    let mut found = Vec::new();
    for directory in entries(packs)? {
        let is_ours = directory.file_name().to_str().is_some_and(|name| {
            let is_hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
            name.len() == 2 && name.bytes().all(is_hex)
        });
        if is_ours && directory.file_type()?.is_dir() {
            found.extend(entries(&directory.path())?);
        }
    }
    Ok(found)
}
