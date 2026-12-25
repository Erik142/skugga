//! Disk images to restore to. No other module of this crate opens a file for writing.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::Error;
use crate::target::BlockTarget;

/// An image file that does not exist until a restore starts to write.
#[derive(Debug)]
pub struct TargetFile {
    path: PathBuf,
    /// `None` until [`BlockTarget::discard`] has created the file.
    file: Option<File>,
}

impl TargetFile {
    /// Refuses a path that exists with [`Error::InvalidArgument`]. Creates nothing.
    pub fn open(path: &Path) -> Result<Self, Error> {
        // A link that leads to nothing exists too.
        match fs::symlink_metadata(path) {
            Ok(_) => Err(exists()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self {
                path: path.to_owned(),
                file: None,
            }),
            Err(source) => Err(Error::Target { offset: 0, source }),
        }
    }

    fn file(&mut self) -> io::Result<&mut File> {
        let missing = || io::Error::other("the target was not created yet");
        self.file.as_mut().ok_or_else(missing)
    }
}

impl BlockTarget for TargetFile {
    fn discard(&mut self) -> Result<(), Error> {
        // Never opens what appeared at the path since it was checked.
        let file = File::create_new(&self.path).map_err(|source| match source.kind() {
            ErrorKind::AlreadyExists => exists(),
            _ => Error::Target { offset: 0, source },
        })?;
        self.file = Some(file);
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

const fn exists() -> Error {
    Error::InvalidArgument {
        detail: "the target exists",
    }
}
