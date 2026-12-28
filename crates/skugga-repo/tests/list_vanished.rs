//! A share that disappears while its backups are listed must not look like one without backups.
// Windows refuses to rename a directory that holds open files.
// `lost_share.rs` covers listing there.
#![cfg(unix)]

mod common;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use skugga_format::header::ObjectId;
use skugga_repo::{Error, Repository};

use common::fixture::{back_up, create, noise_chunks};
use common::hooked::open_hooked;

/// Lists backups while an empty directory takes the place of the repository before one of the
/// storage calls. Returns the number of calls.
fn vanishing<T>(
    vanish_at: usize,
    list: impl Fn(&Repository, &ObjectId) -> Result<T, Error>,
) -> (usize, Result<T, Error>) {
    let dir = tempfile::tempdir().unwrap();
    let (root, elsewhere) = (dir.path().join("repo"), dir.path().join("elsewhere"));
    let id = back_up(&create(&root, 0), "", &noise_chunks(0..1)).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let path = root.clone();
    let repository = open_hooked(&root, move |number| {
        counter.fetch_add(1, Ordering::Relaxed);
        if number == vanish_at {
            fs::rename(&path, &elsewhere).unwrap();
            fs::create_dir(&path).unwrap();
        }
    });
    let result = list(&repository, &id);
    (calls.load(Ordering::Relaxed), result)
}

/// `count` tells how many backups were found.
fn expect_storage_failure<T: std::fmt::Debug>(
    list: impl Fn(&Repository, &ObjectId) -> Result<T, Error>,
    count: impl Fn(&T) -> usize,
) {
    let (calls, result) = vanishing(usize::MAX, &list);
    assert_eq!(count(&result.unwrap()), 1);
    for vanish_at in 0..calls {
        match vanishing(vanish_at, &list).1 {
            Err(Error::Storage { .. }) => {}
            // The last files were open already.
            Ok(found) if vanish_at + 2 >= calls => assert_eq!(count(&found), 1),
            other => panic!("{vanish_at} of {calls}: {other:?}"),
        }
    }
}

#[test]
fn vanished_repository_is_not_listed_as_empty() {
    expect_storage_failure(
        |repository, _| repository.backups(),
        |list| list.valid.len(),
    );
}

#[test]
fn vanished_repository_is_not_searched_as_empty() {
    let find = |repository: &Repository, id: &ObjectId| {
        repository.backups_with_prefix(&id.to_string()[..8])
    };
    expect_storage_failure(find, Vec::len);
}
