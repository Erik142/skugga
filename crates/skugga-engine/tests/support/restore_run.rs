//! Restores a backup to a new file or to a given target.

use std::path::Path;

use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::progress::Progress;
use skugga_engine::report::RestoreReport;
use skugga_engine::restore::restore;
use skugga_engine::target::BlockTarget;
use skugga_engine::target_file::{Existing, TargetFile};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;

pub fn restore_to(
    path: &Path,
    // The directory of the repository.
    root: &Path,
    repository: &Repository,
    backup: &ObjectId,
) -> Result<RestoreReport, Error> {
    let mut target = TargetFile::open(path, root, Existing::Refuse)?;
    restore_quietly(repository, backup, &mut target)
}

/// Restores without a cancel, and without anybody who follows the progress.
pub fn restore_quietly(
    repository: &Repository,
    backup: &ObjectId,
    target: &mut dyn BlockTarget,
) -> Result<RestoreReport, Error> {
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &CancelToken::default(),
    };
    restore(repository, backup, target, &control)
}
