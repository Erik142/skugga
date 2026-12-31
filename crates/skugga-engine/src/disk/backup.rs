//! The backup of a disk.

use std::num::NonZeroUsize;
use std::time::Instant;

use skugga_format::manifest::SourceKind;
use skugga_repo::Repository;

use super::plan::{Treatment, decide, plan};
use super::snapshot::SnapshotSet;
use super::source::SnapshotSource;
use super::{DiskDescription, SnapshotProvider, SourceDisk};
use crate::Error;
use crate::backup::{Accepted, Control, backup_info};
use crate::layout::DiskLayout;
use crate::report::Report;

/// Larger ones are not believed.
const MAX_PHYSICAL_SECTOR_SIZE: u32 = 1 << 20;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiskBackupOptions {
    /// Shown when backups are listed. Up to 1 KiB. If it is empty, the model of the disk is used.
    pub label: String,
}

/// A backup of a disk with a GPT, whose volumes may be in use.
#[derive(Clone, Copy)]
pub struct DiskBackup<'a> {
    pub disk: &'a dyn SourceDisk,
    pub snapshots: &'a dyn SnapshotProvider,
    pub repository: &'a Repository,
    pub options: &'a DiskBackupOptions,
    pub control: &'a Control<'a>,
}

impl DiskBackup<'_> {
    /// Creates the backup, as [`Backup::run`](crate::backup::Backup::run) does for an image.
    ///
    /// The volumes are stored as they were at one moment, from snapshots that are released before
    /// this returns. What can be refused without a snapshot is refused before there is one.
    pub fn run(&self, workers: NonZeroUsize) -> Result<Report, Error> {
        let started = Instant::now();
        let description = self.disk.describe()?;
        let info = backup_info(
            self.label(&description),
            SourceKind::Disk,
            &description.computer_name,
        )?;
        let tables = SnapshotSource {
            disk: self.disk,
            size: description.size,
            parts: Vec::new(),
        };
        let layout = DiskLayout::read(&tables, Some(description.logical_sector_size))?;
        let treatments = decide(&layout.gpt, &description.volumes)?;
        let snapshotted = |treatment: &Treatment| match treatment {
            Treatment::Stored(volume) => Some(volume.clone()),
            Treatment::Reserved => None,
        };
        let volumes: Vec<_> = treatments.iter().filter_map(snapshotted).collect();
        if let Some(directory) = self.repository.directory() {
            self.disk.expect_outside(&volumes, directory)?;
        }

        // Dropped after the source, which has the devices.
        let mut snapshots = SnapshotSet::create(self.snapshots, &volumes)?;
        let source = SnapshotSource {
            parts: snapshots.open(volumes)?,
            ..tables
        };
        let (planned, warnings) = plan(&source, &layout.gpt, &treatments)?;
        let accepted = Accepted {
            source: &source,
            repository: self.repository,
            control: self.control,
            started,
            info,
            physical_sector_size: physical_sector_size(&description),
            layout,
            planned,
            warnings,
        };
        accepted.store(workers, || snapshots.complete())
    }

    fn label<'a>(&'a self, description: &'a DiskDescription) -> &'a str {
        match self.options.label.as_str() {
            "" => &description.model,
            label => label,
        }
    }
}

/// The one to record: some disks and drivers state an impossible one.
fn physical_sector_size(description: &DiskDescription) -> u32 {
    let logical = description.logical_sector_size;
    let physical = description.physical_sector_size;
    let is_possible =
        physical.is_power_of_two() && (logical..=MAX_PHYSICAL_SECTOR_SIZE).contains(&physical);
    if is_possible { physical } else { logical }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impossible_physical_sector_size_is_replaced_by_the_logical_one() {
        for (logical, physical, expected) in [
            (512, 512, 512),
            (512, 4096, 4096),
            (4096, 4096, 4096),
            (512, 1 << 20, 1 << 20),
            (512, 1 << 21, 512),
            (4096, 512, 4096),
            (512, 0, 512),
            (512, 4095, 512),
            (512, u32::MAX, 512),
        ] {
            let description = DiskDescription {
                size: 0,
                logical_sector_size: logical,
                physical_sector_size: physical,
                model: String::new(),
                computer_name: String::new(),
                volumes: Vec::new(),
            };
            let recorded = physical_sector_size(&description);
            assert_eq!(recorded, expected, "{logical}, {physical}");
        }
    }
}
