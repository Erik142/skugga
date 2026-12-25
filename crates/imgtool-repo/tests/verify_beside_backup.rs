//! Verifying while a backup is made (repository-maintenance BR-09).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::session::SessionOptions;

use common::fixture::{back_up, create, noise_chunks, store};
use common::hooked::open_hooked;
use common::verified::{damage, verify};

/// Verifies while another backup is made before the call `commit_at` of the storage. Returns the
/// number of calls and how many backups were checked.
fn verify_beside_backup(commit_at: usize) -> (usize, u64) {
    let dir = tempfile::tempdir().unwrap();
    // One blob for each pack.
    back_up(&create(dir.path(), 0), "", &noise_chunks(0..3)).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let (counter, root) = (Arc::clone(&calls), dir.path().to_owned());
    let repository = open_hooked(dir.path(), move |call| {
        counter.fetch_add(1, Ordering::Relaxed);
        if call == commit_at {
            // Reuses two chunks and publishes several index files.
            let other = Repository::open(&root).unwrap();
            let options = SessionOptions { index_interval: 1 };
            let mut session = other.start_session(&options).unwrap();
            let content = store(&mut session, "", &noise_chunks(1..5)).unwrap();
            session.commit(content, &CancelToken::default()).unwrap();
        }
    });

    let report = verify(&repository);

    assert_eq!(damage(&report), [], "before call {commit_at}");
    let is_committed = calls.load(Ordering::Relaxed) > commit_at;
    let backups = Repository::open(dir.path()).unwrap().backups().unwrap();
    assert_eq!(backups.valid.len(), 1 + usize::from(is_committed));
    (calls.load(Ordering::Relaxed), report.backups)
}

#[test]
fn verify_beside_a_running_backup_is_clean() {
    let (calls, checked) = verify_beside_backup(usize::MAX);
    assert_eq!(checked, 1);

    let mut checked = Vec::new();
    // The number of calls grows with the content of the other backup.
    for commit_at in 0..calls {
        checked.push(verify_beside_backup(commit_at).1);
    }

    // The other backup is covered if it is there before the backups are listed.
    let first_without = checked.iter().position(|&count| count == 1).unwrap();
    assert!(first_without > 0, "{checked:?}");
    let (with, without) = checked.split_at(first_without);
    assert!(with.iter().all(|&count| count == 2), "{checked:?}");
    assert!(without.iter().all(|&count| count == 1), "{checked:?}");
}
