//! Emptying packs of which little is needed (repository-maintenance FR-18, FR-21, FR-28, BR-06,
//! BR-07).

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use imgtool_format::blob::BlobId;
use imgtool_format::header::ObjectId;
use imgtool_repo::storage::ObjectKind;
use imgtool_repo::{Error, Repository};

use common::fixture::{
    CHUNK_SIZE, back_up, back_up_without_reuse, copies_of, create, damage_copy, data_id, map_ids,
    names, noise_chunks, read_chunks,
};
use common::hooked::open_hooked;
use common::indexes::assert_tidy;
use common::pruned::{
    age_tombstones, copy_repository, pack_ids, packs_of_chunk, prune, prune_until_quiet,
};
use common::tombstoned::{damage, pack_of, tombstones, write_tombstone};
use common::verified::{open_logged, sorted, verify};

/// Two chunks to a pack.
const TWO_CHUNKS: u32 = 2 * CHUNK_SIZE;
/// All blobs of a backup are in one pack.
const LARGE: u32 = 16 << 20;

/// The packs that are not in `known`.
fn new_packs(root: &Path, known: &[ObjectId]) -> Vec<ObjectId> {
    let mut packs = pack_ids(root);
    packs.retain(|pack| !known.contains(pack));
    packs
}

fn chunk_id(seed: u64) -> BlobId {
    data_id(&noise_chunks(seed..seed + 1)[0])
}

#[test]
fn mostly_dead_pack_is_repacked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, TWO_CHUNKS);
    // The tiny blob makes the second pack one byte larger than twice a chunk.
    let chunks = [noise_chunks(0..2), vec![vec![1]], noise_chunks(2..4)].concat();
    let first = back_up(&repository, "", &chunks).unwrap();
    let (half, more) = (packs_of_chunk(root, 0), packs_of_chunk(root, 2));
    assert_eq!(
        [&half, &more],
        [&packs_of_chunk(root, 1), &packs_of_chunk(root, 3)]
    );
    let needed = [noise_chunks(1..2), noise_chunks(3..4)].concat();
    let second = back_up(&repository, "", &needed).unwrap();
    repository.forget(&[first]).unwrap();
    let known = pack_ids(root);

    let report = prune(&repository).unwrap();

    assert_eq!(report.repacked, more);
    assert!(report.retired.contains(&more[0]));
    assert!(!report.retired.contains(&half[0]));
    assert_eq!(
        tombstones(root, &repository).concat().len(),
        report.retired.len()
    );
    assert_eq!(new_packs(root, &known).len(), 1);
    assert_eq!(copies_of(root, chunk_id(3)).len(), 2);
    assert_eq!(copies_of(root, chunk_id(2)).len(), 1);
    assert!(read_chunks(&repository, &second).unwrap() == needed);

    prune_until_quiet(root);
    assert!(pack_ids(root).contains(&half[0]));
    assert!(!pack_ids(root).contains(&more[0]));
    assert!(read_chunks(&repository, &second).unwrap() == needed);
    assert_eq!(verify(&repository).findings.len(), 0);
}

#[test]
fn one_copy_of_a_duplicate_survives() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, LARGE);
    let chunks = noise_chunks(0..3);
    let first = back_up(&repository, "", &chunks).unwrap();
    let second = back_up_without_reuse(&repository, root, &chunks);
    assert_eq!(pack_ids(root).len(), 2);

    let runs = prune_until_quiet(root);

    // One writes the tombstone, and one deletes the pack.
    assert_eq!(runs, 2);
    for id in (0..3).map(chunk_id).chain(map_ids(&repository, &first)) {
        assert_eq!(copies_of(root, id).len(), 1);
    }
    for backup in [first, second] {
        assert!(read_chunks(&repository, &backup).unwrap() == chunks);
    }
    assert_tidy(root, &repository);
}

#[test]
fn retired_pack_is_emptied_and_later_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, LARGE);
    let backup = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    let old = pack_ids(root);
    write_tombstone(root, &repository, old.clone());

    let report = prune(&repository).unwrap();

    assert_eq!(report.repacked, old);
    // One tombstone is enough.
    assert_eq!(report.retired, []);
    assert_eq!(tombstones(root, &repository).concat(), old);
    let new = new_packs(root, &old);
    assert_eq!(new.len(), 1);
    age_tombstones(root);

    let report = prune(&repository).unwrap();

    assert_eq!((report.deleted, report.repacked), (old, vec![]));
    assert_eq!(pack_ids(root), new);
    assert!(read_chunks(&repository, &backup).unwrap() == noise_chunks(0..3));
    assert_tidy(root, &repository);
}

#[test]
fn pack_with_a_lost_blob_is_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, TWO_CHUNKS);
    let bad = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    let good = back_up(&repository, "", &noise_chunks(2..4)).unwrap();
    let (kept, emptied) = (packs_of_chunk(root, 0), packs_of_chunk(root, 2));
    write_tombstone(root, &repository, vec![kept[0], emptied[0]]);
    age_tombstones(root);
    damage_copy(root, &copies_of(root, chunk_id(0))[0]);
    let known = pack_ids(root);

    let report = prune(&repository).unwrap();

    assert_eq!(report.repacked, emptied);
    let new = new_packs(root, &known);
    assert_eq!(new.len(), 1);
    let [damaged] = &report.damaged[..] else {
        panic!("{:?}", report.damaged)
    };
    assert_eq!((damaged.pack, &damaged.backups), (kept[0], &vec![bad]));

    let report = prune(&repository).unwrap();

    assert_eq!((report.deleted, report.repacked), (emptied, vec![]));
    assert_eq!(report.damaged[0].backups, [bad]);
    assert_eq!(new_packs(root, &known), new);
    assert!(pack_ids(root).contains(&kept[0]));
    assert_eq!(copies_of(root, chunk_id(1)).len(), 1);
    assert!(read_chunks(&repository, &good).unwrap() == noise_chunks(2..4));
    prune_until_quiet(root);
}

/// Without a tombstone for the pack with the bad copy, each prune would rely on that copy again.
#[test]
fn bad_copy_beside_needed_blobs_does_not_keep_prune_busy() {
    let template = tempfile::tempdir().unwrap();
    let repository = create(template.path(), LARGE);
    let chunks = noise_chunks(0..4);
    let first = back_up(&repository, "", &chunks).unwrap();
    let second = back_up_without_reuse(&repository, template.path(), &chunks);
    let packs = pack_ids(template.path());
    // An aged tombstone for one of them, or for none. The copy in the first or second is bad.
    for (retired, damaged) in [(0, 1), (1, 0), (0, 0), (2, 0), (2, 1)] {
        let case = format!("retired {retired}, damaged {damaged}");
        let copy = copy_repository(template.path());
        let root = copy.path();
        if let Some(pack) = packs.get(retired) {
            write_tombstone(root, &repository, vec![*pack]);
        }
        let mut copies = copies_of(root, chunk_id(1));
        copies.sort_by_key(|(pack, _)| *pack);
        damage_copy(root, &copies[damaged]);

        prune_until_quiet(root);

        let repository = Repository::open(root).unwrap();
        assert_eq!(pack_ids(root).len(), 1, "{case}");
        assert_eq!(verify(&repository).findings.len(), 0, "{case}");
        for backup in [first, second] {
            assert!(
                read_chunks(&repository, &backup).unwrap() == chunks,
                "{case}"
            );
        }
        assert_tidy(root, &repository);
    }
}

#[test]
fn full_storage_during_repack_keeps_backups() {
    // The first new pack needs more than this.
    for room in [0, 70_000] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repository = create(root, TWO_CHUNKS);
        let first = back_up(&repository, "", &noise_chunks(0..4)).unwrap();
        let second = back_up(&repository, "", &noise_chunks(4..8)).unwrap();
        let dead = sorted([packs_of_chunk(root, 0), packs_of_chunk(root, 2)].concat());
        let retired = [packs_of_chunk(root, 4), packs_of_chunk(root, 6)].concat();
        repository.forget(&[first]).unwrap();
        write_tombstone(root, &repository, [dead.clone(), retired].concat());
        age_tombstones(root);
        let (repository, faults) = open_logged(root);
        faults.full_at(ObjectKind::Pack, room);

        let result = prune(&repository);

        assert!(matches!(result, Err(Error::StorageFull)), "{result:?}");
        assert!(!pack_ids(root).iter().any(|pack| dead.contains(pack)));
        assert!(read_chunks(&repository, &second).unwrap() == noise_chunks(4..8));

        prune_until_quiet(root);
        let repository = Repository::open(root).unwrap();
        assert_tidy(root, &repository);
        assert_eq!(names(root, ObjectKind::Tombstone), []);
        assert!(read_chunks(&repository, &second).unwrap() == noise_chunks(4..8));
    }
}

/// The packs whose needed blobs fit into one new pack are dealt with before the next are copied,
/// so that a repository with little room gets smaller, run by run.
#[test]
fn full_storage_during_repack_keeps_what_was_repacked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 3 * CHUNK_SIZE);
    let chunks = noise_chunks(0..12);
    let first = back_up(&repository, "", &chunks).unwrap();
    // One chunk of each pack is still needed.
    let needed: Vec<_> = chunks.iter().step_by(3).cloned().collect();
    let second = back_up(&repository, "", &needed).unwrap();
    repository.forget(&[first]).unwrap();
    let sources = sorted([0, 3, 6, 9].map(|seed| packs_of_chunk(root, seed)).concat());
    let (repository, faults) = open_logged(root);
    // Room for one new pack, but not for two.
    faults.full_at(ObjectKind::Pack, u64::from(3 * CHUNK_SIZE) + 30_000);

    let result = prune(&repository);

    assert!(matches!(result, Err(Error::StorageFull)), "{result:?}");
    let listed = tombstones(root, &repository).concat();
    let emptied = sources.iter().filter(|pack| listed.contains(pack)).count();
    assert_eq!(emptied, 3, "{listed:?}");
    let repository = Repository::open(root).unwrap();
    assert!(read_chunks(&repository, &second).unwrap() == needed);
    prune_until_quiet(root);
    assert!(sources.iter().all(|pack| !pack_ids(root).contains(pack)));
    assert!(read_chunks(&repository, &second).unwrap() == needed);
}

/// Prune is the one that found the damage, so a backup of an intact source has to repair it.
#[test]
fn lost_chunk_that_prune_read_is_stored_again() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, LARGE);
    let first = back_up(&repository, "", &noise_chunks(0..4)).unwrap();
    let needed = noise_chunks(1..2);
    let second = back_up(&repository, "", &needed).unwrap();
    repository.forget(&[first]).unwrap();
    let pack = packs_of_chunk(root, 1);
    damage_copy(root, &copies_of(root, chunk_id(1))[0]);

    let report = prune(&repository).unwrap();

    assert_eq!(report.damaged[0].backups, [second]);
    assert!(report.retired.contains(&pack[0]), "{:?}", report.retired);
    let third = back_up(&repository, "", &needed).unwrap();
    assert!(read_chunks(&repository, &third).unwrap() == needed);
    assert!(read_chunks(&repository, &second).unwrap() == needed);
}

/// Prunes a repository with a lost chunk, whose map is copied to a new pack. The old copy of the
/// map is damaged before call `damage_at` of the storage. Returns the number of calls.
fn prune_while_the_map_decays(damage_at: usize) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let repository = create(&root, 0);
    // With their map, as many blobs as the smallest set of entries has room for.
    let chunks = noise_chunks(0..63);
    let backup = back_up(&repository, "", &chunks).unwrap();
    let map = map_ids(&repository, &backup)[0];
    let lost = data_id(&chunks[1]);
    damage(&root, lost);
    let retired = [map, lost].map(|blob| pack_of(&root, blob));
    write_tombstone(&root, &repository, retired.to_vec());
    let copy = copies_of(&root, map)[0];
    let calls = Arc::new(AtomicUsize::new(0));
    let (counter, place) = (Arc::clone(&calls), root.clone());
    let repository = open_hooked(&root, move |call| {
        counter.store(call + 1, Ordering::Relaxed);
        if call == damage_at {
            damage_copy(&place, &copy);
        }
    });

    let result = prune(&repository);

    let is_expected = matches!(
        result,
        Ok(_) | Err(Error::Corrupt { .. } | Error::PruneStopped { .. })
    );
    assert!(is_expected, "{damage_at}: {result:?}");
    calls.load(Ordering::Relaxed)
}

/// At the end, the maps are read again to name the backups, and the copy in the new pack counts.
#[test]
fn new_copy_of_a_map_is_used_to_name_the_backups() {
    let calls = prune_while_the_map_decays(usize::MAX);
    for damage_at in calls - 6..calls {
        prune_while_the_map_decays(damage_at);
    }
}
