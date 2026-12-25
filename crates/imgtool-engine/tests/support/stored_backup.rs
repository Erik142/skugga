//! A repository that holds the backup of one small image, to be restored to different paths.

#[path = "restore_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
pub mod restore_run;

use std::path::Path;

use imgtool_engine::Error;
use imgtool_engine::report::RestoreReport;
use imgtool_engine::source::MemorySource;
use imgtool_engine::target::BlockTarget;
use imgtool_engine::target_file::{Existing, TargetFile};
use imgtool_format::header::ObjectId;
use imgtool_repo::Repository;
use tempfile::TempDir;

use crate::backup_run::{new_repository, run};
use crate::images::{Image, SECTOR, noise};
use crate::restored_image::{Held, expected};
use restore_run::restore_quietly;

pub const CHUNK: usize = 64 << 10;

pub struct StoredBackup {
    /// The repository directory.
    pub root: TempDir,
    pub repository: Repository,
    pub id: ObjectId,
    /// What a restored image holds.
    pub image: Vec<u8>,
}

impl StoredBackup {
    pub fn new() -> Self {
        Self::of(Image::new(&[noise(1, 2 * CHUNK)]))
    }

    /// The partitions of the image are of an unknown type, so everything in them is stored.
    pub fn of(image: Image) -> Self {
        Self::first_in(new_repository(CHUNK), image)
    }

    /// Like [`of`](Self::of) in a repository that is still empty.
    pub fn first_in((root, repository): (TempDir, Repository), image: Image) -> Self {
        let held: Vec<_> = image.partitions.iter().map(|_| Held::All).collect();
        let expected = expected(&image, SECTOR, &held);
        let report = run(&MemorySource::new(image.bytes), &repository).unwrap();
        Self {
            root,
            repository,
            id: report.backup_id,
            image: expected,
        }
    }

    pub fn open(&self, path: &Path, existing: Existing) -> Result<TargetFile, Error> {
        TargetFile::open(path, self.root.path(), existing)
    }

    pub fn restore(&self, path: &Path, existing: Existing) -> Result<RestoreReport, Error> {
        self.restore_to(&mut self.open(path, existing)?)
    }

    pub fn restore_to(&self, target: &mut dyn BlockTarget) -> Result<RestoreReport, Error> {
        restore_quietly(&self.repository, &self.id, target)
    }
}
