//! Storage in a directory: a local disk, a mounted share or a UNC path.

mod flush;
mod lock;
mod platform;

use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, DirEntry, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use skugga_format::header::ObjectId;

use flush::{flush, name_path};

use super::{
    ListedObject, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile, Storage,
    TmpFile, leave_if_held,
};
use crate::error::{Error, StorageOp};

const NOT_A_DIRECTORY: Error = Error::InvalidArgument {
    detail: "the path of the repository is not a directory",
};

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
                create_root(&root, owner_only)?;
                fs::read_dir(&root)
            }
            result => result,
        };
        let mut entries = entries.map_err(|source| match source.kind() {
            ErrorKind::NotADirectory => NOT_A_DIRECTORY,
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

    /// Flushes the directory that holds the repository directory.
    pub(crate) fn sync_own_name(&self) -> io::Result<()> {
        let parent = self.root.parent().filter(|it| !it.as_os_str().is_empty());
        platform::sync_directory(parent.unwrap_or(Path::new(".")))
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

    /// Removes what a new file or directory inherited, if only the owner gets access.
    fn restrict(&self, file: &File) -> io::Result<()> {
        if self.is_owner_only() {
            skugga_os::remove_acl(file)?;
        }
        Ok(())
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

    /// The directories between the repository and `path`, from the outer to the inner one.
    fn parents<'p>(&self, path: &'p Path) -> impl Iterator<Item = &'p Path> {
        let above = path.ancestors().skip(1);
        let parents: Vec<_> = above.take_while(|dir| *dir != self.root).collect();
        parents.into_iter().rev()
    }

    /// Creates the directories between the repository and `path`, but never the repository
    /// directory itself: if a share disappears, nothing may be created in its place.
    fn create_parents(&self, path: &Path) -> io::Result<()> {
        let owner_only = self.is_owner_only();
        self.parents(path).try_for_each(|dir| {
            create_dir_if_absent(dir, owner_only)?;
            is_directory(dir).map(drop)
        })
    }

    /// Fails if a link leads to `path`, which can then lie in another repository.
    fn refuse_links_above(&self, path: &Path) -> io::Result<()> {
        self.parents(path)
            .try_for_each(|dir| is_directory(dir).map(drop))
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

    /// The entries whose names match the pattern for this kind.
    fn named(&self, kind: ObjectKind) -> io::Result<Vec<(ObjectName, Metadata)>> {
        // A share that disappeared must not look like a repository without files.
        fs::metadata(&self.root)?;
        self.described(self.candidates(kind)?, kind)
    }

    /// Those of the entries that are still there and whose names match.
    fn described(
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
fn is_absent(error: &io::Error) -> bool {
    // `ENOENT` and `ERROR_FILE_NOT_FOUND`. `ErrorKind::NotFound` is wider on Windows.
    error.raw_os_error() == Some(2)
}

/// Creates the absent repository directory itself.
fn create_root(root: &Path, owner_only: bool) -> Result<(), Error> {
    // Windows reports a path below a file as absent.
    if root.ancestors().skip(1).any(Path::is_file) {
        return Err(NOT_A_DIRECTORY);
    }
    create_dir_if_absent(root, owner_only)
        .map_err(|source| Error::storage(StorageOp::CreateDirectory, source))
}

/// The entries of a directory; none if it does not exist. A link to one is refused, because what
/// is found can be deleted.
fn entries(directory: &Path) -> io::Result<Vec<DirEntry>> {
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

/// Returns whether a directory exists, and an error if something else is there. A link counts as
/// something else, because it can lead out of the repository.
fn is_directory(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => {
            let detail = format!("{} is a link or a file, not a directory", path.display());
            Err(io::Error::new(ErrorKind::NotADirectory, detail))
        }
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
        Ok(()) if owner_only => platform::remove_directory_acl(path),
        result => result,
    }
}

impl Storage for LocalStorage {
    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        let path = self.path(&ObjectName::Tmp(*id));
        self.create_parents(&path)?;
        let file = self.write_options().create_new(true).open(&path);
        let file = file.and_then(|file| self.restrict(&file).map(|()| file));
        Ok(Box::new(name_path(file, &path)?))
    }

    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        let target = self.path(name);
        self.create_parents(&target)?;
        // A rename may replace its target, and this check does not prevent that by itself. The
        // caller's writer lock keeps other processes from taking the name in between.
        match fs::symlink_metadata(&target) {
            Ok(_) => return Err(ErrorKind::AlreadyExists.into()),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return name_path(Err(error), &target),
        }
        let renamed = fs::rename(self.path(&ObjectName::Tmp(*tmp)), &target);
        name_path(renamed, &target)
    }

    fn sync_published(&self, name: &ObjectName) -> io::Result<()> {
        // Flushing needs write access on Windows; the content is not modified.
        let path = self.path(name);
        let file = OpenOptions::new().write(true).open(&path);
        name_path(file.and_then(|file| flush(&file)), &path)
    }

    fn sync_names(&self, names: &[ObjectName]) -> io::Result<()> {
        let directories = self.directories_above(names);
        // The repository directory itself may be a link.
        let mut inside = directories.iter().filter(|dir| **dir != self.root);
        inside.try_for_each(|dir| is_directory(dir).map(drop))?;
        let mut directories = directories.iter();
        directories.try_for_each(|dir| name_path(platform::sync_directory(dir), dir))
    }

    fn open_read(&self, name: &ObjectName) -> io::Result<Box<dyn ReadFile>> {
        let path = self.path(name);
        Ok(Box::new(name_path(File::open(&path), &path)?))
    }

    fn list(&self, kind: ObjectKind) -> io::Result<Vec<ListedObject>> {
        let named = self.named(kind)?.into_iter();
        let files = named.filter(|(_, metadata)| metadata.is_file());
        let files = files.map(|(name, metadata)| ListedObject {
            name,
            len: metadata.len(),
        });
        Ok(files.collect())
    }

    fn list_irregular(&self, kind: ObjectKind) -> io::Result<Vec<ObjectName>> {
        let named = self.named(kind)?.into_iter();
        let others = named.filter(|(_, metadata)| !metadata.is_file());
        Ok(others.map(|(name, _)| name).collect())
    }

    fn has_manifest_directory(&self) -> io::Result<bool> {
        self.root.join("manifests").try_exists()
    }

    fn len(&self, name: &ObjectName) -> io::Result<u64> {
        let path = self.path(name);
        match fs::metadata(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                // The file is not gone if only the place that a link leads to is.
                self.refuse_links_above(&path)?;
                name_path(Err(error), &path)
            }
            result => Ok(name_path(result, &path)?.len()),
        }
    }

    fn modified(&self, name: &ObjectName) -> io::Result<SystemTime> {
        let path = self.path(name);
        name_path(fs::metadata(&path).and_then(|it| it.modified()), &path)
    }

    fn remove(&self, name: &ObjectName) -> io::Result<()> {
        let path = self.path(name);
        self.refuse_links_above(&path)?;
        name_path(fs::remove_file(&path), &path)
    }

    fn clear_tmp(&self) -> io::Result<()> {
        // A share that disappeared must not look like a repository without leftovers.
        fs::metadata(&self.root)?;
        let leftovers = entries(&self.root.join("tmp"))?;
        leftovers.iter().try_for_each(|entry| {
            let removed = leave_if_held(remove_unless_directory(entry));
            name_path(removed, &entry.path())
        })
    }

    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        name_path(self.take_lock(name, mode), &self.root.join("locks"))
    }
}

impl TmpFile for File {
    fn sync(&mut self) -> io::Result<()> {
        flush(self)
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
