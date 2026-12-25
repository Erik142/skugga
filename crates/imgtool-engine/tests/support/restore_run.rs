//! Restores a backup to a new file.

use std::path::Path;

use imgtool_engine::Error;
use imgtool_engine::report::RestoreReport;
use imgtool_engine::restore::restore;
use imgtool_engine::target_file::{Existing, TargetFile};
use imgtool_format::header::ObjectId;
use imgtool_repo::Repository;

pub fn restore_to(
    path: &Path,
    // The directory of the repository.
    root: &Path,
    repository: &Repository,
    backup: &ObjectId,
) -> Result<RestoreReport, Error> {
    let mut target = TargetFile::open(path, root, Existing::Refuse)?;
    restore(repository, backup, &mut target)
}
