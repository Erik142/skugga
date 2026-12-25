//! `verify --retire-damaged`: marking packs with damaged blobs, so that later backups store those
//! again (repository-maintenance FR-08, FR-30, BR-03, BR-04).

mod common;

use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs};

use imgtool_format::header::ObjectId;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::storage::{ObjectKind, ObjectName};
use imgtool_repo::verify::DamagedObject;
use imgtool_repo::{Error, Repository};

use common::fault_storage::Op;
use common::fixture::{
    back_up, backup_ids, create, data_id, files, flip, map_ids, names, noise_chunks, store,
};
use common::tombstoned::{
    Damaged, TOMBSTONE, damage, others, pack_of, path, retire, tombstones, write_tombstone,
};
use common::verified::open_logged;

fn sorted(packs: impl Into<Vec<ObjectId>>) -> Vec<ObjectId> {
    common::verified::sorted(packs.into())
}

#[test]
fn only_packs_with_a_bad_copy_get_a_tombstone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    // Chunks 0 to 3 and their map belong to no backup in the end.
    let forgotten = back_up(&repository, "", &noise_chunks(0..4)).unwrap();
    let unreferenced_map = map_ids(&repository, &forgotten)[0];
    back_up(&repository, "", &noise_chunks(3..9)).unwrap();
    repository.forget(&[forgotten]).unwrap();
    let pack = |seed| {
        let chunk = &noise_chunks(seed..seed + 1)[0];
        pack_of(root, data_id(chunk))
    };
    let (unreadable, truncated, gone) = (pack(4), pack(5), pack(6));
    let mut expected = vec![pack(1), pack(7), pack_of(root, unreferenced_map)];
    expected.extend([unreadable, truncated]);
    for seed in [1, 7] {
        damage(root, data_id(&noise_chunks(seed..seed + 1)[0]));
    }
    damage(root, unreferenced_map);
    let file = path(root, ObjectName::Pack(truncated));
    let len = fs::metadata(&file).unwrap().len();
    let file = fs::OpenOptions::new().write(true).open(file).unwrap();
    file.set_len(len - 1).unwrap();
    fs::remove_file(path(root, ObjectName::Pack(gone))).unwrap();
    let before = others(root);
    let (repository, faults) = open_logged(root);
    faults.fail_reads_of(ObjectName::Pack(unreadable));

    let report = retire(&repository).unwrap();

    let expected = sorted(expected);
    assert_eq!(report.retired, expected);
    assert_eq!(report.deleted, []);
    assert_eq!(tombstones(root, &repository), [expected]);
    assert!(others(root) == before);
    // All 9 chunks and both maps, except those whose pack is truncated or gone.
    assert_eq!(report.verified.blobs_read, 9);
    let objects: Vec<_> = report.verified.findings.iter().map(|f| f.object).collect();
    assert!(objects.contains(&DamagedObject::File(ObjectName::Pack(gone))));
    assert_eq!(objects.len(), 6);
}

#[test]
fn nothing_is_written_if_all_is_well_or_known() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let chunks = noise_chunks(0..3);
    back_up(&repository, "", &chunks).unwrap();
    let intact = files(root);
    let report = retire(&repository).unwrap();
    assert_eq!((report.retired, report.deleted), (vec![], vec![]));
    assert!(files(root) == intact);

    damage(root, data_id(&chunks[1]));
    assert_eq!(retire(&repository).unwrap().retired.len(), 1);
    let first = files(root);
    let (repository, faults) = open_logged(root);
    let report = retire(&repository).unwrap();
    assert_eq!((report.retired, report.deleted), (vec![], vec![]));
    assert!(files(root) == first);
    let is_change = |op: &Op| matches!(op, Op::CreateTmp(_) | Op::Remove(_) | Op::Confirm);
    assert!(!faults.log().iter().any(is_change));

    // Only the pack that is not known yet gets a tombstone.
    damage(root, data_id(&chunks[2]));
    let report = retire(&repository).unwrap();
    assert_eq!(report.retired, [pack_of(root, data_id(&chunks[2]))]);
    assert_eq!(names(root, ObjectKind::Tombstone).len(), 2);
}

#[test]
fn damaged_tombstone_is_replaced() {
    let damaged = Damaged::new();
    let root = damaged.root();
    let before = others(root);
    let (repository, faults) = open_logged(root);
    let opened = faults.log().len();

    let report = retire(&repository).unwrap();

    assert_eq!(report.retired, [damaged.pack]);
    assert_eq!(report.deleted, [TOMBSTONE]);
    // It was there while everything was checked.
    let file = DamagedObject::File(TOMBSTONE);
    assert!(report.verified.findings.iter().any(|f| f.object == file));
    assert_eq!(tombstones(root, &repository), [vec![damaged.pack]]);
    let left = names(root, ObjectKind::Tombstone);
    assert_eq!(left.len(), 1);
    assert!(others(root) == before);

    let log = faults.log().split_off(opened);
    let position = |wanted: &dyn Fn(&Op) -> bool| log.iter().position(wanted).unwrap();
    let locked = position(&|op| matches!(op, Op::Lock(..)));
    let first_read = position(&|op| matches!(op, Op::List(_)));
    assert!(locked < first_read);
    let confirmed = position(&|op| *op == Op::Confirm);
    let published = position(&|op| matches!(op, Op::Publish(..)));
    let durable = position(&|op| *op == Op::SyncNames(left.clone()));
    let removed = position(&|op| *op == Op::Remove(TOMBSTONE));
    assert!(confirmed < published && published < durable && durable < removed);
    let is_pack = |op: &Op| matches!(op, Op::Read(ObjectName::Pack(_)));
    assert!(!log[confirmed..].iter().any(is_pack));
    assert_eq!(log[removed + 1..], [Op::SyncNames(vec![TOMBSTONE])]);
}

#[test]
fn damaged_tombstone_is_deleted_if_all_packs_are_intact() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    back_up(&repository, "", &noise_chunks(0..1)).unwrap();
    write_tombstone(dir.path(), &repository, vec![]);
    flip(dir.path(), TOMBSTONE, 70);

    let report = retire(&repository).unwrap();

    assert_eq!((report.retired, report.deleted), (vec![], vec![TOMBSTONE]));
    assert_eq!(names(dir.path(), ObjectKind::Tombstone), []);
}

/// It may be intact, so what it lists is not lost.
#[test]
fn unreadable_tombstone_stays() {
    let damaged = Damaged::new();
    // Readable for everybody else.
    flip(damaged.root(), TOMBSTONE, 70);
    let (repository, faults) = open_logged(damaged.root());
    faults.fail_reads_of(TOMBSTONE);

    let report = retire(&repository).unwrap();

    assert_eq!(report.retired, [damaged.pack]);
    assert_eq!(report.deleted, []);
    let expected = [vec![damaged.pack], vec![damaged.pack]];
    assert_eq!(tombstones(damaged.root(), &repository), expected);
}

/// What only that index lists was not read, so the damaged tombstone may know more.
#[test]
fn damaged_tombstone_stays_if_an_index_is_unusable() {
    for unreadable in [false, true] {
        let damaged = Damaged::new();
        let root = damaged.root();
        let index = names(root, ObjectKind::Index);
        back_up(&damaged.open(), "", &noise_chunks(5..6)).unwrap();
        let mut added = names(root, ObjectKind::Index);
        added.retain(|name| !index.contains(name));
        if !unreadable {
            flip(root, added[0], 100);
        }
        let (repository, faults) = open_logged(root);
        if unreadable {
            faults.fail_reads_of(added[0]);
        }

        let report = retire(&repository).unwrap();

        // The backup before has stored the chunk again.
        assert_eq!(report.retired, [damaged.pack]);
        assert_eq!(report.deleted, []);
        assert!(path(root, TOMBSTONE).exists());
    }
}

/// Tells the child process which repository to write to.
const CHILD_REPOSITORY: &str = "IMGTOOL_TEST_RETIRE_REPOSITORY";

/// The child: commits a backup in a session that is open until a line arrives.
fn hold_session(root: &Path) {
    let repository = Repository::open(root).unwrap();
    let mut session = repository.start_session(&Default::default()).unwrap();
    eprintln!("open");
    io::stdin().read_line(&mut String::new()).unwrap();
    let content = store(&mut session, "", &noise_chunks(5..6)).unwrap();
    session.commit(content, &CancelToken::default()).unwrap();
}

#[test]
fn retiring_damage_needs_the_writer_lock() {
    if let Some(root) = env::var_os(CHILD_REPOSITORY) {
        return hold_session(Path::new(&root));
    }
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let chunks = noise_chunks(0..1);
    back_up(&repository, "", &chunks).unwrap();
    damage(dir.path(), data_id(&chunks[0]));
    let mut child = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "retiring_damage_needs_the_writer_lock",
            "--nocapture",
        ])
        .env(CHILD_REPOSITORY, dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The child ends when its input does, so nothing here can leave it behind.
    let input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    assert_eq!(lines.next().unwrap().unwrap(), "open");

    let start = Instant::now();
    let result = retire(&repository);

    assert!(matches!(result, Err(Error::Locked)), "{result:?}");
    assert!(start.elapsed() < Duration::from_secs(1));
    assert_eq!(names(dir.path(), ObjectKind::Tombstone), []);
    drop(input);
    assert!(child.wait().unwrap().success());
    assert_eq!(backup_ids(&repository).len(), 2);
    assert_eq!(retire(&repository).unwrap().retired.len(), 1);
}

/// The damaged tombstone may be all that marks a bad pack that no index lists, so such a pack gets
/// a new one before the damaged one goes.
#[test]
fn unindexed_pack_keeps_a_tombstone_when_a_damaged_one_is_deleted() {
    let damaged = Damaged::new();
    let root = damaged.root();
    for name in names(root, ObjectKind::Index) {
        fs::remove_file(path(root, name)).unwrap();
    }

    let report = retire(&damaged.open()).unwrap();

    assert_eq!(report.deleted, [TOMBSTONE]);
    assert!(
        report.retired.contains(&damaged.pack),
        "{:?}",
        report.retired
    );
}
