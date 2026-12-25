//! How old a tombstone must be before its packs are deleted (repository-maintenance FR-17, BR-01,
//! BR-02).

mod common;

use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, SystemTime};

use imgtool_format::header::ObjectId;
use imgtool_format::tombstone::Tombstone;
use imgtool_repo::Repository;
use imgtool_repo::storage::{ObjectKind, ObjectName};

use common::fixture::{back_up, create, names, noise_chunks, read_chunks, write_file};
use common::pruned::{GRACE, HOUR, age, pack_ids, packs_of_chunk, prune};
use common::tombstoned::path;
use common::verified::open_logged;

/// Forgets a backup of the chunks 0 and 1, and marks its packs, of which there are three. Another
/// backup has the chunks 5 and 6. Returns the dead packs and the remaining backup.
fn mark_dead(root: &Path) -> (Repository, Vec<ObjectId>, ObjectId) {
    let repository = create(root, 0);
    let first = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    let dead = pack_ids(root);
    assert_eq!(dead.len(), 3);
    let second = back_up(&repository, "", &noise_chunks(5..7)).unwrap();
    repository.forget(&[first]).unwrap();
    assert_eq!(prune(&repository).unwrap().retired, dead);
    (repository, dead, second)
}

fn only_tombstone(root: &Path) -> ObjectName {
    let [tombstone] = names(root, ObjectKind::Tombstone)[..] else {
        panic!("not one tombstone")
    };
    tombstone
}

#[test]
fn aged_dead_pack_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (repository, dead, second) = mark_dead(root);
    let all = pack_ids(root);
    let size = |pack: &ObjectId| {
        fs::metadata(path(root, ObjectName::Pack(*pack)))
            .unwrap()
            .len()
    };
    let expected_freed: u64 = dead.iter().map(size).sum();
    let minute = Duration::from_secs(60);
    age(root, only_tombstone(root), GRACE - minute);

    let report = prune(&repository).unwrap();
    assert_eq!((report.deleted, report.bytes_freed), (vec![], 0));
    assert_eq!(pack_ids(root), all);

    age(root, only_tombstone(root), minute);
    let report = prune(&repository).unwrap();
    assert_eq!(
        (report.deleted, report.bytes_freed),
        (dead.clone(), expected_freed)
    );
    let mut left = all;
    left.retain(|pack| !dead.contains(pack));
    assert_eq!(pack_ids(root), left);
    assert!(read_chunks(&repository, &second).unwrap() == noise_chunks(5..7));
}

#[test]
fn tombstone_age_ignores_client_clock() {
    for hours in [-100, 100] {
        let dir = tempfile::tempdir().unwrap();
        let (_, dead, _) = mark_dead(dir.path());
        let (repository, faults) = open_logged(dir.path());
        faults.set_clock_ahead(hours);

        assert_eq!(prune(&repository).unwrap().deleted, [], "{hours}");

        age(dir.path(), only_tombstone(dir.path()), GRACE);
        assert_eq!(prune(&repository).unwrap().deleted, dead, "{hours}");
    }
}

#[test]
fn tombstone_from_the_future_is_not_old() {
    let dir = tempfile::tempdir().unwrap();
    let (repository, ..) = mark_dead(dir.path());
    let file = path(dir.path(), only_tombstone(dir.path()));
    let file = File::options().write(true).open(file).unwrap();
    file.set_modified(SystemTime::now() + 100 * HOUR).unwrap();

    assert_eq!(prune(&repository).unwrap().deleted, []);
}

#[test]
fn oldest_tombstone_of_a_pack_counts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (repository, dead, _) = mark_dead(root);
    let listed_twice = packs_of_chunk(root, 0)[0];
    let id = ObjectId::from_bytes([9; 16]);
    let second = Tombstone::new(repository.id(), id, vec![listed_twice]).unwrap();
    write_file(root, ObjectName::Tombstone(id), &second.encode());
    assert_eq!(prune(&repository).unwrap().deleted, []);

    age(root, ObjectName::Tombstone(id), GRACE);

    assert!(dead.contains(&listed_twice));
    assert_eq!(prune(&repository).unwrap().deleted, [listed_twice]);
}
