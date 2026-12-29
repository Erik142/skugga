//! File identity, link counts and open flags, which `std` only offers for each operating system.

use std::fs::{File, Metadata};
use std::io;
use std::path::Path;

#[cfg(unix)]
pub(super) use unix::*;
#[cfg(windows)]
pub(super) use windows::*;

/// What an open file is, or what a path leads to.
#[derive(Debug)]
pub(super) struct Examined {
    pub(super) metadata: Metadata,
    pub(super) id: FileId,
}

pub(super) fn examine(file: &File) -> io::Result<Examined> {
    look(file)?.identified()
}

pub(super) fn examine_path(path: &Path, links: Links) -> io::Result<Examined> {
    look_at(path, links)?.identified()
}

/// Like [`Examined`], but the identity is an error of its own, which is `Unsupported` if the file
/// system gives none.
pub(super) struct Found {
    pub(super) metadata: Metadata,
    pub(super) id: io::Result<FileId>,
}

impl Found {
    fn new(metadata: Metadata, id: io::Result<FileId>) -> Self {
        #[cfg(test)]
        let id = id.and_then(|id| fault::check(id).map(|()| id));
        Self { metadata, id }
    }

    fn identified(self) -> io::Result<Examined> {
        let (metadata, id) = (self.metadata, self.id?);
        Ok(Examined { metadata, id })
    }
}

/// What to do if the last part of a path is a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Links {
    Follow,
    /// Look at the link itself.
    Keep,
}

#[cfg(unix)]
mod unix {
    use std::ffi::OsStr;
    use std::fs::{self, File, Metadata, OpenOptions};
    use std::io;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::Path;

    use super::{Found, Links};

    // `O_NOFOLLOW` and `O_NONBLOCK`, which `std` does not export. On a platform without values
    // here this does not compile, instead of following links.
    #[cfg(target_vendor = "apple")]
    const NO_FOLLOW: i32 = 0x100;
    #[cfg(target_vendor = "apple")]
    const NON_BLOCKING: i32 = 0x4;
    #[cfg(all(
        any(target_os = "linux", target_os = "android"),
        any(target_arch = "x86_64", target_arch = "x86", target_arch = "riscv64")
    ))]
    const NO_FOLLOW: i32 = 0o400_000;
    #[cfg(all(
        any(target_os = "linux", target_os = "android"),
        any(target_arch = "aarch64", target_arch = "arm")
    ))]
    const NO_FOLLOW: i32 = 0o100_000;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const NON_BLOCKING: i32 = 0o4_000;

    /// Which file or directory something is, whatever path led to it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in super::super) struct FileId {
        device: u64,
        inode: u64,
    }

    pub(in super::super) fn look(file: &File) -> io::Result<Found> {
        Ok(found(file.metadata()?))
    }

    pub(in super::super) fn look_at(path: &Path, links: Links) -> io::Result<Found> {
        Ok(found(match links {
            Links::Follow => fs::metadata(path)?,
            Links::Keep => fs::symlink_metadata(path)?,
        }))
    }

    fn found(metadata: Metadata) -> Found {
        let id = FileId {
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        Found::new(metadata, Ok(id))
    }

    /// How many names a file has.
    pub(in super::super) fn link_count(file: &File) -> io::Result<u64> {
        Ok(file.metadata()?.nlink())
    }

    pub(in super::super) fn is_regular(metadata: &Metadata) -> bool {
        metadata.is_file()
    }

    /// Whether this can only be the name of a file in a directory.
    pub(in super::super) const fn is_file_name(_: &OsStr) -> bool {
        true
    }

    /// Makes opening fail if the last part of the path is a link, and not wait for the other end
    /// of a FIFO.
    pub(in super::super) fn refuse_links_and_waiting(options: &mut OpenOptions) {
        options.custom_flags(NO_FOLLOW | NON_BLOCKING);
    }

    /// Gives nobody but the owner access to a file that is created.
    pub(in super::super) fn restrict_to_owner(options: &mut OpenOptions) {
        options.mode(0o600);
    }

    /// Opens a directory to flush it.
    pub(in super::super) fn open_directory(path: &Path) -> io::Result<File> {
        File::open(path)
    }

    /// Does nothing: every file can have ranges that take no space, if the file system has them.
    pub(in super::super) const fn make_sparse(_: &File) {}
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsStr;
    use std::fs::{File, Metadata, OpenOptions};
    use std::io;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::path::Path;

    pub(in super::super) use skugga_os::FileId;

    use super::{Found, Links, identity_failed};

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    /// Without this, a directory cannot be opened.
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    /// Opens a link itself.
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    pub(in super::super) fn look(file: &File) -> io::Result<Found> {
        let metadata = file.metadata()?;
        let id = skugga_os::file_id(file).map_err(identity_failed);
        Ok(Found::new(metadata, id))
    }

    /// Opens the file without access to its content. So neither the lock of a restore nor another
    /// program that has the file open is in the way.
    pub(in super::super) fn look_at(path: &Path, links: Links) -> io::Result<Found> {
        let flags = match links {
            Links::Follow => FILE_FLAG_BACKUP_SEMANTICS,
            Links::Keep => FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let mut options = OpenOptions::new();
        look(&options.access_mode(0).custom_flags(flags).open(path)?)
    }

    /// How many names a file has.
    pub(in super::super) fn link_count(file: &File) -> io::Result<u64> {
        skugga_os::link_count(file).map(u64::from)
    }

    /// What was opened with [`refuse_links_and_waiting`] is the reparse point itself, whose
    /// content belongs to the driver that made it. `std` only recognises those that are links.
    pub(in super::super) fn is_regular(metadata: &Metadata) -> bool {
        metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }

    /// Whether this can only be the name of a file in a directory. `C:name` is in the current
    /// directory of that drive, wherever it is appended, and `name:stream` is a part of a file
    /// that can have any number of names.
    pub(in super::super) fn is_file_name(name: &OsStr) -> bool {
        !name.as_encoded_bytes().contains(&b':')
    }

    /// Makes opening a link open the link itself, which is then not a regular file.
    pub(in super::super) fn refuse_links_and_waiting(options: &mut OpenOptions) {
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    /// Does nothing: the access control list of the directory decides who has access.
    pub(in super::super) fn restrict_to_owner(_: &mut OpenOptions) {}

    /// Opens a directory to flush it, which needs write access.
    pub(in super::super) fn open_directory(path: &Path) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        options.open(path)
    }

    /// Makes ranges that are never written take no space.
    pub(in super::super) fn make_sparse(file: &File) {
        // A file system without sparse files writes zeros instead, which read the same.
        let _ = skugga_os::set_sparse(file);
    }
}

/// `skugga_os::file_id` calls every failure `Unsupported`. It is only that if the file system does
/// not know the query; otherwise what matters is why it failed, such as a share that is gone.
#[cfg(any(windows, test))]
fn identity_failed(error: io::Error) -> io::Error {
    // `ERROR_INVALID_FUNCTION`, `ERROR_NOT_SUPPORTED`, `ERROR_INVALID_PARAMETER` and
    // `ERROR_INVALID_LEVEL`.
    const UNKNOWN_QUERY: [i32; 4] = [1, 50, 87, 124];
    let is_unknown = |cause: &io::Error| {
        let code = cause.raw_os_error();
        code.is_some_and(|code| UNKNOWN_QUERY.contains(&code))
    };
    match error.downcast::<io::Error>() {
        Ok(cause) if is_unknown(&cause) => io::Error::new(io::ErrorKind::Unsupported, cause),
        Ok(cause) => cause,
        // An answer that identifies nothing.
        Err(error) => error,
    }
}

/// A file or directory that cannot be examined.
#[cfg(test)]
pub(super) mod fault {
    use std::cell::Cell;
    use std::io;

    use super::FileId;

    /// Which one, and the error.
    type Failing = (FileId, fn() -> io::Error);

    thread_local! {
        pub(crate) static FAILING: Cell<Option<Failing>> = const { Cell::new(None) };
    }

    pub(super) fn check(id: FileId) -> io::Result<()> {
        match FAILING.get() {
            Some((failing, error)) if failing == id => Err(error()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use super::*;

    #[test]
    fn only_an_unknown_query_means_that_there_is_no_identity() {
        let failed = |code| {
            let cause = io::Error::from_raw_os_error(code);
            identity_failed(io::Error::new(ErrorKind::Unsupported, cause))
        };

        for code in [1, 50, 87, 124] {
            assert_eq!(failed(code).kind(), ErrorKind::Unsupported, "{code}");
        }
        // Access denied, and what a lost share answers.
        for code in [5, 53, 59, 64, 67] {
            assert_eq!(failed(code).raw_os_error(), Some(code));
        }
        let no_id = io::Error::new(ErrorKind::Unsupported, "no file id");
        assert_eq!(identity_failed(no_id).kind(), ErrorKind::Unsupported);
    }
}
