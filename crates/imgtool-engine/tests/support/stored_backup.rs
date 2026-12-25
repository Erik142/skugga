//! A repository that holds the backup of one small image, to be restored to different paths.

use std::path::Path;

use imgtool_engine::Error;
use imgtool_engine::report::RestoreReport;
use imgtool_engine::restore::restore;
use imgtool_engine::source::MemorySource;
use imgtool_engine::target_file::{Existing, TargetFile};
use imgtool_format::header::ObjectId;
use imgtool_repo::Repository;
use tempfile::TempDir;

use crate::backup_run::{new_repository, run};
use crate::images::{Image, SECTOR, noise};
use crate::restored_image::{Held, expected};

const CHUNK: usize = 64 << 10;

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
        let image = Image::new(&[noise(1, 2 * CHUNK)]);
        let expected = expected(&image, SECTOR, &[Held::All]);
        let (root, repository) = new_repository(CHUNK);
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

    pub fn restore_to(&self, target: &mut TargetFile) -> Result<RestoreReport, Error> {
        restore(&self.repository, &self.id, target)
    }
}
