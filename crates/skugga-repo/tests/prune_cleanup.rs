//! Index files and tombstones after packs were deleted (repository-maintenance FR-19, FR-20,
//! FR-23, FR-28, BR-08).

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use skugga_format::blob::{BlobId, BlobType, RECORD_HEADER_LEN};
use skugga_format::header::ObjectId;
use skugga_format::index::IndexedPack;
use skugga_format::pack::PackEntry;
use skugga_format::tombstone::Tombstone;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::{ObjectKind, ObjectName};
use skugga_repo::{Error, Repository};

use common::fault_storage::{Loss, NameLoss, Op};
use common::fixture::{
    back_up, chunk_size, create, files, flip, names, noise_chunks, read_chunks, write_file,
};
use common::indexes::{
    assert_tidy, existing_packs, indexes, indexes_in_force, listed_packs, write_index,
};
use common::pruned::{Duplicated, age_tombstones, copy_repository, pack_ids, prune};
use common::tombstoned::{TOMBSTONE, path, write_tombstone};
use common::verified::{open_logged, verify};

fn remove_indexes(root: &Path) {
    for name in names(root, ObjectKind::Index) {
        fs::remove_file(path(root, name)).unwrap();
    }
}

#[test]
fn no_index_lists_deleted_packs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let first = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    // The new index supersedes the damaged one, and lists the packs of the others again.
    flip(root, names(root, ObjectKind::Index)[0], 100);
    let second = back_up(&repository, "", &noise_chunks(1..4)).unwrap();
    repository.rebuild_index(&CancelToken::default()).unwrap();
    let third = back_up(&repository, "", &noise_chunks(3..6)).unwrap();
    let listed = listed_packs(root, &repository);
    assert!(listed.windows(2).any(|pair| pair[0] == pair[1]));
    repository.forget(&[first, second]).unwrap();
    assert!(!prune(&repository).unwrap().retired.is_empty());
    age_tombstones(root);

    let report = prune(&repository).unwrap();

    assert!(!report.deleted.is_empty());
    let repository = Repository::open(root).unwrap();
    assert_tidy(root, &repository);
    assert_eq!(verify(&repository).findings.len(), 0);
    assert!(read_chunks(&repository, &third).unwrap() == noise_chunks(3..6));
}

#[test]
fn sweep_works_on_full_storage() {
    let stored = Duplicated::new();
    let (repository, faults) = open_logged(stored.root());
    faults.full(0);

    let result = prune(&repository);

    assert!(matches!(result, Err(Error::StorageFull)), "{result:?}");
    assert_eq!(pack_ids(stored.root()), stored.packs[1]);
    stored.assert_readable();

    let repository = Repository::open(stored.root()).unwrap();
    assert_eq!(prune(&repository).unwrap().deleted, []);
    assert_tidy(stored.root(), &repository);
    stored.assert_readable();
}

/// Nothing is deleted by the second prune.
#[test]
fn packs_that_an_interrupted_sweep_deleted_are_taken_out_of_the_index() {
    let stored = Duplicated::new();
    for pack in &stored.packs[0] {
        fs::remove_file(path(stored.root(), ObjectName::Pack(*pack))).unwrap();
    }
    let repository = Repository::open(stored.root()).unwrap();

    let report = prune(&repository).unwrap();

    assert_eq!((report.deleted, report.retired), (vec![], vec![]));
    assert_tidy(stored.root(), &repository);
    assert_eq!(verify(&repository).findings.len(), 0);
}

/// C supersedes B, and B supersedes A, which is damaged. B lists a pack that is gone.
fn write_chain(stored: &Duplicated, repository: &Repository) {
    let root = stored.root();
    remove_indexes(root);
    let packs = existing_packs(root);
    let gone = IndexedPack::new(
        ObjectId::from_bytes([0xee; 16]),
        packs[0].entries().to_vec(),
        chunk_size(),
    );
    write_index(root, repository, (0xa, &[]), packs.clone());
    flip(
        root,
        ObjectName::Index(ObjectId::from_bytes([0xa; 16])),
        100,
    );
    write_index(root, repository, (0xb, &[0xa]), vec![gone.unwrap()]);
    write_index(root, repository, (0xc, &[0xb]), packs);
}

fn assert_chain_is_superseded(root: &Path, repository: &Repository, case: &str) {
    let in_force = indexes_in_force(root, repository);
    let old = [0xa, 0xb].map(|byte| ObjectId::from_bytes([byte; 16]));
    let has_old = old.iter().any(|id| in_force.contains_key(id));
    assert!(!has_old, "{case}: {:?}", in_force.keys());
}

/// If A or B came into force again, it would list deleted packs, or stop everything.
fn check_chain(loss: NameLoss, has_dead_packs: bool) {
    let stored = Duplicated::new();
    let root = stored.root();
    if !has_dead_packs {
        fs::remove_file(path(root, TOMBSTONE)).unwrap();
    }
    write_chain(&stored, &Repository::open(root).unwrap());
    interrupt_everywhere(root, loss, |copy, case| {
        let repository = Repository::open(copy).unwrap();
        assert_chain_is_superseded(copy, &repository, case);
        prune(&repository).unwrap();
        assert_chain_is_superseded(copy, &repository, case);
        // C stays if it lists no pack that is gone.
        let expected = 1 + usize::from(!has_dead_packs);
        assert_eq!(indexes(copy, &repository).len(), expected, "{case}");
    });
}

#[test]
fn superseded_indexes_never_come_back_after_a_deletion() {
    check_chain(NameLoss::All, true);
}

#[test]
fn superseded_indexes_never_come_back_after_a_deletion_that_lost_the_new_index() {
    check_chain(NameLoss::Publications, true);
}

#[test]
fn superseded_indexes_never_come_back_without_a_deletion() {
    check_chain(NameLoss::All, false);
}

#[test]
fn superseded_indexes_never_come_back_without_a_deletion_that_lost_the_new_index() {
    check_chain(NameLoss::Publications, false);
}

/// Stops the storage after each operation of a prune, each time in a copy of the repository, and
/// takes away the names that are not durable.
fn interrupt_everywhere(root: &Path, loss: NameLoss, check: impl Fn(&Path, &str)) {
    for n in 0.. {
        let copy = copy_repository(root);
        let (repository, faults) = open_logged(copy.path());
        faults.stop_after(faults.log().len() + n);
        let is_done = prune(&repository).is_ok();
        faults.lose_names(loss);
        faults.lose_unflushed(Loss::Drop);
        check(copy.path(), &format!("{loss:?} after {n}"));
        if is_done {
            return;
        }
    }
}

#[test]
fn tombstone_stays_as_long_as_one_of_its_packs_exists() {
    let stored = Duplicated::new();
    let root = stored.root();
    // The pack of this chunk stays, because the other copy is bad.
    stored.damage(1, 1);
    let repository = Repository::open(root).unwrap();
    let write = |byte: u8, packs: Vec<ObjectId>| {
        let id = ObjectId::from_bytes([byte; 16]);
        let tombstone = Tombstone::new(repository.id(), id, packs).unwrap();
        write_file(root, ObjectName::Tombstone(id), &tombstone.encode());
        ObjectName::Tombstone(id)
    };
    let used_up = write(1, vec![stored.pack_of(0, 0)]);
    let damaged = write(2, vec![stored.pack_of(0, 0)]);
    flip(root, damaged, 70);
    let unreadable = write(3, vec![stored.pack_of(0, 0)]);
    let (repository, faults) = open_logged(root);
    faults.fail_reads_of(unreadable);

    let report = prune(&repository).unwrap();

    assert_eq!(report.deleted.len(), 3);
    let left: BTreeSet<_> = names(root, ObjectKind::Tombstone).into_iter().collect();
    assert!(!left.contains(&used_up));
    assert!(
        [TOMBSTONE, damaged, unreadable]
            .iter()
            .all(|name| left.contains(name))
    );
    let unusable: BTreeSet<_> = report
        .unusable_tombstones
        .iter()
        .map(|it| it.file)
        .collect();
    assert_eq!(unusable, BTreeSet::from([damaged, unreadable]));
}

#[test]
fn prune_with_nothing_to_do_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    back_up(&repository, "", &noise_chunks(2..5)).unwrap();
    let before = files(root);
    let (repository, faults) = open_logged(root);

    prune(&repository).unwrap();

    assert!(files(root) == before);
    let is_write = |op: &Op| matches!(op, Op::CreateTmp(_) | Op::Remove(_));
    assert!(!faults.log().iter().any(is_write));
}

/// Two indexes disagree about a pack, and both list one that is gone.
#[test]
fn right_length_of_a_pack_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // All blobs are in one pack.
    let repository = create(root, 16 << 20);
    let backup = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    let pack = existing_packs(root).remove(0);
    let wrong = IndexedPack::new(pack.id(), pack.entries()[..2].to_vec(), chunk_size()).unwrap();
    let gone = ObjectId::from_bytes([0xee; 16]);
    let gone = IndexedPack::new(gone, pack.entries().to_vec(), chunk_size()).unwrap();
    for (first, second) in [(&pack, &wrong), (&wrong, &pack)] {
        remove_indexes(root);
        write_index(
            root,
            &repository,
            (1, &[]),
            vec![gone.clone(), first.clone()],
        );
        write_index(
            root,
            &repository,
            (2, &[]),
            vec![second.clone(), gone.clone()],
        );

        prune(&repository).unwrap();

        let indexes = indexes(root, &repository).into_values();
        let listed: Vec<_> = indexes
            .map(|index| index.unwrap().packs().to_vec())
            .collect();
        assert_eq!(listed, [vec![pack.clone()]]);
        assert!(read_chunks(&repository, &backup).unwrap() == noise_chunks(0..3));
    }
}

/// The index files that supersede others are durable before those are deleted, and all of that
/// happens before others may read again.
#[test]
fn superseded_files_are_deleted_last() {
    let stored = Duplicated::new();
    let (repository, faults) = open_logged(stored.root());

    prune(&repository).unwrap();

    let log = faults.log();
    let position = |wanted: &dyn Fn(&Op) -> bool| log.iter().position(wanted).unwrap();
    let last = |wanted: &dyn Fn(&Op) -> bool| log.iter().rposition(wanted).unwrap();
    let packs_gone = last(&|op| matches!(op, Op::Remove(ObjectName::Pack(_))));
    let published = position(&|op| matches!(op, Op::Publish(_, ObjectName::Index(_))));
    let Op::Publish(_, new) = &log[published] else {
        unreachable!()
    };
    let flushed = last(&|op| *op == Op::SyncPublished(*new));
    let durable = last(&|op| matches!(op, Op::SyncNames(names) if names.contains(new)));
    let superseded = position(&|op| matches!(op, Op::Remove(ObjectName::Index(_))));
    let tombstone = position(&|op| matches!(op, Op::Remove(ObjectName::Tombstone(_))));
    let steps = [
        packs_gone, published, flushed, durable, superseded, tombstone,
    ];
    assert!(steps.is_sorted(), "{steps:?}");
}

/// An index lists other blobs for a pack than it has, and a damaged copy of the pack in its place.
#[test]
fn directory_of_a_pack_is_believed_and_not_only_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 1 << 20);
    let backup = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    let real = existing_packs(root).remove(0);
    let invented = real.entries().iter().map(|entry| {
        let mut id = *entry.info.id.as_bytes();
        id[0] ^= 0xff;
        let mut entry: PackEntry = *entry;
        entry.info.id = BlobId::from_bytes(id);
        entry
    });
    let invented = IndexedPack::new(real.id(), invented.collect(), chunk_size()).unwrap();
    let copy = ObjectId::from_bytes([0x33; 16]);
    let file = fs::read(path(root, ObjectName::Pack(real.id()))).unwrap();
    write_file(root, ObjectName::Pack(copy), &file);
    let is_data = |entry: &&PackEntry| entry.info.blob_type == BlobType::Data;
    let damaged = real.entries().iter().find(is_data).unwrap();
    let position = damaged.offset as usize + RECORD_HEADER_LEN;
    flip(root, ObjectName::Pack(copy), position);
    let claimed = IndexedPack::new(copy, real.entries().to_vec(), chunk_size()).unwrap();
    remove_indexes(root);
    write_index(root, &repository, (1, &[]), vec![invented, claimed]);
    write_tombstone(root, &repository, vec![real.id()]);
    age_tombstones(root);

    let report = prune(&repository).unwrap();

    assert_eq!(report.deleted, []);
    remove_indexes(root);
    let cancel = CancelToken::default();
    repository.rebuild_index(&cancel).unwrap();
    assert!(read_chunks(&repository, &backup).unwrap() == noise_chunks(0..3));
}

/// Every file of a share that disappeared is reported as not found. A tombstone must not be
/// deleted because of that, if the share comes back in time.
// Windows refuses to rename a directory that holds open files.
#[cfg(unix)]
#[test]
fn packs_of_a_lost_share_do_not_count_as_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repository");
    let away = dir.path().join("away");
    let repository = create(&root, 0);
    back_up(&repository, "", &noise_chunks(0..1)).unwrap();
    let used: Vec<_> = pack_ids(&root).iter().map(|id| id.as_bytes()[0]).collect();
    let free = (0..=u8::MAX).filter(|byte| !used.contains(byte)).take(2);
    let packs: Vec<_> = free.map(|byte| ObjectId::from_bytes([byte; 16])).collect();
    for pack in &packs {
        let shard = format!("{:02x}", pack.as_bytes()[0]);
        let outside = dir.path().join(&shard);
        write_file(&root, ObjectName::Pack(*pack), b"content");
        fs::rename(root.join("packs").join(&shard), &outside).unwrap();
        std::os::unix::fs::symlink(outside, root.join("packs").join(shard)).unwrap();
    }
    common::tombstoned::write_tombstone(&root, &repository, packs.clone());
    let (repository, faults) = open_logged(&root);
    let opened = faults.log().len();
    prune(&repository).unwrap();
    let log = faults.log();
    let asked = |pack: &ObjectId| {
        let op = Op::Len(ObjectName::Pack(*pack));
        opened + log[opened..].iter().position(|it| *it == op).unwrap()
    };
    let [first, second] = [asked(&packs[0]), asked(&packs[1])];
    assert_eq!(second, first + 1);
    let (repository, faults) = open_logged(&root);
    let rename = |from: &Path, to: &Path| {
        let (from, to) = (from.to_owned(), to.to_owned());
        move || fs::rename(from, to).unwrap()
    };
    faults.call_after(first, rename(&root, &away));
    faults.call_after(second + 1, rename(&away, &root));

    let result = prune(&repository);

    assert!(matches!(result, Err(Error::Storage { .. })), "{result:?}");
    let place = [&away, &root][usize::from(root.exists())];
    assert!(path(place, TOMBSTONE).exists());
}
