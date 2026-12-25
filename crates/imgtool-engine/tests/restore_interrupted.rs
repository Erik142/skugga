//! A restore that stops at any point never looks complete (image-restore FR-15, FR-16, FR-22,
//! BR-02).
#![cfg(unix)]

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../imgtool-repo/tests/common/fault_storage.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fault_storage;
#[path = "support/fault_target.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fault_target;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
mod images;
#[path = "support/overwritten.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod overwritten;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;
#[path = "support/tables.rs"]
mod tables;

use std::fs;
use std::path::Path;

use fault_storage::FaultStorage;
use fault_target::{FaultTarget, Operation};
use imgtool_engine::Error;
use imgtool_engine::report::RestoreReport;
use imgtool_engine::target_file::Existing;
use imgtool_repo::Repository;
use overwritten::{Overwritten, State};
use stored_backup::restore_run::restore_quietly;

/// Restores over the old image and stops the target after `operations`.
fn restore_until(
    scenario: &Overwritten,
    operations: Option<usize>,
) -> (Result<(), Error>, Vec<Operation>) {
    scenario.reset();
    let target = scenario.backup.open(&scenario.path, Existing::Overwrite);
    let mut target = FaultTarget::new(target.unwrap());
    target.stop_after = operations;
    let result = scenario.backup.restore_to(&mut target);
    (result.map(drop), target.log)
}

#[test]
fn interrupted_restore_never_looks_complete() {
    let scenario = Overwritten::new();
    let (result, log) = restore_until(&scenario, None);
    result.unwrap();
    // Discard, length, four chunks, flush, two tables, flush.
    assert_eq!(log.len(), 10, "{log:?}");

    for operations in 0..=log.len() {
        let case = format!("after {operations} operations");
        scenario.reset();
        let inode = scenario.inode();

        let (result, _) = restore_until(&scenario, Some(operations));

        let state = scenario.state(&case);
        match &result {
            Ok(()) => assert_eq!((operations, state), (log.len(), State::Complete)),
            Err(Error::IncompleteTarget { source }) => {
                assert!((1..log.len()).contains(&operations), "{case}: {result:?}");
                assert_ne!(state, State::Untouched, "{case}");
                assert!(
                    matches!(**source, Error::Target { .. }),
                    "{case}: {source:?}"
                );
            }
            Err(Error::Target { .. }) => {
                assert_eq!((operations, state), (0, State::Untouched));
            }
            other => panic!("{case}: {other:?}"),
        }
        // Until the first table is written, there is none at all.
        if (1..=log.len() - 4).contains(&operations) {
            scenario.assert_no_table(&case);
        }
        scenario.repeat(&case);
        assert_eq!(scenario.inode(), inode, "{case}: the target was deleted");
    }
}

/// Restores to a path from storage that fails after `operations`. Returns their number too.
fn restore_from_failing(
    scenario: &Overwritten,
    path: &Path,
    operations: usize,
) -> (Result<RestoreReport, Error>, usize) {
    let storage = FaultStorage::new(scenario.backup.root.path());
    let faults = storage.faults();
    let repository = Repository::open_in(Box::new(storage)).unwrap();
    let opened = faults.log().len();
    faults.stop_after(opened + operations);
    let mut target = scenario.backup.open(path, Existing::Overwrite).unwrap();
    let result = restore_quietly(&repository, &scenario.backup.id, &mut target);
    (result, faults.log().len() - opened)
}

/// Fails unless the storage is the cause. Returns whether the target is incomplete.
fn is_incomplete(error: &Error, case: &str) -> bool {
    let (cause, is_incomplete) = match error {
        Error::IncompleteTarget { source } => (&**source, true),
        cause => (cause, false),
    };
    assert!(matches!(cause, Error::Storage { .. }), "{case}: {error:?}");
    is_incomplete
}

/// The target is unchanged if and only if the error does not say that it is incomplete.
#[test]
fn storage_that_fails_leaves_the_target_untouched_or_reported() {
    let scenario = Overwritten::new();
    let absent = scenario.absent();
    scenario.reset();
    let (result, operations) = restore_from_failing(&scenario, &scenario.path, 1000);
    result.unwrap();

    let mut incomplete = 0;
    for stop_after in 0..operations {
        let case = format!("after {stop_after} operations");
        scenario.reset();

        let (result, _) = restore_from_failing(&scenario, &scenario.path, stop_after);
        let is_incomplete_now = is_incomplete(&result.expect_err(&case), &case);
        let expected = [State::Untouched, State::Incomplete][usize::from(is_incomplete_now)];
        assert_eq!(scenario.state(&case), expected, "{case}");

        let (result, _) = restore_from_failing(&scenario, &absent, stop_after);
        let is_created = is_incomplete(&result.expect_err(&case), &case);
        assert_eq!(absent.exists(), is_created, "{case}");
        if is_created {
            fs::remove_file(&absent).unwrap();
        }
        incomplete += usize::from(is_incomplete_now);
    }
    // Both kinds of errors came up.
    assert!((1..operations).contains(&incomplete), "{incomplete}");
}
