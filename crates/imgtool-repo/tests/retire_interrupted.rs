//! `verify --retire-damaged` that is cancelled, interrupted or refused, or runs beside another
//! process (repository-maintenance FR-30, BR-03, BR-04).

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use imgtool_repo::cancel::CancelToken;
use imgtool_repo::storage::ObjectKind;
use imgtool_repo::verify::DamagedObject;
use imgtool_repo::{Error, Repository};

use common::fault_storage::{Loss, NameLoss};
use common::fixture::{files, flip, names, raise_version};
use common::hooked::open_hooked;
use common::tombstoned::{Damaged, TOMBSTONE, others, path, retire, tombstones};
use common::verified::{open_logged, verify};

/// Cancels before call `cancel_at` of the storage. Returns the number of calls and whether the
/// run was cancelled.
fn retire_cancelled(damaged: &Damaged, cancel_at: usize) -> (usize, bool) {
    let before = files(damaged.root());
    let calls = Arc::new(AtomicUsize::new(0));
    let cancel = CancelToken::default();
    let (counter, token) = (Arc::clone(&calls), cancel.clone());
    let repository = open_hooked(damaged.root(), move |call| {
        counter.fetch_add(1, Ordering::Relaxed);
        if call == cancel_at {
            token.cancel();
        }
    });
    let result = repository.retire_damaged(&cancel);
    let is_cancelled = result.is_err();
    match result {
        Err(Error::Cancelled) => assert!(files(damaged.root()) == before, "{cancel_at}"),
        Ok(report) => assert_eq!(report.deleted, [TOMBSTONE], "{cancel_at}"),
        Err(error) => panic!("{cancel_at}: {error:?}"),
    }
    (calls.load(Ordering::Relaxed), is_cancelled)
}

#[test]
fn cancelled_run_changes_nothing() {
    let damaged = Damaged::new();
    let (calls, _) = retire_cancelled(&damaged.copy(), usize::MAX);
    let run = |cancel_at| retire_cancelled(&damaged.copy(), cancel_at).1;
    let cancelled: Vec<_> = (0..calls).map(run).collect();
    // Once writing has started, it is finished.
    let first_finished = cancelled.iter().position(|cancelled| !cancelled).unwrap();
    assert!(first_finished > calls / 2, "{cancelled:?}");
    assert!(
        !cancelled[first_finished..].contains(&true),
        "{cancelled:?}"
    );
}

/// Stops the storage after a number of steps, and then loses what is not durable. Returns the
/// number of steps.
fn retire_interrupted(damaged: &Damaged, steps: usize, loss: Option<NameLoss>) -> usize {
    let case = format!("stopped after {steps}, {loss:?}");
    let damaged = damaged.copy();
    let root = damaged.root();
    let before = others(root);
    let (repository, faults) = open_logged(root);
    let opened = faults.log().len();
    faults.stop_after(opened.saturating_add(steps));
    let result = retire(&repository);
    let is_expected = matches!(result, Ok(_) | Err(Error::Storage { .. }));
    assert!(is_expected, "{case}: {result:?}");
    loss.map(|loss| faults.lose_names(loss));
    faults.lose_unflushed(Loss::Drop);

    // Something keeps later backups from relying on the pack.
    let is_known = tombstones(root, &repository) == [vec![damaged.pack]];
    assert!(is_known || path(root, TOMBSTONE).exists(), "{case}");
    assert!(result.is_err() || is_known, "{case}");
    let mut after = others(root);
    after.retain(|path, _| !path.starts_with(root.join("tmp")));
    assert!(after == before, "{case}");
    // The next run completes it.
    retire(&damaged.open()).unwrap();
    assert_eq!(tombstones(root, &repository), [vec![damaged.pack]]);
    assert_eq!(names(root, ObjectKind::Tombstone).len(), 1, "{case}");
    faults.log().len() - opened
}

#[test]
fn interrupted_run_never_forgets_a_bad_pack() {
    let damaged = Damaged::new();
    let steps = retire_interrupted(&damaged, usize::MAX, None);
    let losses = [None, Some(NameLoss::All), Some(NameLoss::Publications)];
    for (step, loss) in (0..=steps).flat_map(|n| losses.map(|loss| (n, loss))) {
        assert_eq!(retire_interrupted(&damaged, step, loss), step);
    }
}

#[test]
fn lost_lock_and_newer_versions_are_refused() {
    type Prepare = fn(&Path);
    type IsExpected = fn(&Error) -> bool;
    let is_unsupported: IsExpected = |error| matches!(error, Error::Unsupported { .. });
    let cases: [(&str, Prepare, IsExpected); 3] = [
        (
            "lock",
            |_| {},
            |error| matches!(error, Error::Storage { .. }),
        ),
        (
            "config",
            |root| raise_version(&root.join("repo.cfg"), 10),
            is_unsupported,
        ),
        ("tombstone", newer_tombstone, is_unsupported),
    ];
    for (case, prepare, is_expected) in cases {
        let damaged = Damaged::new();
        prepare(damaged.root());
        let before = files(damaged.root());
        let (repository, faults) = open_logged(damaged.root());
        if case == "lock" {
            faults.fail_confirm();
        }

        let error = retire(&repository).unwrap_err();

        assert!(is_expected(&error), "{case}: {error:?}");
        assert!(files(damaged.root()) == before, "{case}");
    }
}

fn newer_tombstone(root: &Path) {
    // Undoes the damage.
    flip(root, TOMBSTONE, 70);
    raise_version(&path(root, TOMBSTONE), 8);
}

/// Verifies while the damaged tombstone is replaced before the call `replace_at` of the storage.
/// Returns the number of calls and whether the damaged one was reported.
fn verify_beside_replacement(damaged: &Damaged, replace_at: usize) -> (usize, bool) {
    let calls = Arc::new(AtomicUsize::new(0));
    let (counter, root) = (Arc::clone(&calls), damaged.root().to_owned());
    let repository = open_hooked(damaged.root(), move |call| {
        counter.fetch_add(1, Ordering::Relaxed);
        if call == replace_at {
            retire(&Repository::open(&root).unwrap()).unwrap();
        }
    });
    let report = verify(&repository);
    let tombstone = DamagedObject::File(TOMBSTONE);
    let finding = report.findings.iter().find(|f| f.object == tombstone);
    // It may be gone, but that is never reported as a missing file.
    let is_right = finding.is_none_or(|f| matches!(f.error, Error::Corrupt { .. }));
    assert!(is_right, "{replace_at}: {finding:?}");
    (calls.load(Ordering::Relaxed), finding.is_some())
}

/// Verifying needs no writer lock, so tombstones can be replaced in the meantime.
#[test]
fn verify_beside_a_replacement_is_not_confused() {
    let damaged = Damaged::new();
    let (calls, is_reported) = verify_beside_replacement(&damaged.copy(), usize::MAX);
    assert!(is_reported);
    let run = |replace_at| verify_beside_replacement(&damaged.copy(), replace_at).1;
    let reported: Vec<_> = (0..calls).map(run).collect();
    assert!(reported.contains(&true) && reported.contains(&false));
}
