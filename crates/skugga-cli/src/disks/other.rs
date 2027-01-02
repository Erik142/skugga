//! Other systems than Windows, whose disks cannot be backed up or restored to yet.

use std::io::Write;
use std::path::Path;

use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::disk::DiskBackupOptions;
use skugga_engine::report::{Report, RestoreReport};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;

use super::DiskTarget;
use crate::failure::Failure;

const UNSUPPORTED: Error = Error::Unsupported {
    what: "the disks of a system other than Windows",
};

pub(crate) fn list(_: &mut dyn Write) -> Result<(), Failure> {
    Err(UNSUPPORTED.into())
}

pub(crate) fn back_up(
    _disk: u32,
    _repo: &Path,
    _options: &DiskBackupOptions,
    _control: &Control<'_>,
) -> Result<Report, Failure> {
    Err(UNSUPPORTED.into())
}

pub(crate) fn restore(
    _repository: &Repository,
    _backup: &ObjectId,
    _to: &DiskTarget<'_>,
    _control: &Control<'_>,
) -> Result<RestoreReport, Failure> {
    Err(UNSUPPORTED.into())
}
