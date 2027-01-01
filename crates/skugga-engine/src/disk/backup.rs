//! The backup of a disk.

use std::io;
use std::num::NonZeroUsize;
use std::time::Instant;

use skugga_format::gpt::SectorSize;
use skugga_format::manifest::{self, BackupInfo, FailedWriters, RawExtent, SourceKind};
use skugga_repo::Repository;

use super::plan::{Treatment, decide, decrypted, plan, stored};
use super::snapshot::{SnapshotRequest, SnapshotSet};
use super::source::SnapshotSource;
use super::{Clock, DiskDescription, SnapshotProvider, SourceDisk, Volume};
use crate::Error;
use crate::backup::{Accepted, Control, backup_info};
use crate::layout::DiskLayout;
use crate::report::{Report, Warning};
use crate::source::{BlockSource, read_range};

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
    /// Limits the steps of the snapshot. [`SystemClock`](super::SystemClock) outside of tests.
    pub clock: &'a dyn Clock,
}

impl DiskBackup<'_> {
    /// Creates the backup, as [`Backup::run`](crate::backup::Backup::run) does for an image.
    ///
    /// The volumes are stored as they were at one moment, from snapshots that are released before
    /// this returns. What can be refused without a snapshot is refused before there is one.
    pub fn run(&self, workers: NonZeroUsize) -> Result<Report, Error> {
        let started = Instant::now();
        let description = self.describe()?;
        let info = self.info(&description)?;
        let layout = read_layout(self.disk, &description)?;
        let treatments = self.accept(&description, &layout)?;
        let stored = stored(&layout.gpt, &treatments);
        let volumes: Vec<_> = stored.iter().map(|(_, volume)| volume.clone()).collect();

        // Dropped after the source, which has the devices.
        let mut snapshots = self.take_snapshots(&volumes)?;
        let source = SnapshotSource {
            parts: snapshots.open(stored)?,
            ..without_snapshots(self.disk, &description)?
        };
        let (planned, mut warnings) = plan(&source, &layout.gpt, &treatments)?;
        warnings.extend(writer_warnings(&snapshots));
        let extents = layout.raw_extents.clone();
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
            failed_writers: recorded_writers(&snapshots),
        };
        // When everything was read (FR-07, FR-14).
        let report = accepted.store(workers, || {
            self.expect_same_places(&source, &extents, &volumes)?;
            snapshots.expect_present(&volumes)?;
            snapshots.complete()
        })?;
        Ok(Report {
            snapshot_time: Some(snapshots.time),
            ..report
        })
    }

    /// Refuses a disk that is offline.
    fn describe(&self) -> Result<DiskDescription, Error> {
        let description = self.disk.describe()?;
        if !description.is_online {
            return Err(Error::InvalidArgument {
                detail: "the disk is offline".into(),
            });
        }
        Ok(description)
    }

    /// Fails if a partition table or the place of a stored volume is no longer as it was.
    fn expect_same_places(
        &self,
        source: &dyn BlockSource,
        extents: &[RawExtent],
        volumes: &[Volume],
    ) -> Result<(), Error> {
        extents
            .iter()
            .try_for_each(|extent| expect_same_bytes(source, extent))?;
        let now = self.disk.describe()?.volumes;
        let is_there = |volume: &Volume| {
            let place = (&volume.name, volume.offset, volume.len);
            now.iter().any(|it| (&it.name, it.offset, it.len) == place)
        };
        match volumes.iter().find(|volume| !is_there(volume)) {
            Some(volume) => Err(changed(
                volume.offset,
                "the place of a volume changed during the run",
            )),
            None => Ok(()),
        }
    }

    fn take_snapshots<'a>(&'a self, volumes: &'a [Volume]) -> Result<SnapshotSet<'a>, Error> {
        let request = SnapshotRequest {
            provider: self.snapshots,
            volumes,
            cancel: self.control.cancel,
            clock: self.clock,
        };
        request.create()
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

    fn info(&self, description: &DiskDescription) -> Result<BackupInfo, Error> {
        let label = match self.options.label.as_str() {
            "" => &description.model,
            label => label,
        };
        backup_info(label, SourceKind::Disk, &description.computer_name)
    }
}

/// Reads the partition tables from the disk itself.
pub(super) fn read_layout(
    disk: &dyn SourceDisk,
    description: &DiskDescription,
) -> Result<DiskLayout, Error> {
    let tables = without_snapshots(disk, description)?;
    DiskLayout::read(&tables, Some(description.logical_sector_size))
}

/// All of the disk is read from the disk itself. Refuses an unknown sector size.
fn without_snapshots<'a>(
    disk: &'a dyn SourceDisk,
    description: &DiskDescription,
) -> Result<SnapshotSource<'a>, Error> {
    let sector_size = SectorSize::new(description.logical_sector_size);
    let sector_size = sector_size.ok_or(Error::InvalidArgument {
        detail: "sector size is neither 512 nor 4096".into(),
    })?;
    Ok(SnapshotSource {
        disk,
        size: description.size,
        sector_size: sector_size.bytes() as usize,
        parts: Vec::new(),
    })
}

fn writer_warnings(snapshots: &SnapshotSet<'_>) -> impl Iterator<Item = Warning> {
    let failed = snapshots.failed_writers.iter();
    failed.map(|writer| Warning::WriterFailed {
        name: writer.name.clone(),
        code: writer.code,
    })
}

fn recorded_writers(snapshots: &SnapshotSet<'_>) -> Option<FailedWriters> {
    let failed = snapshots.failed_writers.iter();
    let failed = failed.map(|writer| manifest::FailedWriter {
        class_id: writer.class_id,
        name: writer.name.clone(),
        code: writer.code.0,
    });
    FailedWriters::new(failed.collect())
}

/// The one to record: some disks and drivers state an impossible one.
fn physical_sector_size(description: &DiskDescription) -> u32 {
    let logical = description.logical_sector_size;
    let physical = description.physical_sector_size;
    let is_possible =
        physical.is_power_of_two() && (logical..=MAX_PHYSICAL_SECTOR_SIZE).contains(&physical);
    if is_possible { physical } else { logical }
}

fn expect_same_bytes(source: &dyn BlockSource, extent: &RawExtent) -> Result<(), Error> {
    let end = extent.offset + extent.bytes.len() as u64;
    let is_same = read_range(source, extent.offset..end)? == extent.bytes;
    let what = "the partition table changed during the run";
    is_same.then_some(()).ok_or(changed(extent.offset, what))
}

fn changed(offset: u64, what: &'static str) -> Error {
    Error::Source {
        offset,
        source: io::Error::new(io::ErrorKind::InvalidData, what),
    }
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
