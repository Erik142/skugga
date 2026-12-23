//! Storage in a directory: a local disk, a mounted share or a UNC path.

use std::fs::{self, DirEntry, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use imgtool_format::header::ObjectId;

use super::{
    ListedObject, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile, Storage,
    TmpFile,
};
use crate::error::{Error, StorageOp};

/// A repository directory on a file system.
#[derive(Debug)]
pub struct LocalStorage {
    root: PathBuf,
}

impl LocalStorage {
    /// Uses an existing repository directory. Nothing is accessed yet.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Prepares a directory for a new repository: it must be empty, and is created if absent.
    ///
    /// The parent must exist, so that the path of a share that is not mounted is refused
    /// instead of being created on the local disk.
    pub fn new_empty(root: impl Into<PathBuf>) -> Result<Self, Error> {
        let root = root.into();
        let entries = match fs::read_dir(&root) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                create_dir_if_absent(&root)
                    .map_err(|source| Error::storage(StorageOp::CreateDirectory, source))?;
                fs::read_dir(&root)
            }
            result => result,
        };
        let mut entries = entries.map_err(|source| Error::storage(StorageOp::List, source))?;
        if entries.next().is_some() {
            return Err(Error::NotEmpty);
        }
        Ok(Self { root })
    }

    fn path(&self, name: &ObjectName) -> PathBuf {
        self.resolve(&name.to_string())
    }

    fn resolve(&self, relative: &str) -> PathBuf {
        let mut path = self.root.clone();
        path.extend(relative.split('/'));
        path
    }

    /// Creates the directories between the repository and `path`, but never the repository
    /// directory itself: if a share disappears, nothing may be created in its place.
    fn create_parents(&self, path: &Path) -> io::Result<()> {
        let parents: Vec<_> = path
            .ancestors()
            .skip(1)
            .take_while(|dir| *dir != self.root)
            .collect();
        parents.into_iter().rev().try_for_each(create_dir_if_absent)
    }

    /// The entries of all directories that can hold files of this kind.
    fn candidates(&self, kind: ObjectKind) -> io::Result<Vec<DirEntry>> {
        let directory = match kind {
            ObjectKind::Pack => return pack_entries(&self.root.join("packs")),
            ObjectKind::Index => "index",
            ObjectKind::Manifest => "manifests",
            ObjectKind::Tombstone => "tombstones",
            ObjectKind::Tmp => "tmp",
        };
        entries(&self.root.join(directory))
    }

    /// Recognises a file of the given kind, or returns `None` if its name does not match.
    fn identify(&self, entry: &DirEntry, kind: ObjectKind) -> io::Result<Option<ListedObject>> {
        let path = entry.path();
        // The comparison below decides; this only has to find the id.
        let stem = path.file_stem().and_then(|stem| stem.to_str());
        let Some(id) = stem.and_then(ObjectId::from_hex) else {
            return Ok(None);
        };
        let name = match kind {
            ObjectKind::Pack => ObjectName::Pack(id),
            ObjectKind::Index => ObjectName::Index(id),
            ObjectKind::Manifest => ObjectName::Manifest(id),
            ObjectKind::Tombstone => ObjectName::Tombstone(id),
            ObjectKind::Tmp => ObjectName::Tmp(id),
        };
        let metadata = entry.metadata()?;
        if self.path(&name) != path || !metadata.is_file() {
            return Ok(None);
        }
        let len = metadata.len();
        Ok(Some(ListedObject { name, len }))
    }
}

/// The entries of a directory; none if it does not exist.
fn entries(directory: &Path) -> io::Result<Vec<DirEntry>> {
    match fs::read_dir(directory) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        result => result?.collect(),
    }
}

/// The entries of the directories below `packs/`.
fn pack_entries(packs: &Path) -> io::Result<Vec<DirEntry>> {
    let mut found = Vec::new();
    for directory in entries(packs)? {
        if directory.file_type()?.is_dir() {
            found.extend(entries(&directory.path())?);
        }
    }
    Ok(found)
}

/// No session creates directories in `tmp/`, so they are left alone.
fn remove_unless_directory(entry: &DirEntry) -> io::Result<()> {
    if entry.file_type()?.is_dir() {
        return Ok(());
    }
    fs::remove_file(entry.path())
}

/// Opens a lock file for a shared lock, which needs no write access unless the file is absent.
///
/// Returns `None` if the file does not exist and its file system is read-only, as on read-only
/// media, where nothing can be removed. A share that only this host mounts read-only looks the
/// same, and is then not protected from other hosts. Mere lack of permission to create the file
/// is an error, because another user may have it and remove what is being read.
fn open_shared_lock(
    path: &Path,
    create: impl FnOnce() -> io::Result<File>,
) -> io::Result<Option<File>> {
    let result = match File::open(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => create(),
        result => result,
    };
    match result {
        Err(error) if error.kind() == ErrorKind::ReadOnlyFilesystem => Ok(None),
        result => result.map(Some),
    }
}

fn create_dir_if_absent(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

fn create_file_if_absent(path: &Path) -> io::Result<()> {
    match File::create_new(path) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        result => result.map(drop),
    }
}

impl Storage for LocalStorage {
    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        let path = self.path(&ObjectName::Tmp(*id));
        self.create_parents(&path)?;
        Ok(Box::new(File::create_new(path)?))
    }

    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        let target = self.path(name);
        self.create_parents(&target)?;
        // A rename may replace its target, and this check does not prevent that by itself. The
        // caller's writer lock keeps other processes from taking the name in between.
        match fs::symlink_metadata(&target) {
            Ok(_) => return Err(ErrorKind::AlreadyExists.into()),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        fs::rename(self.path(&ObjectName::Tmp(*tmp)), &target)?;
        match name {
            // Flushing needs write access on Windows; the content is not modified.
            ObjectName::Config | ObjectName::Manifest(_) => {
                OpenOptions::new().write(true).open(&target)?.sync_all()
            }
            ObjectName::Pack(_)
            | ObjectName::Index(_)
            | ObjectName::Tombstone(_)
            | ObjectName::Tmp(_) => Ok(()),
        }
    }

    fn open_read(&self, name: &ObjectName) -> io::Result<Box<dyn ReadFile>> {
        Ok(Box::new(File::open(self.path(name))?))
    }

    fn list(&self, kind: ObjectKind) -> io::Result<Vec<ListedObject>> {
        // A share that disappeared must not look like a repository without files.
        fs::metadata(&self.root)?;
        let mut found = Vec::new();
        for entry in self.candidates(kind)? {
            found.extend(self.identify(&entry, kind)?);
        }
        Ok(found)
    }

    fn len(&self, name: &ObjectName) -> io::Result<u64> {
        Ok(fs::metadata(self.path(name))?.len())
    }

    fn remove(&self, name: &ObjectName) -> io::Result<()> {
        fs::remove_file(self.path(name))
    }

    fn clear_tmp(&self) -> io::Result<()> {
        // A share that disappeared must not look like a repository without leftovers.
        fs::metadata(&self.root)?;
        let tmp = self.root.join("tmp");
        // Files of any name are removed, so a link must not lead out of the repository.
        match fs::symlink_metadata(&tmp) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(ErrorKind::NotADirectory.into()),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
        entries(&tmp)?.iter().try_for_each(remove_unless_directory)
    }

    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        let readers = self.resolve("locks/readers");
        let path = match name {
            LockName::Writer => self.resolve("locks/writer"),
            LockName::Readers => readers.clone(),
        };
        let open_writable = || {
            self.create_parents(&path)?;
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)
        };
        let file = match mode {
            LockMode::Shared => open_shared_lock(&path, open_writable)?,
            LockMode::Exclusive => Some(open_writable()?),
        };
        let Some(file) = file else {
            return Ok(Some(Box::new(NoLock)));
        };
        let result = match mode {
            LockMode::Shared => file.try_lock_shared(),
            LockMode::Exclusive => file.try_lock(),
        };
        match result {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        if name == LockName::Writer {
            create_file_if_absent(&readers)?;
        }
        Ok(Some(Box::new(file)))
    }
}

impl TmpFile for File {
    fn sync(&mut self) -> io::Result<()> {
        self.sync_all()
    }
}

impl ReadFile for File {
    fn size(&self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.seek(SeekFrom::Start(offset))?;
        self.read_exact(buf)
    }
}

/// Stands for a shared lock that a read-only file system has no file for.
struct NoLock;

impl LockHandle for NoLock {
    fn confirm(&mut self) -> io::Result<()> {
        Err(ErrorKind::ReadOnlyFilesystem.into())
    }
}

impl LockHandle for File {
    fn confirm(&mut self) -> io::Result<()> {
        self.seek(SeekFrom::Start(0))?;
        self.write_all(&[0])?;
        self.sync_all()
    }
}

#[cfg(test)]
mod tests;
