//! A share that is removed while it is used (windows-storage FR-11, FR-12).
#![cfg(windows)]

mod common;
#[path = "common/share.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod share;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use skugga_format::header::ObjectId;
use skugga_repo::storage::ObjectKind;
use skugga_repo::{Error, Repository};

use common::fixture::{back_up, create, names, noise_chunks};
use common::hooked::open_hooked;
use common::scenario::{Scenario, back_up_second};
use share::Share;

/// Uses the repository of a share that is removed before one of the storage calls. Returns the
/// number of calls.
fn removing<T>(
    share: &Arc<Share>,
    remove_at: usize,
    run: impl FnOnce(&Repository) -> T,
) -> (usize, T) {
    let calls = Arc::new(AtomicUsize::new(0));
    let (counter, removed) = (Arc::clone(&calls), Arc::clone(share));
    let repository = open_hooked(share.path(), move |call| {
        counter.fetch_add(1, Ordering::Relaxed);
        if call == remove_at {
            removed.remove();
        }
    });
    let result = run(&repository);
    (calls.load(Ordering::Relaxed), result)
}

/// How many storage calls a second backup makes until its manifest is there. The last of them is
/// the one that publishes it.
fn calls_until_commit(scenario: &Scenario) -> usize {
    let dir = scenario.copy();
    let root = dir.path().to_owned();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let repository = open_hooked(dir.path(), move |_| {
        if names(&root, ObjectKind::Manifest).len() == 1 {
            counter.fetch_add(1, Ordering::Relaxed);
        }
    });
    back_up_second(&repository).unwrap();
    calls.load(Ordering::Relaxed)
}

#[test]
fn lost_share_creates_no_backup() {
    let scenario = Scenario::new();
    let calls = calls_until_commit(&scenario);

    for remove_at in [calls / 4, calls / 2, calls - 1] {
        let case = format!("removed before call {remove_at} of {calls}");
        let dir = scenario.copy();
        let share = Arc::new(Share::new(dir.path()));
        let start = Instant::now();

        let (_, result) = removing(&share, remove_at, back_up_second);

        let taken = start.elapsed();
        assert!(
            matches!(result, Err(Error::Storage { .. })),
            "{case}: {result:?}"
        );
        assert!(taken < Duration::from_secs(120), "{case}: {taken:?}");
        // Not through the share, which is gone.
        assert_eq!(scenario.check(dir.path(), &case), None, "{case}");
        share.restore();
        let repository = Repository::open(share.path()).unwrap();
        scenario.check_new_session(&repository, share.path(), &case);
    }
}

/// `list` returns how many backups it found.
///
/// The last call reads a file that is already open, which Windows may answer although the share is
/// gone. The listing is then complete.
fn expect_storage_failure(list: impl Fn(&Repository, &ObjectId) -> Result<usize, Error>) {
    let dir = tempfile::tempdir().unwrap();
    let id = back_up(&create(dir.path(), 0), "", &noise_chunks(0..1)).unwrap();
    let list = |remove_at| {
        let share = Arc::new(Share::new(dir.path()));
        removing(&share, remove_at, |repository| list(repository, &id))
    };
    let (calls, found) = list(usize::MAX);
    assert_eq!(found.unwrap(), 1);
    for remove_at in 0..calls {
        let result = list(remove_at).1;
        let case = format!("removed before call {remove_at} of {calls}");
        let is_complete = remove_at == calls - 1 && matches!(result, Ok(1));
        assert!(
            is_complete || matches!(result, Err(Error::Storage { .. })),
            "{case}: {result:?}"
        );
    }
}

/// The step between reading a directory and describing its entries is tested in
/// `src/storage/local/tests/lost_share.rs`.
#[test]
fn lost_share_is_not_listed_as_empty() {
    expect_storage_failure(|repository, _| repository.backups().map(|list| list.valid.len()));
    expect_storage_failure(|repository, id| {
        let found = repository.backups_with_prefix(&id.to_string()[..8]);
        found.map(|ids| ids.len())
    });
}
