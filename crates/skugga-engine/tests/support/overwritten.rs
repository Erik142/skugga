//! A backup that is restored over an older image, and what an interruption may leave of it.

use std::fs;
use std::path::PathBuf;

use skugga_engine::target_file::Existing;
use tempfile::TempDir;

use crate::images::{Image, noise};
use crate::restored_image::assert_same_image;
use crate::stored_backup::{CHUNK, StoredBackup};
use crate::tables::{Tables, tables_of};

pub struct Overwritten {
    pub backup: StoredBackup,
    /// Longer than the image in the backup.
    pub old: Vec<u8>,
    pub path: PathBuf,
    directory: TempDir,
}

/// What is at the path of a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Untouched,
    /// Without a valid primary partition table.
    Incomplete,
    Complete,
}

impl Overwritten {
    /// Two partitions with three data chunks and one, and a zero chunk after the first.
    pub fn new() -> Self {
        let mut content = noise(1, 4 * CHUNK);
        content[CHUNK..2 * CHUNK].fill(0);
        Self::of(Image::new(&[content, noise(2, CHUNK)]))
    }

    pub fn of(image: Image) -> Self {
        let directory = TempDir::new().unwrap();
        Self {
            backup: StoredBackup::of(image),
            old: Image::new(&[noise(1000, 7 * CHUNK)]).bytes,
            path: directory.path().join("disk.img"),
            directory,
        }
    }

    /// Puts the old image at the path.
    pub fn reset(&self) {
        fs::write(&self.path, &self.old).unwrap();
    }

    /// Fails if the target is in none of the allowed states.
    pub fn state(&self, case: &str) -> State {
        let found = fs::read(&self.path).unwrap_or_else(|error| panic!("{case}: {error}"));
        if found == self.old {
            return State::Untouched;
        }
        if found == self.backup.image {
            return State::Complete;
        }
        for image in [&self.old, &self.backup.image] {
            assert!(!tables_of(image, &found).primary, "{case}: looks complete");
        }
        State::Incomplete
    }

    /// Fails if a partition table of either image is in the target.
    pub fn assert_no_table(&self, case: &str) {
        let found = fs::read(&self.path).unwrap_or_else(|error| panic!("{case}: {error}"));
        for image in [&self.old, &self.backup.image] {
            assert_eq!(tables_of(image, &found), Tables::NONE, "{case}");
        }
    }

    /// Restores again, without interruption.
    pub fn repeat(&self, case: &str) {
        self.backup
            .restore(&self.path, Existing::Overwrite)
            .unwrap_or_else(|error| panic!("{case}: {error:?}"));
        assert_same_image(&fs::read(&self.path).unwrap(), &self.backup.image, case);
    }

    /// Changes if the file is deleted and created again.
    #[cfg(unix)]
    pub fn inode(&self) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&self.path).unwrap().ino()
    }

    /// Changes if the file is deleted and created again.
    #[cfg(windows)]
    pub fn inode(&self) -> skugga_os::FileId {
        skugga_os::file_id(&fs::File::open(&self.path).unwrap()).unwrap()
    }

    /// Where nothing is.
    pub fn absent(&self) -> PathBuf {
        self.directory.path().join("absent")
    }
}
