//! What a verification of a repository finds.

use std::path::Path;

use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::ObjectName;
use skugga_repo::verify::{DamagedObject, Finding, VerifyOptions, VerifyReport};

use super::fault_storage::{FaultStorage, Faults, Op};

pub const QUICK: VerifyOptions = VerifyOptions {
    backups: Vec::new(),
    quick: true,
};

pub fn open_logged(root: &Path) -> (Repository, Faults) {
    let storage = FaultStorage::new(root);
    let faults = storage.faults();
    (Repository::open_in(Box::new(storage)).unwrap(), faults)
}

/// The positions at which published files were deleted.
pub fn deletions(log: &[Op]) -> impl Iterator<Item = usize> {
    let is_deletion =
        |op: &Op| matches!(op, Op::Remove(name) if !matches!(name, ObjectName::Tmp(_)));
    let operations = log.iter().enumerate();
    operations
        .filter(move |(_, op)| is_deletion(op))
        .map(|(position, _)| position)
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
