//! What a verification of a repository finds.

use std::path::Path;

use imgtool_format::header::ObjectId;
use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::verify::{DamagedObject, Finding, VerifyOptions, VerifyReport};

use super::fault_storage::{FaultStorage, Faults};

pub const QUICK: VerifyOptions = VerifyOptions {
    backups: Vec::new(),
    quick: true,
};

pub fn open_logged(root: &Path) -> (Repository, Faults) {
    let storage = FaultStorage::new(root);
    let faults = storage.faults();
    (Repository::open_in(Box::new(storage)).unwrap(), faults)
}

pub fn verify(repository: &Repository) -> VerifyReport {
    verify_with(repository, &VerifyOptions::default())
}

pub fn verify_with(repository: &Repository, options: &VerifyOptions) -> VerifyReport {
    repository.verify(options, &CancelToken::default()).unwrap()
}

/// The object and the affected backups of each finding, which must all be damage.
pub fn damage(report: &VerifyReport) -> Vec<(DamagedObject, Vec<ObjectId>)> {
    let describe = |finding: &Finding| {
        assert!(finding.is_damage, "{finding:?}");
        (finding.object, finding.backups.clone())
    };
    report.findings.iter().map(describe).collect()
}

pub fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort();
    ids
}
