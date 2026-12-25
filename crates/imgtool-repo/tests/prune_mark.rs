//! Finding dead packs and listing them in a tombstone (repository-maintenance FR-16, FR-22,
//! BR-04, BR-07).

mod common;

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use imgtool_format::header::ObjectId;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::storage::{LockMode, LockName, ObjectKind, ObjectName};
use imgtool_repo::{Error, Repository};

use common::child::{Child, run_as_child};
use common::fault_storage::Op;
use common::fixture::{
    back_up, back_up_without_reuse, backup_ids, copies_of, create, damage_copy, files, flip,
    map_ids, names, noise_chunks, raise_version, read_chunks, store, write_file,
};
use common::pruned::{age_tombstones, copy_repository, pack_ids, packs_of_chunk, prune};
use common::tombstoned::{TOMBSTONE, others, pack_of, path, tombstones, write_tombstone};
use common::verified::{open_logged, sorted};

/// Backs up the chunks 0 to 2, then 2 to 4, and forgets the first backup. Returns the packs that
/// nothing needs now, and the remaining backup.
fn forget_first(root: &Path) -> (Repository, Vec<ObjectId>, ObjectId) {
    let repository = create(root, 0);
    let first = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    let second = back_up(&repository, "", &noise_chunks(2..5)).unwrap();
    let mut dead = vec![pack_of(root, map_ids(&repository, &first)[0])];
    dead.extend((0..2).flat_map(|seed| packs_of_chunk(root, seed)));
    repository.forget(&[first]).unwrap();
    (repository, sorted(dead), second)
}

#[test]
fn dead_pack_is_only_marked_at_first() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (repository, dead, second) = forget_first(root);
    let before = others(root);

    let report = prune(&repository).unwrap();

    assert!(report.has_backups);
    assert_eq!(report.retired, dead);
    assert_eq!(tombstones(root, &repository), [dead]);
    assert!(others(root) == before);
    let marked = files(root);

    let report = prune(&repository).unwrap();

    assert_eq!(report.retired, []);
    assert!(files(root) == marked);
    assert!(read_chunks(&repository, &second).unwrap() == noise_chunks(2..5));
}

#[test]
fn prune_without_backups_changes_nothing() {
    for is_missing in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repository = create(root, 0);
        let backup = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
        repository.forget(&[backup]).unwrap();
        if is_missing {
            std::fs::remove_dir(root.join("manifests")).unwrap();
        }
        write_tombstone(root, &repository, vec![packs_of_chunk(root, 0)[0]]);
        age_tombstones(root);
        write_file(root, ObjectName::Tmp(ObjectId::from_bytes([1; 16])), b"");
        let before = files(root);

        let report = prune(&repository).unwrap();

        assert!(!report.has_backups);
        assert_eq!(report.retired, []);
        assert!(files(root) == before, "missing: {is_missing}");
    }
}

#[test]
fn pack_that_no_index_lists_gets_a_tombstone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let backup = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    let known = pack_ids(root);
    let options = Default::default();
    let mut session = repository.start_session(&options).unwrap();
    // An index is published at the end of a session only.
    store(&mut session, "", &noise_chunks(5..7)).unwrap();
    drop(session);
    let mut leftover = pack_ids(root);
    leftover.retain(|pack| !known.contains(pack));
    assert_eq!(leftover.len(), 3);

    let report = prune(&repository).unwrap();

    assert_eq!(report.retired, leftover);
    assert!(read_chunks(&repository, &backup).unwrap() == noise_chunks(0..2));
}

/// `rebuild_index` leaves the damaged file where it is.
#[test]
fn damaged_index_that_is_superseded_does_not_matter() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    flip(root, names(root, ObjectKind::Index)[0], 100);
    assert!(matches!(
        prune(&repository),
        Err(Error::PruneStopped { .. })
    ));
    repository.rebuild_index(&CancelToken::default()).unwrap();

    assert_eq!(prune(&repository).unwrap().retired, []);
}

#[test]
fn kept_copies_do_not_depend_on_the_order_of_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let backup = back_up(&repository, "", &noise_chunks(0..4)).unwrap();
    let map = map_ids(&repository, &backup)[0];
    back_up_without_reuse(&repository, root, &noise_chunks(0..4));
    // Of two copies, the one in the pack with the larger id is dead.
    let mut dead: Vec<_> = (0..4).map(|seed| packs_of_chunk(root, seed)[1]).collect();
    let maps = copies_of(root, map).into_iter().map(|(name, _)| name);
    let Some(ObjectName::Pack(larger)) = maps.max() else {
        panic!("no map")
    };
    dead.push(larger);
    for backwards in [false, true] {
        let copy = copy_repository(root);
        let (repository, faults) = open_logged(copy.path());
        if backwards {
            faults.list_backwards();
        }
        let report = prune(&repository).unwrap();
        assert_eq!(report.retired, sorted(dead.clone()), "{backwards}");
    }

    // A copy without a tombstone is preferred, whatever the ids are.
    let smaller = packs_of_chunk(root, 0)[0];
    write_tombstone(root, &repository, vec![smaller]);
    dead.retain(|pack| *pack != packs_of_chunk(root, 0)[1]);
    assert_eq!(prune(&repository).unwrap().retired, sorted(dead));
}

/// The child: commits a backup in a session that is open until its input ends.
fn hold_session(root: &Path) {
    let repository = Repository::open(root).unwrap();
    let mut session = repository.start_session(&Default::default()).unwrap();
    eprintln!("open");
    io::stdin().read_line(&mut String::new()).unwrap();
    let content = store(&mut session, "", &noise_chunks(5..6)).unwrap();
    session.commit(content, &CancelToken::default()).unwrap();
}

#[test]
fn prune_is_refused_while_a_backup_runs() {
    run_as_child(hold_session);
    let dir = tempfile::tempdir().unwrap();
    let (repository, dead, _) = forget_first(dir.path());
    let child = Child::start("prune_is_refused_while_a_backup_runs", dir.path());
    assert_eq!(child.line(), "open");
    let before = files(dir.path());

    let start = Instant::now();
    let result = prune(&repository);

    assert!(matches!(result, Err(Error::Locked)), "{result:?}");
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(files(dir.path()) == before);
    child.finish();
    assert_eq!(backup_ids(&repository).len(), 2);
    assert_eq!(prune(&repository).unwrap().retired, dead);
}

#[test]
fn newer_versions_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (repository, ..) = forget_first(root);
    write_tombstone(root, &repository, vec![]);
    let index = names(root, ObjectKind::Index)[0];
    // The minor version of the configuration, and the major one of the others.
    let cases = [(ObjectName::Config, 10), (TOMBSTONE, 8), (index, 8)];
    for (name, position) in cases {
        let copy = copy_repository(root);
        raise_version(&path(copy.path(), name), position);
        let before = files(copy.path());

        let result = prune(&Repository::open(copy.path()).unwrap());

        let is_refused = matches!(result, Err(Error::Unsupported { .. }));
        assert!(is_refused, "{name}: {result:?}");
        assert!(files(copy.path()) == before, "{name}");
    }
}

#[test]
fn map_with_one_intact_copy_is_enough() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let backup = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    back_up_without_reuse(&repository, root, &noise_chunks(0..2));
    let copies = copies_of(root, map_ids(&repository, &backup)[0]);
    assert_eq!(copies.len(), 2);
    for damaged in [0, 1] {
        let copy = copy_repository(root);
        damage_copy(copy.path(), &copies[damaged]);
        let repository = Repository::open(copy.path()).unwrap();

        let report = prune(&repository).unwrap();

        // The bad one is always the one that is not kept.
        let ObjectName::Pack(intact) = copies[1 - damaged].0 else {
            panic!("{copies:?}")
        };
        assert!(!report.retired.contains(&intact));
        assert_eq!(report.retired.len(), 3);
        assert!(read_chunks(&repository, &backup).unwrap() == noise_chunks(0..2));
    }
}

/// A forget that was interrupted could be undone by a crash, after its packs were deleted.
#[test]
fn manifests_are_durable_before_anything_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let (_, dead, second) = forget_first(dir.path());
    let (repository, faults) = open_logged(dir.path());
    let opened = faults.log().len();

    assert_eq!(prune(&repository).unwrap().retired, dead);

    let log = faults.log().split_off(opened);
    assert_eq!(log[0], Op::OpenRead(ObjectName::Config));
    let position = |wanted: &dyn Fn(&Op) -> bool| log.iter().position(wanted).unwrap();
    let locked = position(&|op| *op == Op::Lock(LockName::Writer, LockMode::Exclusive));
    let listed = position(&|op| *op == Op::List(ObjectKind::Manifest));
    let durable = position(&|op| match op {
        Op::SyncNames(names) => names.contains(&ObjectName::Manifest(second)),
        _ => false,
    });
    let written = position(&|op| matches!(op, Op::CreateTmp(_)));
    assert!(locked < listed && listed < durable && durable < written);
}
