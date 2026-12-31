//! The backup of a disk.

use std::num::NonZeroUsize;
use std::time::Instant;

use skugga_format::manifest::SourceKind;
use skugga_repo::Repository;

use super::plan::{Treatment, decide, decrypted, plan, stored};
use super::snapshot::SnapshotSet;
use super::source::SnapshotSource;
use super::{DiskDescription, SnapshotProvider, SourceDisk};
use crate::Error;
use crate::backup::{Accepted, Control, backup_info};
use crate::layout::DiskLayout;
use crate::report::{Report, Warning};

/// Larger ones are not believed.
const MAX_PHYSICAL_SECTOR_SIZE: u32 = 1 << 20;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiskBackupOptions {
    /// Shown when backups are listed. Up to 1 KiB. If it is empty, the model of the disk is used.
    pub label: String,
    /// Numbers in the partition table of partitions that are recorded without their content.
    pub exclude: Vec<u32>,
}

/// A backup of a disk with a GPT, whose volumes may be in use.
#[derive(Clone, Copy)]
pub struct DiskBackup<'a> {
    pub disk: &'a dyn SourceDisk,
    pub snapshots: &'a dyn SnapshotProvider,
    pub repository: &'a Repository,
    pub options: &'a DiskBackupOptions,
    pub control: &'a Control<'a>,
    /// Told what the user has to know before there is a snapshot. The report has it too.
    pub notice: &'a dyn Fn(&Warning),
}

impl DiskBackup<'_> {
    /// Creates the backup, as [`Backup::run`](crate::backup::Backup::run) does for an image.
    ///
    /// The volumes are stored as they were at one moment, from snapshots that are released before
    /// this returns. What can be refused without a snapshot is refused before there is one.
    pub fn run(&self, workers: NonZeroUsize) -> Result<Report, Error> {
        let started = Instant::now();
        let description = self.disk.describe()?;
        if !description.is_online {
            return Err(Error::InvalidArgument {
                detail: "the disk is offline",
            });
        }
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
        let treatments = self.accept(&description, &layout)?;
        let stored = stored(&layout.gpt, &treatments);
        let volumes: Vec<_> = stored.iter().map(|(_, volume)| volume.clone()).collect();

        // Dropped after the source, which has the devices.
        let mut snapshots = SnapshotSet::create(self.snapshots, &volumes)?;
        let source = SnapshotSource {
            parts: snapshots.open(stored)?,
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

    /// Decides about all partitions, refuses what can be refused without a snapshot, and says
    /// what the user has to know before there is one.
    fn accept(
        &self,
        description: &DiskDescription,
        layout: &DiskLayout,
    ) -> Result<Vec<Treatment>, Error> {
        let treatments = decide(&layout.gpt, &description.volumes, &self.options.exclude)?;
        let stored = stored(&layout.gpt, &treatments);
        if let Some(directory) = self.repository.directory() {
            let volumes: Vec<_> = stored.iter().map(|(_, volume)| volume.clone()).collect();
            self.disk.expect_outside(&volumes, directory)?;
        }
        let notices = stored
            .iter()
            .filter_map(|(number, it)| decrypted(*number, it));
        notices.for_each(|warning| (self.notice)(&warning));
        Ok(treatments)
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
                is_online: true,
                volumes: Vec::new(),
            };
            let recorded = physical_sector_size(&description);
            assert_eq!(recorded, expected, "{logical}, {physical}");
        }
    }
}
