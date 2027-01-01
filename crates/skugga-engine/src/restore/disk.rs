//! Restoring a backup to a disk.

use skugga_format::header::ObjectId;
use skugga_repo::Repository;

use super::Opened;
use super::found::Found;
use crate::Error;
use crate::backup::Control;
use crate::report::RestoreReport;
use crate::target_disk::{DiskTarget, TargetDescription, TargetDisk};

/// What the user has to know of a disk before it is overwritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetNotice {
    pub disk: TargetDescription,
    pub found: Found,
}

/// Which disk is to be overwritten, and how.
pub struct DiskRestore<'a, F> {
    /// Finds out whether the disk may be written, which includes that it does not hold the
    /// repository. Called once, before the backup is looked at. A refusal is
    /// [`Error::GuardRefused`].
    pub authorise: F,
    /// Without this, every disk is refused, because only reading all of it could show that it holds
    /// no data. The error says what was found on it.
    pub overwrite: bool,
    /// Whether everything is read and compared before the partition tables are written. This is
    /// not supported yet.
    pub read_back: bool,
    /// Called before the disk is changed in any way, also before it is taken offline.
    pub notice: &'a dyn Fn(&TargetNotice),
}

/// Like [`restore`](super::restore()), to a disk of the same size and with the same sectors.
///
/// The disk is taken offline before it is written, and stays offline from the first write on,
/// whatever the result. If the restore ends before, the disk is brought online again if it was
/// online; [`Error::LeftOffline`] says that this failed.
pub fn restore_to_disk<D: TargetDisk>(
    repository: &Repository,
    backup: &ObjectId,
    to: DiskRestore<'_, impl FnOnce() -> Result<D, Error>>,
    control: &Control<'_>,
) -> Result<RestoreReport, Error> {
    if to.read_back {
        return Err(Error::Unsupported {
            what: "reading back what was restored",
        });
    }
    // First, so that no other restore gets the disk during the checks.
    let disk = (to.authorise)()?;
    let backup = Opened::new(repository, backup)?;
    let mut target = DiskTarget::new(disk, backup.geometry())?;
    let disk = target.description().clone();
    let found = Found::on_disk(backup.disk_size(), backup.disk_guid(), |range| {
        target.examine(range)
    })?;
    if !to.overwrite {
        let detail = format!(
            "disk {} has {found}; it is overwritten only if that is requested",
            disk.number
        );
        return Err(Error::InvalidArgument {
            detail: detail.into(),
        });
    }
    (to.notice)(&TargetNotice { disk, found });
    let report = backup.restore_to(&mut target, control)?;
    Ok(RestoreReport {
        written_bytes: report.written_bytes + target.zeros_written(),
        ..report
    })
}
