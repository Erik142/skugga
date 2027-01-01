//! Disk images in regular files, read side. Restore targets are opened in `target_file`.

use std::fs::{self, File, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use skugga_repo::error::StorageOp;

use crate::Error;
use crate::paths;
use crate::source::{BlockSource, Provenance};
#[cfg(windows)]
use crate::target_file::outside::is_repository_file;

/// An image file, opened read-only.
#[derive(Debug)]
pub struct ImageFile {
    path: PathBuf,
    /// Its position is not used, because several threads read at once.
    file: File,
    opened_as: FileState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileState {
    len: u64,
    modified: SystemTime,
    /// Device, inode and change time. The latter cannot be set back.
    #[cfg(unix)]
    status: (u64, u64, i64, i64),
    /// The change time, which programs do not usually set back.
    #[cfg(windows)]
    changed: i64,
}

impl ImageFile {
    /// Refuses anything but a regular file or a link to one with [`Error::InvalidArgument`].
    pub fn open(path: &Path) -> Result<Self, Error> {
        paths::expect_file_path(path)?;
        // Opening a device can have effects, and opening a FIFO waits for a writer.
        expect_regular(&fs::metadata(path).map_err(source_failed)?)?;
        let file = File::open(path).map_err(source_failed)?;
        // The path may lead to something else by now.
        expect_regular(&file.metadata().map_err(source_failed)?)?;
        let opened_as = FileState::new(&file).map_err(source_failed)?;
        Ok(Self {
            path: path.to_owned(),
            file,
            opened_as,
        })
    }

    /// Refuses an image inside the repository directory with [`Error::InvalidArgument`]. Starting
    /// a session removes all files in `tmp/`, and would remove such an image with them.
    pub fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        let path = fs::canonicalize(&self.path).map_err(source_failed)?;
        let repository = fs::canonicalize(repository).map_err(list_failed)?;
        // The path does not tell if a mount, another share, a hard link or an open file such as
        // `/dev/stdin` leads there.
        let is_inside =
            path.starts_with(&repository) || is_repository_file(&self.file, &repository)?;
        if is_inside {
            return Err(Error::InvalidArgument {
                detail: "the image is inside the repository".into(),
            });
        }
        Ok(())
    }
}

impl BlockSource for ImageFile {
    fn size(&self) -> u64 {
        self.opened_as.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        // An image that was cut off has changed. That says more than where it now ends.
        read_exact_at(&self.file, offset, buf)
            .map_err(|error| self.check_unchanged().err().unwrap_or(error))
    }

    fn check_unchanged(&self) -> io::Result<()> {
        if FileState::new(&self.file)? != self.opened_as {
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

#[cfg(unix)]
fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}

/// Windows works through reads of the same handle one after the other.
#[cfg(windows)]
fn read_exact_at(file: &File, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        // It moves the position of the file, but does not read from there.
        match file.seek_read(buf, offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(len) => {
                buf = &mut buf[len..];
                offset += len as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

impl FileState {
    fn new(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            status: {
                use std::os::unix::fs::MetadataExt;
                let changed = (metadata.ctime(), metadata.ctime_nsec());
                (metadata.dev(), metadata.ino(), changed.0, changed.1)
            },
            #[cfg(windows)]
            changed: skugga_os::change_time(file)?,
        })
    }
}

/// Whether an open image is a file in `tmp/` of the repository, whatever path led to it.
#[cfg(unix)]
fn is_repository_file(image: &File, repository: &Path) -> Result<bool, Error> {
    let image = image.metadata().map_err(source_failed)?;
    is_entry_of(&image, &repository.join("tmp")).map_err(list_failed)
}

/// Whether an open file is one of those directly in `directory`. Links in the directory are not
/// followed.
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

const fn source_failed(source: io::Error) -> Error {
    Error::Source { offset: 0, source }
}

const fn list_failed(source: io::Error) -> Error {
    Error::Storage {
        op: StorageOp::List,
        source,
    }
}

fn expect_regular(metadata: &Metadata) -> Result<(), Error> {
    if metadata.is_file() {
        return Ok(());
    }
    Err(Error::InvalidArgument {
        detail: "the image is not a regular file".into(),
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

    #[test]
    fn image_file_is_read_by_several_threads() {
        const LEN: usize = 1 << 20;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("disk.img");
        // An odd factor gives each position another word.
        let words = (0..LEN as u32 / 4).map(|word| word.wrapping_mul(0x9e37_79b9).to_le_bytes());
        let bytes: Vec<u8> = words.flatten().collect();
        fs::write(&path, &bytes).unwrap();
        let image = ImageFile::open(&path).unwrap();

        let read_range = |thread: usize, step: usize| {
            let start = (thread * step * 7919 * 13) % LEN;
            let len = (step * 4099 % (64 << 10)).min(LEN - start);
            let mut read = vec![0; len];
            image.read_at(start as u64, &mut read).unwrap();
            assert!(read == bytes[start..start + len], "{start}, {len}");
            let beyond = image.read_at((LEN - 1) as u64, &mut [0; 2]);
            assert_eq!(beyond.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        };
        let read_ranges = |thread| (1..=1000).for_each(|step| read_range(thread, step));

        std::thread::scope(|scope| {
            let read_ranges = &read_ranges;
            (1..=8).for_each(|thread| drop(scope.spawn(move || read_ranges(thread))));
        });
    }
}
