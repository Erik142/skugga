//! The disks of a running Windows. Only administrators may read or write them.

use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::path::Path;
use std::thread;

use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::disk::{
    DiskBackup, DiskBackupOptions, DiskPartition, SourceDisk, SystemClock, partitions,
};
use skugga_engine::report::{Report, RestoreReport};
use skugga_engine::restore::{DiskRestore, restore_to_disk};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_windows::{
    Devices, VssSnapshots, WindowsDisk, WindowsTarget, disk_numbers, file_system,
};

use super::DiskTarget;
use super::text::{ListedDisk, print};
use crate::backup::warn;
use crate::failure::Failure;
use crate::output::{Results, warn_of_names};
use crate::text::{escape, with_causes};

/// A disk that cannot be read, such as a card reader without a card, is a warning, so that the
/// others are still listed.
pub(crate) fn list(out: &mut dyn Write) -> Result<(), Failure> {
    let devices = Devices::default();
    let mut out = Results::new(out);
    for number in disk_numbers()? {
        match examine(&devices, number) {
            Ok(disk) => print(&mut out, &disk)?,
            // The rights, which are missing for every disk.
            Err(error @ Error::Snapshot { .. }) => return Err(error.into()),
            Err(error) => {
                let error = escape(&with_causes(&error));
                let _ = writeln!(io::stderr(), "warning: disk {number}: {error}");
            }
        }
    }
    Ok(out.finish()?)
}

fn examine(devices: &Devices, number: u32) -> Result<ListedDisk, Error> {
    let disk = WindowsDisk::open(devices, number)?;
    let description = disk.describe()?;
    let with_file_system = |partition: DiskPartition| {
        let file_system = partition.volume.as_ref().and_then(file_system);
        (partition, file_system)
    };
    let partitions = partitions(&disk, &description);
    Ok(ListedDisk {
        number,
        serial_number: disk.serial_number(),
        partitions: partitions.map(|it| it.into_iter().map(with_file_system).collect()),
        description,
    })
}

pub(crate) fn back_up(
    disk: u32,
    repo: &Path,
    options: &DiskBackupOptions,
    control: &Control<'_>,
) -> Result<Report, Failure> {
    let devices = Devices::default();
    let disk = WindowsDisk::open(&devices, disk)?;
    let repository = Repository::open(repo)?;
    let backup = DiskBackup {
        disk: &disk,
        snapshots: &VssSnapshots::new(&devices),
        repository: &repository,
        options,
        control,
        notice: &warn,
        clock: &SystemClock,
    };
    // The report has the warning too, but a failed backup has none.
    let report = backup
        .run(thread::available_parallelism().unwrap_or(NonZeroUsize::MIN))
        .inspect_err(|_| warn_of_names(&mut io::stderr(), &repository))?;
    Ok(report)
}

/// Only to a disk that the write guard accepts.
pub(crate) fn restore(
    repository: &Repository,
    backup: &ObjectId,
    to: &DiskTarget<'_>,
    control: &Control<'_>,
) -> Result<RestoreReport, Failure> {
    let to = DiskRestore {
        authorise: || WindowsTarget::authorise(to.number, repository),
        overwrite: to.overwrite,
        read_back: to.read_back,
        notice: to.notice,
    };
    Ok(restore_to_disk(repository, backup, to, control)?)
}
