//! Storage in a directory: a local disk, a mounted share or a UNC path.

mod lock;
mod platform;

use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, DirEntry, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
    /// Whether only the owner gets access to new files; `None` to do as `repo.cfg` does.
    owner_only: Option<bool>,
}

impl LocalStorage {
    /// Uses an existing repository directory. Nothing is accessed yet.
    ///
    /// On Unix, new files and directories are for the owner only, unless others have access to
    /// `repo.cfg`; then the umask decides.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            owner_only: None,
        }
    }

    /// Prepares a directory for a new repository: it must be empty, and is created if absent.
    ///
    /// The parent must exist, so that the path of a share that is not mounted is refused
    /// instead of being created on the local disk. `owner_only` is explained at
    /// [`CreateOptions`](crate::CreateOptions::owner_only).
    pub fn new_empty(root: impl Into<PathBuf>, owner_only: bool) -> Result<Self, Error> {
        let root = root.into();
        let entries = match fs::read_dir(&root) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                create_dir_if_absent(&root, owner_only)
                    .map_err(|source| Error::storage(StorageOp::CreateDirectory, source))?;
                fs::read_dir(&root)
            }
            result => result,
        };
        let mut entries = entries.map_err(|source| match source.kind() {
            ErrorKind::NotADirectory => Error::InvalidArgument {
                detail: "the path of the repository is not a directory",
            },
            _ => Error::storage(StorageOp::List, source),
        })?;
        if entries.next().is_some() {
            return Err(Error::NotEmpty);
        }
        Ok(Self {
            root,
            owner_only: Some(owner_only),
        })
    }

    fn path(&self, name: &ObjectName) -> PathBuf {
        self.resolve(&name.to_string())
    }

    fn resolve(&self, relative: &str) -> PathBuf {
        let mut path = self.root.clone();
        path.extend(relative.split('/'));
        path
    }

    fn is_owner_only(&self) -> bool {
        self.owner_only.unwrap_or_else(|| {
            let config = fs::metadata(self.path(&ObjectName::Config));
            config.map_or(true, |metadata| platform::is_owner_only(&metadata))
        })
    }

    /// Options that write to a file and, if they create it, give it the right permissions.
    fn write_options(&self) -> OpenOptions {
        let mut options = OpenOptions::new();
        options.write(true);
        if self.is_owner_only() {
            platform::restrict_file(&mut options);
        }
        options
    }

    /// Creates the directories between the repository and `path`, but never the repository
    /// directory itself: if a share disappears, nothing may be created in its place.
    fn create_parents(&self, path: &Path) -> io::Result<()> {
        let parents: Vec<_> = path
            .ancestors()
            .skip(1)
            .take_while(|dir| *dir != self.root)
            .collect();
        let owner_only = self.is_owner_only();
        let mut parents = parents.into_iter().rev();
        parents.try_for_each(|dir| create_dir_if_absent(dir, owner_only))
    }

    /// The directories that lead to these files, from the repository directory on.
    fn directories_above(&self, names: &[ObjectName]) -> BTreeSet<PathBuf> {
        let mut directories = BTreeSet::new();
        for path in names.iter().map(|name| self.path(name)) {
            let above = path.ancestors().skip(1);
            let inside = above.take_while(|dir| dir.starts_with(&self.root));
            directories.extend(inside.map(Path::to_owned));
        }
        directories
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

/// Returns whether a directory exists, and an error if something else is there. A link counts as
/// something else, because it can lead out of the repository.
fn is_directory(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(ErrorKind::NotADirectory.into()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// No session creates directories in `tmp/`, so they are left alone.
fn remove_unless_directory(entry: &DirEntry) -> io::Result<()> {
    if entry.file_type()?.is_dir() {
        return Ok(());
    }
    fs::remove_file(entry.path())
}

fn create_dir_if_absent(path: &Path, owner_only: bool) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    if owner_only {
        platform::restrict_directory(&mut builder);
    }
    match builder.create(path) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

impl Storage for LocalStorage {
    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        let path = self.path(&ObjectName::Tmp(*id));
        self.create_parents(&path)?;
        let file = self.write_options().create_new(true).open(path)?;
        Ok(Box::new(file))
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
        fs::rename(self.path(&ObjectName::Tmp(*tmp)), &target)
    }

    fn sync_published(&self, name: &ObjectName) -> io::Result<()> {
        // Flushing needs write access on Windows; the content is not modified.
        let file = OpenOptions::new().write(true).open(self.path(name))?;
        file.sync_all()
    }

    fn sync_names(&self, names: &[ObjectName]) -> io::Result<()> {
        let directories = self.directories_above(names);
        let mut directories = directories.iter();
        directories.try_for_each(|dir| platform::sync_directory(dir))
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

    fn modified(&self, name: &ObjectName) -> io::Result<SystemTime> {
        fs::metadata(self.path(name))?.modified()
    }

    fn remove(&self, name: &ObjectName) -> io::Result<()> {
        fs::remove_file(self.path(name))
    }

    fn clear_tmp(&self) -> io::Result<()> {
        // A share that disappeared must not look like a repository without leftovers.
        fs::metadata(&self.root)?;
        let tmp = self.root.join("tmp");
        // Files of any name are removed, so a link must not lead out of the repository.
        if !is_directory(&tmp)? {
            return Ok(());
        }
        entries(&tmp)?.iter().try_for_each(remove_unless_directory)
    }

    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        self.take_lock(name, mode)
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

#[cfg(test)]
mod tests;
