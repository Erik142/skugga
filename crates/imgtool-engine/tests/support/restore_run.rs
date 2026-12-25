//! Restores a backup to a new file or to a given target.

use std::path::Path;

use imgtool_engine::Error;
use imgtool_engine::backup::Control;
use imgtool_engine::progress::Progress;
use imgtool_engine::report::RestoreReport;
use imgtool_engine::restore::restore;
use imgtool_engine::target::BlockTarget;
use imgtool_engine::target_file::{Existing, TargetFile};
use imgtool_format::header::ObjectId;
use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;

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
