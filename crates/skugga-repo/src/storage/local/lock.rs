//! The lock files of a repository directory.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::SystemTime;

use super::{LocalStorage, is_directory, platform};
use crate::storage::{LockHandle, LockMode, LockName};

/// The writer lock file is empty, or holds the byte that [`LockHandle::confirm`] writes. In a
/// longer file, that write would destroy something.
const MAX_WRITER_LOCK_LEN: u64 = 1;

impl LocalStorage {
    pub(super) fn take_lock(
        &self,
        name: LockName,
        mode: LockMode,
    ) -> io::Result<Option<Box<dyn LockHandle>>> {
        is_directory(&self.root.join("locks"))?;
        let readers = self.resolve("locks/readers");
        let path = match name {
            LockName::Writer => self.resolve("locks/writer"),
            LockName::Readers => readers.clone(),
        };
        let open_writable = || self.open_writable_lock(&path);
        let file = match mode {
            LockMode::Shared => open_shared_lock(&path, open_writable)?,
            LockMode::Exclusive => Some(open_writable()?),
        };
        let Some(file) = file else {
            return Ok(Some(Box::new(NoLock)));
        };
        let max_len = match name {
            LockName::Writer => MAX_WRITER_LOCK_LEN,
            // Nothing is ever written to it.
            LockName::Readers => u64::MAX,
        };
        expect_lock_file(&file, max_len)?;
        let Some(held) = HeldLock::try_new(file, mode)? else {
            return Ok(None);
        };
        if name == LockName::Writer {
            self.create_file_if_absent(&readers)?;
        }
        Ok(Some(Box::new(held)))
    }

    /// Opens a lock file for writing, and creates it if it does not exist.
    fn open_writable_lock(&self, path: &Path) -> io::Result<File> {
        self.create_parents(path)?;
        let mut options = self.write_options();
        platform::refuse_links(&mut options);
        // Created separately, because only a new file loses what it inherited.
        if fs::symlink_metadata(path).is_err() {
            self.create_file_if_absent(path)?;
        }
        options.read(true).create(true).truncate(false).open(path)
    }

    fn create_file_if_absent(&self, path: &Path) -> io::Result<()> {
        match self.write_options().create_new(true).open(path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
            result => result.and_then(|file| self.restrict(&file)),
        }
    }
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
    let mut options = OpenOptions::new();
    platform::refuse_links(&mut options);
    let result = match options.read(true).open(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => create(),
        result => result,
    };
    match result {
        Err(error) if error.kind() == ErrorKind::ReadOnlyFilesystem => Ok(None),
        result => result.map(Some),
    }
}

/// Checks an open lock file. The path may lead to a device, or be a hard link to the file of
/// another program.
fn expect_lock_file(file: &File, max_len: u64) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > max_len {
        let detail = "the lock file is not a regular file or is too long";
        return Err(io::Error::new(ErrorKind::InvalidData, detail));
    }
    Ok(())
}

/// Stands for a shared lock that a read-only file system has no file for.
struct NoLock;

impl LockHandle for NoLock {
    fn confirm(&mut self) -> io::Result<()> {
        Err(ErrorKind::ReadOnlyFilesystem.into())
    }

    fn check(&self) -> io::Result<()> {
        Ok(())
    }

    fn modified(&self) -> io::Result<SystemTime> {
        Err(ErrorKind::ReadOnlyFilesystem.into())
    }
}

/// An open lock file that is locked.
struct HeldLock(File);

impl HeldLock {
    /// Returns `None` if another holder prevents it.
    fn try_new(file: File, mode: LockMode) -> io::Result<Option<Self>> {
        let result = match mode {
            LockMode::Shared => file.try_lock_shared(),
            LockMode::Exclusive => file.try_lock(),
        };
        match result {
            Ok(()) => Ok(Some(Self(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }
}

impl Drop for HeldLock {
    /// Closing the file would release the lock only once no copy of its descriptor is open, and
    /// a child process has one until it executes its program.
    fn drop(&mut self) {
        // The file is closed next, which is all that is left to do after an error.
        let _ = self.0.unlock();
    }
}

impl LockHandle for HeldLock {
    fn confirm(&mut self) -> io::Result<()> {
        let Self(file) = self;
        expect_lock_file(file, MAX_WRITER_LOCK_LEN)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&[0])?;
        super::flush::flush(file)
    }

    fn check(&self) -> io::Result<()> {
        // Reading would not do: on Windows, it can succeed after the server closed the file.
        self.0.metadata().map(drop)
    }

    fn modified(&self) -> io::Result<SystemTime> {
        self.0.metadata()?.modified()
    }
}

#[cfg(test)]
mod tests;
