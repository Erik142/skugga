//! Disk images to restore to. No other module of this crate opens a file for writing.
//!
//! The path comes from the user and can lead to a device, a link or a file that has other names.
//! What decides is therefore checked on the open file that is then written. Nothing is ever
//! written in the directory of the repository.

mod outside;
mod platform;

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::Error;
use crate::target::BlockTarget;
use platform::FileId;

/// What to do with a file that is already at the path of a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Existing {
    Refuse,
    Overwrite,
}

/// An image file. It is neither created nor changed until a restore starts to write.
#[derive(Debug)]
pub struct TargetFile {
    /// Has no links in it.
    directory: PathBuf,
    name: OsString,
    repository: PathBuf,
    /// The file found at the path, until it is discarded.
    existing: Option<File>,
    /// `None` until [`BlockTarget::discard`] has emptied or created the file.
    discarded: Option<File>,
}

impl TargetFile {
    /// Refuses anything but a new name in an existing directory, or a regular file without other
    /// names that may be overwritten, with [`Error::InvalidArgument`]. The same goes for
    /// everything that belongs to the repository in the directory `repository`. If that cannot
    /// be determined, the target is refused with another error.
    ///
    /// On Unix only; elsewhere this gives [`Error::Unsupported`].
    pub fn open(path: &Path, repository: &Path, existing: Existing) -> Result<Self, Error> {
        platform::expect_supported()?;
        let (directory, name) = split(path)?;
        outside::expect_directory_outside(&directory, repository)?;
        let existing = find(&directory.join(name), existing)?;
        if let Some(file) = &existing {
            outside::expect_file_outside(&file.metadata().map_err(failed)?, repository)?;
        }
        Ok(Self {
            directory,
            name: name.to_owned(),
            repository: repository.to_owned(),
            existing,
            discarded: None,
        })
    }

    /// Never opens what appeared at the path since it was checked.
    fn create(&self) -> Result<File, Error> {
        // The directory can have been moved, or replaced by a link, since then.
        outside::expect_directory_outside(&self.directory, &self.repository)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        platform::restrict_to_owner(&mut options);
        options
            .open(self.directory.join(&self.name))
            .map_err(|source| match source.kind() {
                ErrorKind::AlreadyExists => exists(),
                _ => failed(source),
            })
    }

    fn file(&mut self) -> io::Result<&mut File> {
        let missing = || io::Error::other("the target was not discarded yet");
        self.discarded.as_mut().ok_or_else(missing)
    }
}

impl BlockTarget for TargetFile {
    fn discard(&mut self) -> Result<(), Error> {
        let file = match self.existing.take() {
            Some(file) => {
                // It can have got another name since it was opened.
                expect_single_name(&file.metadata().map_err(failed)?)?;
                file.set_len(0).map_err(failed)?;
                file
            }
            None => self.create()?,
        };
        self.discarded = Some(file);
        Ok(())
    }

    fn set_len(&mut self, len: u64) -> io::Result<()> {
        self.file()?.set_len(len)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        let file = self.file()?;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file()?.sync_all()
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
    if !fs::metadata(directory).map_err(directory_failed)?.is_dir() {
        return Err(no_directory());
    }
    let directory = fs::canonicalize(directory).map_err(directory_failed)?;
    Ok((directory, name))
}

/// Opens the file at a path that may be overwritten, or returns `None` if nothing is there.
fn find(path: &Path, existing: Existing) -> Result<Option<File>, Error> {
    let found = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        result => result.map_err(failed)?,
    };
    // Opening a device can have effects.
    expect_regular(&found)?;
    match existing {
        Existing::Refuse => Err(exists()),
        Existing::Overwrite => open_existing(path, &found).map(Some),
    }
}

/// Opens a file without changing it. `found` is what was at the path before.
fn open_existing(path: &Path, found: &Metadata) -> Result<File, Error> {
    let mut options = OpenOptions::new();
    options.write(true);
    platform::refuse_links_and_waiting(&mut options);
    let file = options.open(path).map_err(failed)?;

    let opened = file.metadata().map_err(failed)?;
    expect_regular(&opened)?;
    expect_single_name(&opened)?;
    // The names in `/dev/fd` lead to files that are already open. Those keep their flags, such as
    // to write only at the end.
    if FileId::of(&opened).map_err(failed)? != FileId::of(found).map_err(failed)? {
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
    match platform::link_count(metadata).map_err(failed)? {
        0 => Err(refused("the target was removed")),
        1 => Ok(()),
        _ => Err(refused("the target has several hard links")),
    }
}

fn directory_failed(source: io::Error) -> Error {
    match source.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => no_directory(),
        _ => failed(source),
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

/// For everything but writing at an offset.
const fn failed(source: io::Error) -> Error {
    Error::Target { offset: 0, source }
}

#[cfg(all(test, unix))]
mod tests;
