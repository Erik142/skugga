//! A backup of a disk, to be restored to a [`FakeTargetDisk`].

use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::progress::Progress;
use skugga_engine::report::RestoreReport;
use skugga_engine::restore::{DiskRestore, restore_to_disk};
use skugga_engine::source::MemorySource;
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use tempfile::TempDir;

use crate::backup_run::{new_repository, run};
use crate::fake_target_disk::FakeTargetDisk;
use crate::images::{Image, noise};
use crate::ntfs_partition::NtfsPartition;
use crate::restored_image::{Held, expected};

pub const CHUNK: usize = 64 << 10;
pub const MIB: usize = 1 << 20;
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";

/// The backup of a disk with a partition that is stored in full and an NTFS volume.
pub struct Stored {
    pub root: TempDir,
    pub repository: Repository,
    pub id: ObjectId,
    pub source: Vec<u8>,
    /// 1 for each byte of a used unit or a partition table.
    pub used: Vec<u8>,
}

impl Stored {
    pub fn new(sector_size: usize) -> Self {
        let other = noise(1, MIB + 3 * CHUNK + sector_size);
        let volume = NtfsPartition {
            sector_size,
            cluster_size: 4096,
            clusters: 768,
            tail: sector_size,
            flags: 0,
        };
        // A chunk has 16 clusters. Some are used in part, some are zero and some are unused.
        let bitmap = (0..96).map(|byte| match byte {
            20..24 => 0xFF,
            40..60 => 0,
            _ => 0x5A,
        });
        let volume = volume.build(bitmap.collect(), &[160..192, 200..203]);
        let parts = [([1; 16], other), (BASIC_DATA, volume.bytes)];
        let image = Image::with_types(sector_size, &parts);
        let units = Held::Units {
            size: 4096,
            used: volume.used,
        };
        let held = [Held::All, units];
        let marked = Image {
            bytes: vec![1; image.bytes.len()],
            partitions: image.partitions.clone(),
        };
        let (root, repository) = new_repository(CHUNK);
        let source = image.bytes.clone();
        let report = run(&MemorySource::new(image.bytes), &repository).unwrap();
        Self {
            root,
            repository,
            id: report.backup_id,
            source,
            used: expected(&marked, sector_size, &held),
        }
    }

    /// As large as the source, with other content.
    pub fn disk(&self, sector_size: usize) -> FakeTargetDisk {
        FakeTargetDisk::new(self.source.len(), sector_size)
    }

    pub fn restore(&self, disk: &mut FakeTargetDisk) -> Result<RestoreReport, Error> {
        self.restore_with(disk, true, false)
    }

    pub fn restore_with(
        &self,
        disk: &mut FakeTargetDisk,
        overwrite: bool,
        read_back: bool,
    ) -> Result<RestoreReport, Error> {
        let control = Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        };
        let to = DiskRestore {
            authorise: || Ok(disk),
            overwrite,
            read_back,
            notice: &|_| {},
        };
        restore_to_disk(&self.repository, &self.id, to, &control)
    }
}

/// With overwriting.
pub fn restore_from(
    repository: &Repository,
    backup: &ObjectId,
    disk: &mut FakeTargetDisk,
    cancel: &CancelToken,
) -> Result<RestoreReport, Error> {
    let control = Control {
        progress: &|_: Progress| {},
        cancel,
    };
    let to = DiskRestore {
        authorise: || Ok(disk),
        overwrite: true,
        read_back: false,
        notice: &|_| {},
    };
    restore_to_disk(repository, backup, to, &control)
}
