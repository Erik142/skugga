//! Disk images to restore to. No other module of this crate opens a file for writing.
//!
//! The path comes from the user and can lead to a device, a link or a file that has other names.
//! What decides is therefore checked on the open file that is then written. Nothing is ever
//! written in the directory of the repository.

mod flush;
mod outside;
mod platform;

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::Error;
use crate::error::TargetOp;
use crate::target::{BlockTarget, DiskGeometry};
use flush::{Flushed, flush};
use platform::FileId;

/// What to do with a file that is already at the path of a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Existing {
    Refuse,
    Overwrite,
}

/// An image file. It is neither created nor changed until a restore starts to write. While this
/// exists, no other restore can use the file.
#[derive(Debug)]
pub struct TargetFile {
    /// Has no links in it.
    directory: PathBuf,
    name: OsString,
    repository: PathBuf,
    /// The file found at the path, until it is emptied.
    existing: Option<LockedFile>,
    /// `None` until [`BlockTarget::prepare`] has emptied or created the file.
    prepared: Option<LockedFile>,
    /// What [`BlockTarget::prepare`] set.
    len: u64,
}

impl TargetFile {
    /// Refuses anything but a new name in an existing directory, or a regular file without other
    /// names that may be overwritten, with [`Error::InvalidArgument`]. The same goes for
    /// everything that belongs to the repository in the directory `repository`, and for a target
    /// that another restore uses. If that cannot be determined, the target is refused with another
    /// error.
    ///
    /// On Unix only; elsewhere this gives [`Error::Unsupported`].
    pub fn open(path: &Path, repository: &Path, existing: Existing) -> Result<Self, Error> {
        platform::expect_supported()?;
        let (directory, name) = split(path)?;
        outside::expect_directory_outside(&directory, repository)?;
        let existing = find(&directory.join(name), existing)?;
        if let Some(file) = &existing {
            outside::expect_file_outside(&file.metadata()?, repository)?;
        }
        Ok(Self {
            directory,
            name: name.to_owned(),
            repository: repository.to_owned(),
            existing,
            prepared: None,
            len: 0,
        })
    }

    /// Removes the content of the file that was found at the path.
    fn empty(&self, file: &LockedFile, directory: &File) -> Result<(), Error> {
        // It can have been moved or got another name since it was opened.
        let opened = file.metadata()?;
        expect_single_name(&opened)?;
        let is_in_place = leads_to(&self.path(), &opened);
        if !is_in_place.map_err(Error::target(TargetOp::Examine))? {
            return Err(refused("the target was moved or replaced"));
        }
        // A file system that cannot flush is found out while the old content is still there.
        // The directory is flushed for a file that a killed restore created, too.
        let flushed =
            flush(&file.0, Flushed::Target).and_then(|()| flush(directory, Flushed::Directory));
        flushed.map_err(Error::target(TargetOp::Flush))?;
        file.0.set_len(0).map_err(Error::target(TargetOp::Discard))
    }

    /// Never opens what appeared at the path since it was checked.
    fn create(&self, directory: &File) -> Result<LockedFile, Error> {
        // Nothing is created if the file system cannot flush the name.
        flush(directory, Flushed::Directory).map_err(Error::target(TargetOp::Flush))?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        platform::restrict_to_owner(&mut options);
        let file = options
            .open(self.path())
            .map_err(|source| match source.kind() {
                ErrorKind::AlreadyExists => exists(),
                _ => Error::target(TargetOp::Create)(source),
            })?;
        // Another restore can have opened the new file already. It is not removed: the path is the
        // user's.
        let locked = LockedFile::new(file).and_then(|file| {
            // Before the content: the mode alone is to say who can read it.
            imgtool_os::remove_acl(&file.0).map_err(Error::target(TargetOp::Create))?;
            // Otherwise a power failure could take away the name of the file.
            flush(directory, Flushed::Directory).map_err(Error::target(TargetOp::Flush))?;
            Ok(file)
        });
        locked.map_err(incomplete)
    }

    fn path(&self) -> PathBuf {
        self.directory.join(&self.name)
    }

    fn file(&mut self) -> io::Result<&mut File> {
        let missing = || io::Error::other("the target was not prepared yet");
        let file = self.prepared.as_mut().ok_or_else(missing)?;
        Ok(&mut file.0)
    }

    /// The path must still lead to the file that was written, and no other name may.
    fn expect_unchanged(&mut self) -> io::Result<()> {
        let written = self.file()?.metadata()?;
        let is_unchanged = written.len() == self.len
            && platform::link_count(&written)? == 1
            && leads_to(&self.path(), &written)?;
        if !is_unchanged {
            return Err(io::Error::other(
                "another program changed, moved or removed the target while it was written",
            ));
        }
        Ok(())
    }
}

/// An open file that no other restore can lock. Other programs can still use it.
#[derive(Debug)]
struct LockedFile(File);

impl LockedFile {
    fn new(file: File) -> Result<Self, Error> {
        match file.try_lock() {
            Ok(()) => Ok(Self(file)),
            Err(TryLockError::WouldBlock) => Err(refused("the target is in use")),
            Err(TryLockError::Error(source)) => Err(Error::target(TargetOp::Lock)(source)),
        }
    }

    fn metadata(&self) -> Result<Metadata, Error> {
        self.0.metadata().map_err(Error::target(TargetOp::Examine))
    }
}

impl Drop for LockedFile {
    /// Closing the file would release the lock only once no copy of its descriptor is open, and
    /// a child process has one until it executes its program.
    fn drop(&mut self) {
        // The file is closed next, which is all that is left to do after an error.
        let _ = self.0.unlock();
    }
}

impl BlockTarget for TargetFile {
    fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        outside::expect_directory_outside(&self.directory, repository)?;
        match &self.existing {
            Some(file) => outside::expect_file_outside(&file.metadata()?, repository),
            None => Ok(()),
        }
    }

    fn prepare(&mut self, disk: DiskGeometry) -> Result<(), Error> {
        // The directory can have been moved, or replaced by a link, since it was checked.
        outside::expect_directory_outside(&self.directory, &self.repository)?;
        // Opened first, so that nothing is changed if this is not allowed.
        let directory = File::open(&self.directory).map_err(Error::target(TargetOp::Create))?;
        let file = match self.existing.take() {
            Some(file) => {
                self.empty(&file, &directory)?;
                file
            }
            None => self.create(&directory)?,
        };
        let resized = file.0.set_len(disk.len);
        resized.map_err(|source| incomplete(Error::target(TargetOp::SetLen)(source)))?;
        self.len = disk.len;
        self.prepared = Some(file);
        Ok(())
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        let file = self.file()?;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(bytes)
    }

    /// The file was emptied and then made larger, so what was not written reads as zeros and
    /// takes no space where the file system supports sparse files.
    fn write_zeros(&mut self, _: u64, _: u64) -> io::Result<()> {
        self.file().map(drop)
    }

    fn flush(&mut self) -> io::Result<()> {
        flush(self.file()?, Flushed::Target)?;
        self.expect_unchanged()
    }
}

fn incomplete(source: Error) -> Error {
    Error::IncompleteTarget {
        source: Box::new(source),
    }
}

/// The directory of a path, without links, and the name of the file in it.
fn split(path: &Path) -> Result<(PathBuf, &OsStr), Error> {
    let name = path.file_name().filter(|name| {
        // `Path` ignores what follows the name in `name/` and `name/.`, but the system does not.
        let path = path.as_os_str().as_encoded_bytes();
        path.ends_with(name.as_encoded_bytes())
    });
    let name = name.ok_or_else(|| refused("the target path does not end with a file name"))?;
    let directory = match path.parent() {
        Some(parent) if parent != Path::new("") => parent,
        _ => Path::new("."),
    };
    // Asked first, because `canonicalize` finds a directory in `file/..` on macOS.
    let found = fs::metadata(directory).map_err(directory_failed)?;
    if !found.is_dir() {
        return Err(no_directory());
    }
    Ok((resolve(directory, &found)?, name))
}

/// The path of a directory without links. `found` is what was at the path before.
fn resolve(directory: &Path, found: &Metadata) -> Result<PathBuf, Error> {
    let resolved = fs::canonicalize(directory).map_err(directory_failed)?;
    let is_same = leads_to(&resolved, found).map_err(Error::target(TargetOp::Examine))?;
    if !is_same {
        return Err(refused("the target path leads to another directory"));
    }
    Ok(resolved)
}

/// Whether a path, which is not followed if it is a link, is that of this file or directory.
fn leads_to(path: &Path, expected: &Metadata) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        result => Ok(FileId::of(&result?)? == FileId::of(expected)?),
    }
}

/// Opens the file at a path that may be overwritten, or returns `None` if nothing is there.
fn find(path: &Path, existing: Existing) -> Result<Option<LockedFile>, Error> {
    let found = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        result => result.map_err(Error::target(TargetOp::Examine))?,
    };
    // Opening a device can have effects.
    expect_regular(&found)?;
    match existing {
        Existing::Refuse => Err(exists()),
        Existing::Overwrite => open_existing(path, &found).map(Some),
    }
}

/// Opens and locks a file without changing it. `found` is what was at the path before.
fn open_existing(path: &Path, found: &Metadata) -> Result<LockedFile, Error> {
    let mut options = OpenOptions::new();
    options.write(true);
    platform::refuse_links_and_waiting(&mut options);
    let file = options.open(path).map_err(Error::target(TargetOp::Open))?;
    let file = LockedFile::new(file)?;

    let opened = file.metadata()?;
    expect_regular(&opened)?;
    expect_single_name(&opened)?;
    // The names in `/dev/fd` lead to files that are already open. Those keep their flags, such as
    // to write only at the end.
    let ids = FileId::of(&opened).and_then(|id| Ok((id, FileId::of(found)?)));
    let (opened, found) = ids.map_err(Error::target(TargetOp::Examine))?;
    if opened != found {
        return Err(refused("the target path leads to another file"));
    }
    Ok(file)
}

fn expect_regular(metadata: &Metadata) -> Result<(), Error> {
    if metadata.is_symlink() {
        return Err(refused("the target is a link"));
    }
    if !metadata.is_file() {
        return Err(refused("the target is not a regular file"));
    }
    Ok(())
}

fn expect_single_name(metadata: &Metadata) -> Result<(), Error> {
    match platform::link_count(metadata).map_err(Error::target(TargetOp::Examine))? {
        0 => Err(refused("the target was removed")),
        1 => Ok(()),
        _ => Err(refused("the target has several hard links")),
    }
}

fn directory_failed(source: io::Error) -> Error {
    match source.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => no_directory(),
        _ => Error::target(TargetOp::Examine)(source),
    }
}

const fn no_directory() -> Error {
    refused("the directory of the target does not exist")
}

const fn exists() -> Error {
    refused("the target exists")
}

const fn refused(detail: &'static str) -> Error {
    Error::InvalidArgument { detail }
}

#[cfg(all(test, unix))]
mod tests;
