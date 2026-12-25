//! Disk images in regular files, read side. Restore targets are opened in `target_file`.

use std::cell::RefCell;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use imgtool_repo::error::StorageOp;

use crate::Error;
use crate::source::{BlockSource, Provenance};

/// An image file, opened read-only.
#[derive(Debug)]
pub struct ImageFile {
    path: PathBuf,
    /// Reads move its position, so they must not overlap.
    file: RefCell<File>,
    opened_as: FileState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileState {
    len: u64,
    modified: SystemTime,
    /// Device, inode and change time. The latter cannot be set back.
    #[cfg(unix)]
    status: (u64, u64, i64, i64),
}

impl ImageFile {
    /// Refuses anything but a regular file or a link to one with [`Error::InvalidArgument`].
    pub fn open(path: &Path) -> Result<Self, Error> {
        let failed = |source| Error::Source { offset: 0, source };
        // Opening a device can have effects, and opening a FIFO waits for a writer.
        expect_regular(&fs::metadata(path).map_err(failed)?)?;
        let file = File::open(path).map_err(failed)?;
        // The path may lead to something else by now.
        let metadata = file.metadata().map_err(failed)?;
        expect_regular(&metadata)?;
        Ok(Self {
            path: path.to_owned(),
            file: RefCell::new(file),
            opened_as: FileState::new(&metadata).map_err(failed)?,
        })
    }

    /// Refuses an image inside the repository directory with [`Error::InvalidArgument`]. Starting
    /// a session removes all files in `tmp/`, and would remove such an image with them.
    pub fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        let source_failed = |source| Error::Source { offset: 0, source };
        let list_failed = |source| Error::Storage {
            op: StorageOp::List,
            source,
        };
        let path = fs::canonicalize(&self.path).map_err(source_failed)?;
        let repository = fs::canonicalize(repository).map_err(list_failed)?;
        // The path does not tell if a mount or an open file such as `/dev/stdin` leads there.
        let file = self.file.borrow().metadata().map_err(source_failed)?;
        let is_inside = path.starts_with(&repository)
            || is_entry_of(&file, &repository.join("tmp")).map_err(list_failed)?;
        if is_inside {
            return Err(Error::InvalidArgument {
                detail: "the image is inside the repository",
            });
        }
        Ok(())
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let mut file = self.file.borrow_mut();
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(buf)
    }
}

impl BlockSource for ImageFile {
    fn size(&self) -> u64 {
        self.opened_as.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        // An image that was cut off has changed. That says more than where it now ends.
        self.read_exact_at(offset, buf)
            .map_err(|error| self.check_unchanged().err().unwrap_or(error))
    }

    fn check_unchanged(&self) -> io::Result<()> {
        if FileState::new(&self.file.borrow().metadata()?)? != self.opened_as {
            return Err(io::Error::other(
                "the image changed while it was read; unmount it and try again",
            ));
        }
        Ok(())
    }

    fn provenance(&self) -> Provenance {
        Provenance::IMAGE_FILE
    }

    fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        Self::expect_outside(self, repository)
    }
}

impl FileState {
    fn new(metadata: &Metadata) -> io::Result<Self> {
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            status: {
                use std::os::unix::fs::MetadataExt;
                let changed = (metadata.ctime(), metadata.ctime_nsec());
                (metadata.dev(), metadata.ino(), changed.0, changed.1)
            },
        })
    }
}

/// Whether an open file is one of those directly in `directory`, whatever path led to it. Links
/// in the directory are not followed.
#[cfg(unix)]
fn is_entry_of(file: &Metadata, directory: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let entries = match fs::read_dir(directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        result => result?,
    };
    for entry in entries {
        match entry?.metadata() {
            Ok(entry) if (entry.dev(), entry.ino()) == (file.dev(), file.ino()) => return Ok(true),
            // A running session renames and removes its files.
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(false)
}

/// Windows (M3) needs the volume serial number and file index for this, which stable `std` does
/// not offer. Until then, only the path is checked there.
#[cfg(not(unix))]
fn is_entry_of(_: &Metadata, _: &Path) -> io::Result<bool> {
    Ok(false)
}

fn expect_regular(metadata: &Metadata) -> Result<(), Error> {
    if metadata.is_file() {
        return Ok(());
    }
    Err(Error::InvalidArgument {
        detail: "the image is not a regular file",
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn detects_changes_of_size_and_modification_time() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("disk.img");
        let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let write = |bytes: &[u8], modified| {
            fs::write(&path, bytes).unwrap();
            let file = File::options().write(true).open(&path).unwrap();
            file.set_modified(modified).unwrap();
        };
        write(&[1, 2, 3, 4], long_ago);

        let image = ImageFile::open(&path).unwrap();
        let mut bytes = [0; 2];
        image.read_at(2, &mut bytes).unwrap();
        assert_eq!(bytes, [3, 4]);
        let beyond = image.read_at(3, &mut bytes).unwrap_err();
        assert_eq!(beyond.kind(), io::ErrorKind::UnexpectedEof);
        image.check_unchanged().unwrap();

        write(&[1, 2, 3, 4], long_ago + Duration::from_secs(1));
        image.check_unchanged().unwrap_err();
        write(&[1, 2, 3], long_ago);
        image.check_unchanged().unwrap_err();
    }

    /// Sync and restore tools can put the modification time back after writing.
    #[cfg(unix)]
    #[test]
    fn detects_a_change_that_keeps_the_modification_time() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("disk.img");
        let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let write = |bytes: &[u8]| {
            fs::write(&path, bytes).unwrap();
            let file = File::options().write(true).open(&path).unwrap();
            file.set_modified(long_ago).unwrap();
        };
        write(&[1, 2, 3, 4]);
        let image = ImageFile::open(&path).unwrap();
        image.check_unchanged().unwrap();
        // The change time can have a granularity of some milliseconds.
        std::thread::sleep(Duration::from_millis(50));

        write(&[4, 3, 2, 1]);

        image.check_unchanged().unwrap_err();
    }
}
