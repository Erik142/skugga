//! Disk images in regular files. No other module of this crate opens files.

use std::cell::RefCell;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::SystemTime;

use crate::Error;
use crate::source::BlockSource;

/// An image file, opened read-only.
#[derive(Debug)]
pub struct ImageFile {
    /// Reads move its position, so they must not overlap.
    file: RefCell<File>,
    opened_as: FileState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileState {
    len: u64,
    modified: SystemTime,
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
            file: RefCell::new(file),
            opened_as: FileState::new(&metadata).map_err(failed)?,
        })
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
}

impl FileState {
    fn new(metadata: &Metadata) -> io::Result<Self> {
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified()?,
        })
    }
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
        write(&[1, 2, 3, 4], long_ago);
        image.check_unchanged().unwrap();
    }
}
