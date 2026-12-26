//! A pack is deleted only if every condition holds (repository-maintenance FR-17, FR-23, BR-01,
//! BR-03, BR-06, BR-07).

mod common;

use std::fs;
use std::path::Path;

use skugga_format::blob::BlobType;
use skugga_format::header::ObjectId;
use skugga_repo::cancel::CancelToken;
#[cfg(unix)]
use skugga_repo::storage::{LockMode, LockName};
use skugga_repo::storage::{ObjectKind, ObjectName};
use skugga_repo::{Error, Repository};
use tempfile::TempDir;

use common::fault_storage::{Faults, Op};
#[cfg(unix)]
use common::fixture::store;
use common::fixture::{back_up, create, flip, names, noise_chunks, read_chunks};
#[cfg(unix)]
use common::hooked::open_hooked;
#[cfg(unix)]
use common::pruned::copy_repository;
use common::pruned::{Duplicated, age_tombstones, pack_ids, packs_of_chunk, prune};
use common::tombstoned::{TOMBSTONE, path, write_tombstone};
use common::verified::{open_logged, sorted};

/// The writer of the first session has lost its lock, so that another one gets it.
#[cfg(unix)]
#[test]
fn revived_pack_is_not_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    let known = pack_ids(root);
    let first = back_up(&repository, "", &noise_chunks(5..8)).unwrap();
    let mut revived = pack_ids(root);
    revived.retain(|pack| !known.contains(pack));
    let mut session = repository.start_session(&Default::default()).unwrap();
    fs::remove_file(root.join("locks/writer")).unwrap();
    let other = Repository::open(root).unwrap();
    other.forget(&[first]).unwrap();
    assert_eq!(prune(&other).unwrap().retired, revived);
    let content = store(&mut session, "", &noise_chunks(5..8)).unwrap();
    assert_eq!(session.report().stored_bytes, 0);
    let second = session.commit(content, &CancelToken::default()).unwrap();
    age_tombstones(root);

    let report = prune(&other).unwrap();

    assert_eq!(report.deleted, []);
    assert!(revived.iter().all(|pack| pack_ids(root).contains(pack)));
    assert!(read_chunks(&other, &second).unwrap() == noise_chunks(5..8));
}

#[test]
fn kept_copy_is_checked_before_deletion() {
    let stored = Duplicated::new();
    stored.damage(1, 1);
    let repository = Repository::open(stored.root()).unwrap();
    let (needed, bad) = (stored.pack_of(0, 1), stored.pack_of(1, 1));

    let report = prune(&repository).unwrap();

    let mut expected = stored.packs[0].clone();
    expected.retain(|pack| *pack != needed);
    assert_eq!(report.deleted, expected);
    let [damaged] = &report.damaged[..] else {
        panic!("{:?}", report.damaged)
    };
    assert_eq!(damaged.pack, bad);
    let object = ObjectName::Pack(bad);
    let is_named = matches!(damaged.error, Error::Corrupt { object: it, .. } if it == object);
    assert!(is_named, "{:?}", damaged.error);
    assert_eq!(damaged.backups, []);
    stored.assert_readable();
}

#[test]
fn packs_of_a_blob_without_an_intact_copy_stay() {
    let stored = Duplicated::new();
    stored.damage(0, 1);
    stored.damage(1, 1);
    let bad = sorted(vec![stored.pack_of(0, 1), stored.pack_of(1, 1)]);
    let repository = Repository::open(stored.root()).unwrap();
    let unaffected = back_up(&repository, "", &noise_chunks(2..4)).unwrap();

    let report = prune(&repository).unwrap();

    let mut expected = stored.packs[0].clone();
    expected.retain(|pack| !bad.contains(pack));
    assert_eq!(report.deleted, expected);
    let left = pack_ids(stored.root());
    assert!(bad.iter().all(|pack| left.contains(pack)));
    let damaged: Vec<_> = report.damaged.iter().map(|it| it.pack).collect();
    assert_eq!(damaged, bad);
    for damaged in &report.damaged {
        assert_eq!(damaged.backups, sorted(stored.backups.to_vec()));
    }
    assert!(read_chunks(&repository, &unaffected).unwrap() == noise_chunks(2..4));
}

/// Stores the chunks in a session that ends before it publishes an index. Returns its packs.
fn leave_packs(repository: &Repository, root: &Path, chunks: &[Vec<u8>]) -> Vec<ObjectId> {
    let known = pack_ids(root);
    let mut session = repository.start_session(&Default::default()).unwrap();
    for chunk in chunks {
        let cancel = CancelToken::default();
        session.put(BlobType::Data, chunk, &cancel).unwrap();
    }
    drop(session);
    let mut left = pack_ids(root);
    left.retain(|pack| !known.contains(pack));
    left
}

#[test]
fn orphaned_packs_are_reclaimed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let backup = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    let needed = pack_ids(root);
    let orphaned = leave_packs(&repository, root, &noise_chunks(5..8));
    assert_eq!(orphaned.len(), 3);

    assert_eq!(prune(&repository).unwrap().retired, orphaned);
    age_tombstones(root);
    assert_eq!(prune(&repository).unwrap().deleted, orphaned);

    assert_eq!(pack_ids(root), needed);
    let next = back_up(&repository, "", &noise_chunks(5..8)).unwrap();
    assert!(read_chunks(&repository, &next).unwrap() == noise_chunks(5..8));
    assert!(read_chunks(&repository, &backup).unwrap() == noise_chunks(0..2));
}

/// Without a directory nobody could ever use the pack, but it may just be unreadable now.
#[test]
fn orphaned_pack_without_a_directory_is_deleted_unless_it_cannot_be_read() {
    for is_unreadable in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repository = create(root, 0);
        back_up(&repository, "", &noise_chunks(0..2)).unwrap();
        let orphaned = leave_packs(&repository, root, &noise_chunks(5..6));
        write_tombstone(root, &repository, orphaned.clone());
        age_tombstones(root);
        let (repository, faults) = open_logged(root);
        let name = ObjectName::Pack(orphaned[0]);
        if is_unreadable {
            faults.fail_reads_of(name);
        } else {
            let len = fs::metadata(path(root, name)).unwrap().len();
            flip(root, name, len as usize - 1);
        }

        let report = prune(&repository).unwrap();

        assert_eq!(report.deleted == orphaned, !is_unreadable);
        assert_eq!(pack_ids(root).contains(&orphaned[0]), is_unreadable);
        let damaged: Vec<_> = report.damaged.iter().map(|it| it.pack).collect();
        assert_eq!(damaged == orphaned, is_unreadable, "{damaged:?}");
    }
}

/// A repository in which only the backup of chunk 5 needs the pack of that chunk, which has an old
/// tombstone.
struct Deletable {
    dir: TempDir,
    pack: ObjectId,
    backup: ObjectId,
}

impl Deletable {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repository = create(root, 0);
        back_up(&repository, "", &noise_chunks(0..2)).unwrap();
        let backup = back_up(&repository, "", &noise_chunks(5..6)).unwrap();
        let pack = packs_of_chunk(root, 5)[0];
        write_tombstone(root, &repository, vec![pack]);
        age_tombstones(root);
        Self { dir, pack, backup }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn is_deleted(&self) -> bool {
        !pack_ids(self.root()).contains(&self.pack)
    }

    /// Stores the chunk again in a pack that no index lists, and returns that.
    fn add_unindexed_copy(&self, repository: &Repository) -> ObjectId {
        let (index, hidden) = (self.root().join("index"), self.root().join("hidden"));
        fs::rename(&index, &hidden).unwrap();
        let packs = leave_packs(repository, self.root(), &noise_chunks(5..6));
        fs::rename(&hidden, &index).unwrap();
        packs[0]
    }
}

/// Whether the backup is forgotten, and what else is done.
type Case = (&'static str, bool, fn(&Deletable, &Repository, &Faults));

const NOT_DELETED: [Case; 9] = [
    ("no tombstone", true, |it, _, _| {
        fs::remove_file(path(it.root(), TOMBSTONE)).unwrap();
    }),
    ("young tombstone", true, |it, repository, _| {
        write_tombstone(it.root(), repository, vec![it.pack]);
    }),
    ("damaged tombstone", true, |it, _, _| {
        flip(it.root(), TOMBSTONE, 70);
        age_tombstones(it.root());
    }),
    ("unreadable tombstone", true, |_, _, faults| {
        faults.fail_reads_of(TOMBSTONE);
    }),
    ("lost lock", true, |_, _, faults| faults.fail_confirm()),
    ("the pack has the kept copy", false, |_, _, _| {}),
    (
        "other copy in an unindexed pack",
        false,
        |it, repository, _| {
            assert_ne!(it.add_unindexed_copy(repository), it.pack);
        },
    ),
    (
        "other copy in a truncated pack",
        false,
        |it, repository, _| {
            let other = it.add_unindexed_copy(repository);
            repository.rebuild_index(&CancelToken::default()).unwrap();
            let file = path(it.root(), ObjectName::Pack(other));
            let len = fs::metadata(&file).unwrap().len();
            let file = fs::File::options().write(true).open(file).unwrap();
            file.set_len(len - 1).unwrap();
        },
    ),
    ("other copy damaged", false, |it, repository, _| {
        let other = it.add_unindexed_copy(repository);
        repository.rebuild_index(&CancelToken::default()).unwrap();
        flip(it.root(), ObjectName::Pack(other), 200);
    }),
];

#[test]
fn pack_stays_if_one_condition_is_violated() {
    let control = Deletable::new();
    let repository = Repository::open(control.root()).unwrap();
    repository.forget(&[control.backup]).unwrap();
    assert_eq!(prune(&repository).unwrap().deleted, [control.pack]);

    // The second control: with a good copy, a live blob does not keep the pack.
    let control = Deletable::new();
    let repository = Repository::open(control.root()).unwrap();
    control.add_unindexed_copy(&repository);
    repository.rebuild_index(&CancelToken::default()).unwrap();
    assert_eq!(prune(&repository).unwrap().deleted, [control.pack]);

    for (case, is_forgotten, violate) in NOT_DELETED {
        let it = Deletable::new();
        let (repository, faults) = open_logged(it.root());
        violate(&it, &repository, &faults);
        if is_forgotten {
            Repository::open(it.root())
                .unwrap()
                .forget(&[it.backup])
                .unwrap();
        }

        let result = prune(&repository);

        assert!(!it.is_deleted(), "{case}");
        assert_eq!(result.is_err(), case == "lost lock", "{case}: {result:?}");
        if !is_forgotten {
            let chunks = read_chunks(&repository, &it.backup);
            assert!(chunks.unwrap() == noise_chunks(5..6), "{case}");
        }
    }
}

/// The operations of a prune.
fn log_of_prune(root: &Path) -> Vec<Op> {
    let (repository, faults) = open_logged(root);
    let opened = faults.log().len();
    prune(&repository).unwrap();
    faults.log().split_off(opened)
}

/// Another repository takes the place right before the lock for readers is taken. Its files have
/// the same names here, so a deletion would show.
// Windows refuses to rename a directory that holds open files.
#[cfg(unix)]
#[test]
fn repository_that_was_replaced_after_the_mark_is_left_alone() {
    let it = Deletable::new();
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("repository");
    let repository = Repository::open(it.root()).unwrap();
    repository.forget(&[it.backup]).unwrap();
    let original = copy_repository(it.root());
    let no_readers = Op::Lock(LockName::Readers, LockMode::Exclusive);
    let log = log_of_prune(it.root());
    let locked = log.iter().position(|op| *op == no_readers).unwrap();
    fs::rename(original.path(), &root).unwrap();
    let away = parent.path().join("away");
    let (from, to) = (root.clone(), away.clone());
    let hooked = open_hooked(&root, move |call| {
        if call == locked {
            fs::rename(&from, &to).unwrap();
            replace_by_another(&to, &from);
        }
    });

    let result = prune(&hooked);

    assert!(matches!(result, Err(Error::Storage { .. })), "{result:?}");
    for place in [root, away] {
        assert!(pack_ids(&place).contains(&it.pack), "{}", place.display());
    }
}

/// Copies a repository and gives the copy another configuration.
#[cfg(unix)]
fn replace_by_another(from: &Path, to: &Path) {
    let copy = copy_repository(from);
    let other = tempfile::tempdir().unwrap();
    create(other.path(), 0);
    fs::copy(other.path().join("repo.cfg"), copy.path().join("repo.cfg")).unwrap();
    fs::rename(copy.path(), to).unwrap();
}

/// Everything that a deletion relies on, whoever wrote it.
#[test]
fn everything_is_durable_before_the_first_deletion() {
    let stored = Duplicated::new();
    let root = stored.root();
    let expected: Vec<_> = [ObjectKind::Manifest, ObjectKind::Index, ObjectKind::Pack]
        .into_iter()
        .flat_map(|kind| names(root, kind))
        .collect();

    let log = log_of_prune(root);

    let is_removal = |op: &Op| matches!(op, Op::Remove(_));
    let first = log.iter().position(is_removal).unwrap();
    let durable: Vec<_> = log[..first]
        .iter()
        .filter_map(|op| match op {
            Op::SyncNames(names) => Some(names),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(expected.iter().all(|name| durable.contains(&name)));
    let confirmed = log[..first].iter().rposition(|op| *op == Op::Confirm);
    let read = log[..first]
        .iter()
        .rposition(|op| matches!(op, Op::Read(ObjectName::Pack(_))));
    assert!(confirmed > read, "{confirmed:?}, {read:?}");
}

#[test]
fn nothing_is_deleted_while_somebody_reads() {
    let stored = Duplicated::new();
    let other = Repository::open(stored.root()).unwrap();
    let repository = Repository::open(stored.root()).unwrap();
    let before = pack_ids(stored.root());
    let reader = other.reader().unwrap();

    let report = prune(&repository).unwrap();

    assert!(report.is_sweep_skipped);
    assert_eq!(report.deleted, []);
    assert_eq!(pack_ids(stored.root()), before);
    drop(reader);
    let report = prune(&repository).unwrap();
    assert!(!report.is_sweep_skipped);
    assert_eq!(report.deleted, stored.packs[0]);
    stored.assert_readable();
}
