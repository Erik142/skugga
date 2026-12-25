//! Every kind of damage, the quick check and chosen backups (repository-maintenance FR-02, FR-03,
//! FR-05 to FR-07, BR-05).

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use imgtool_format::blob::{BlobId, BlobType};
use imgtool_format::header::{self, ObjectId, TRAILER_LEN};
use imgtool_format::region_map::Chunk;
use imgtool_format::tombstone::Tombstone;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::storage::{ObjectKind, ObjectName};
use imgtool_repo::verify::{DamagedObject, VerifyOptions};
use imgtool_repo::{Error, Repository};
use tempfile::TempDir;

use common::fixture::{
    CHUNK_SIZE, back_up, back_up_without_reuse, content, copies_of, create, damage_copy, data_id,
    flip, forge_backup, map_ids, names, noise, noise_chunks, record_reads, region_map, write_file,
};
use common::verified::{QUICK, damage, open_logged, sorted, verify, verify_with};

const TOMBSTONE: ObjectName = ObjectName::Tombstone(ObjectId::from_bytes([7; 16]));

fn path(root: &Path, name: ObjectName) -> PathBuf {
    root.join(name.to_string())
}

fn truncate(root: &Path, name: ObjectName) {
    let bytes = fs::read(path(root, name)).unwrap();
    write_file(root, name, &bytes[..bytes.len() - 1]);
}

/// The pack with the only copy of this chunk.
fn pack_of(root: &Path, raw: &[u8]) -> ObjectName {
    let copies = copies_of(root, data_id(raw));
    assert_eq!(copies.len(), 1);
    copies[0].0
}

fn write_tombstone(root: &Path, repository: &Repository, packs: Vec<ObjectId>) {
    let ObjectName::Tombstone(id) = TOMBSTONE else {
        unreachable!()
    };
    let tombstone = Tombstone::new(repository.id(), id, packs).unwrap();
    write_file(root, TOMBSTONE, &tombstone.encode());
}

/// A backup of one full chunk whose data blob is shorter than that. Returns its pack too.
fn back_up_short_blob(root: &Path, repository: &Repository) -> (ObjectName, ObjectId) {
    let cancel = CancelToken::default();
    let raw = noise(99, 60_000);
    let map = region_map(vec![Chunk::Data(data_id(&raw))]).encode();
    let valid = region_map(vec![Chunk::Zero]).encode();
    let mut session = repository.start_session(&Default::default()).unwrap();
    session.put(BlobType::Data, &raw, &cancel).unwrap();
    let map = session.put(BlobType::Map, &map, &cancel).unwrap();
    let valid = session.put(BlobType::Map, &valid, &cancel).unwrap();
    session.commit(content("", 1, valid), &cancel).unwrap();
    let backup = forge_backup(root, repository, u64::from(CHUNK_SIZE), map);
    (pack_of(root, &raw), backup)
}

type Expected = Vec<(DamagedObject, Vec<ObjectId>)>;

/// A repository with one blob in each pack and eight kinds of damage, sorted by object.
fn damaged_repository() -> (TempDir, Expected) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let chunks = noise_chunks(0..9);
    let (short, with_short) = back_up_short_blob(root, &repository);
    let with_map = back_up(&repository, "", &chunks[..1]).unwrap();
    let with_manifest = back_up(&repository, "", &chunks[..2]).unwrap();
    let with_chunks = back_up(&repository, "", &chunks[2..6]).unwrap();
    let indexes = names(root, ObjectKind::Index);
    let with_index = back_up(&repository, "", &chunks[6..]).unwrap();
    let mut index = names(root, ObjectKind::Index);
    index.retain(|name| !indexes.contains(name));

    let map = copies_of(root, map_ids(&repository, &with_map)[0])[0];
    damage_copy(root, &map);
    let manifest = ObjectName::Manifest(with_manifest);
    flip(root, manifest, 100);
    flip(root, index[0], 100);
    let [altered, missing, truncated] = [2, 3, 4].map(|chunk| pack_of(root, &chunks[chunk]));
    damage_copy(root, &copies_of(root, data_id(&chunks[2]))[0]);
    fs::remove_file(path(root, missing)).unwrap();
    truncate(root, truncated);
    write_tombstone(root, &repository, vec![]);
    flip(root, TOMBSTONE, 70);

    let mut expected = vec![
        (short, vec![with_short]),
        (map.0, vec![with_map]),
        (manifest, vec![with_manifest]),
        (index[0], vec![with_index]),
        (altered, vec![with_chunks]),
        (missing, vec![with_chunks]),
        (truncated, vec![with_chunks]),
        (TOMBSTONE, vec![]),
    ];
    expected.sort();
    let objects = expected.into_iter();
    let expected = objects.map(|(name, backups)| (DamagedObject::File(name), backups));
    (dir, expected.collect())
}

#[test]
fn verify_continues_after_damage() {
    let (dir, expected) = damaged_repository();

    let report = verify(&Repository::open(dir.path()).unwrap());

    assert_eq!(damage(&report), expected);
    for finding in &report.findings {
        let object = finding.object;
        match &finding.error {
            Error::Corrupt { object: file, .. } => assert_eq!(DamagedObject::File(*file), object),
            Error::Missing { object: missing } => {
                assert_eq!(missing.to_string(), object.to_string());
            }
            other => panic!("{object:?}: {other:?}"),
        }
    }
}

#[test]
fn verify_tolerates_damaged_second_copy() {
    for (damaged, is_map) in [(0, false), (1, false), (0, true), (1, true)] {
        check_damaged_second_copy(damaged, is_map);
    }
}

fn check_damaged_second_copy(damaged: usize, is_map: bool) {
    let case = format!("copy {damaged}, map: {is_map}");
    let chunks = noise_chunks(0..2);
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let backup = back_up(&repository, "", &chunks).unwrap();
    back_up_without_reuse(&repository, dir.path(), &chunks);
    let map: BlobId = map_ids(&repository, &backup)[0];
    let blob = if is_map { map } else { data_id(&chunks[0]) };
    let copies = copies_of(dir.path(), blob);
    assert_eq!(copies.len(), 2);
    damage_copy(dir.path(), &copies[damaged]);

    let report = verify(&repository);

    let [finding] = &report.findings[..] else {
        panic!("{case}: {report:?}");
    };
    assert_eq!(finding.object, DamagedObject::File(copies[damaged].0));
    assert!(!finding.is_damage, "{case}");
    assert_eq!(finding.backups, [], "{case}");
    assert_eq!(report.blobs_read, 6, "{case}");

    damage_copy(dir.path(), &copies[1 - damaged]);
    let both = damage(&verify(&repository));
    assert_eq!(both.len(), 2, "{case}");
    assert!(both.iter().all(|(_, backups)| backups.len() == 2));
}

#[test]
fn quick_verify_reads_no_data_blobs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let chunks = noise_chunks(0..3);
    let backup = back_up(&repository, "", &chunks).unwrap();
    damage_copy(root, &copies_of(root, data_id(&chunks[0]))[0]);
    let missing = pack_of(root, &chunks[1]);
    fs::remove_file(path(root, missing)).unwrap();
    let (map_pack, map) = copies_of(root, map_ids(&repository, &backup)[0])[0];

    let (repository, faults) = open_logged(root);
    let report = verify_with(&repository, &QUICK);

    let missing = DamagedObject::File(missing);
    assert_eq!(damage(&report), [(missing, vec![backup])]);
    let reads = record_reads(root, faults.reads());
    // Once to follow it, and once more to name the backup.
    let start = u64::from(map.offset);
    let read = (map_pack, start, start + map.info.record_len());
    assert_eq!(reads, [read, read]);
    assert_eq!(report.blobs_read, 1);
}

/// Names, bytes and times of all files outside `locks/`.
fn files(directory: &Path) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            found.insert(path.clone(), (fs::read(&path).unwrap(), modified));
        } else if !path.ends_with("locks") {
            found.extend(files(&path));
        }
    }
    found
}

#[test]
fn verify_changes_nothing() {
    let (dir, expected) = damaged_repository();
    write_file(
        dir.path(),
        ObjectName::Tmp(ObjectId::from_bytes([1; 16])),
        b"left",
    );
    let before = files(dir.path());
    assert!(before.len() > 20);
    let repository = Repository::open(dir.path()).unwrap();

    for options in [VerifyOptions::default(), QUICK] {
        let report = verify_with(&repository, &options);

        // Only the changed data blob goes unnoticed.
        let found = expected.len() - usize::from(options.quick);
        assert_eq!(report.findings.len(), found);
        assert!(files(dir.path()) == before);
    }
}

/// Turns a file that ends with a trailer into one written by format version 1.1.
fn raise_minor_version(path: &Path) {
    let mut file = fs::read(path).unwrap();
    file.truncate(file.len() - TRAILER_LEN);
    file[10..12].copy_from_slice(&1_u16.to_le_bytes());
    header::seal(&mut file);
    fs::write(path, file).unwrap();
}

#[test]
fn newer_minor_version_is_verified() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let backup = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    write_tombstone(root, &repository, vec![]);
    let index = names(root, ObjectKind::Index)[0];
    let manifest = ObjectName::Manifest(backup);
    for name in [ObjectName::Config, index, manifest, TOMBSTONE] {
        raise_minor_version(&path(root, name));
    }

    let report = verify(&Repository::open(root).unwrap());

    assert_eq!(damage(&report), []);
    assert_eq!((report.backups, report.blobs_read), (1, 3));
}

#[test]
fn unreferenced_pack_may_be_gone_but_not_truncated() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let chunks = noise_chunks(0..3);
    let forgotten = back_up(&repository, "", &chunks).unwrap();
    back_up(&repository, "", &chunks[..1]).unwrap();
    fs::remove_file(path(root, ObjectName::Manifest(forgotten))).unwrap();
    let [gone, truncated] = [1, 2].map(|chunk| pack_of(root, &chunks[chunk]));

    fs::remove_file(path(root, gone)).unwrap();
    let report = verify(&repository);
    let [finding] = &report.findings[..] else {
        panic!("{report:?}");
    };
    assert_eq!(finding.object, DamagedObject::File(gone));
    assert!(!finding.is_damage, "{finding:?}");

    truncate(root, truncated);
    let report = verify(&repository);
    let mut damaged = report.findings.iter().filter(|f| f.is_damage);
    let finding = damaged.next().unwrap();
    assert_eq!(finding.object, DamagedObject::File(truncated));
    assert_eq!(finding.backups, []);
    assert_eq!((report.findings.len(), damaged.count()), (2, 0));
}

#[test]
fn only_the_content_of_chosen_backups_is_checked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let chunks = noise_chunks(0..4);
    let first = back_up(&repository, "", &chunks[..2]).unwrap();
    let second = back_up(&repository, "", &chunks[1..]).unwrap();
    let third = back_up(&repository, "", &chunks[..1]).unwrap();
    damage_copy(root, &copies_of(root, data_id(&chunks[3]))[0]);
    flip(root, ObjectName::Manifest(third), 100);
    let options = |backups: &[ObjectId]| VerifyOptions {
        backups: backups.to_vec(),
        quick: false,
    };

    let report = verify_with(&repository, &options(&[first]));
    let manifest = DamagedObject::File(ObjectName::Manifest(third));
    assert_eq!(damage(&report), [(manifest, vec![third])]);
    // Two chunks and the map.
    assert_eq!((report.backups, report.blobs_read), (1, 3));

    let pack = DamagedObject::File(pack_of(root, &chunks[3]));
    let report = verify_with(&repository, &options(&[second, second, third]));
    let expected = [(pack, vec![second]), (manifest, vec![third])];
    assert_eq!(damage(&report), expected);
    assert_eq!(report.backups, 2);

    let unknown = ObjectId::from_bytes([1; 16]);
    let result = repository.verify(&options(&[first, unknown]), &CancelToken::default());
    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{result:?}"
    );
}

/// A bad sector is not known to be damage, but the backup cannot be restored.
#[test]
fn files_that_cannot_be_read_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let chunks = noise_chunks(0..2);
    let backup = back_up(&repository, "", &chunks).unwrap();
    write_tombstone(root, &repository, vec![]);
    let index = names(root, ObjectKind::Index)[0];
    let manifest = ObjectName::Manifest(backup);

    let pack = pack_of(root, &chunks[0]);
    for (name, affected) in [
        (pack, vec![backup]),
        (manifest, vec![backup]),
        (index, vec![backup]),
        (TOMBSTONE, vec![]),
    ] {
        let (repository, faults) = open_logged(root);
        faults.fail_reads_of(name);
        let report = verify(&repository);
        assert_eq!(damage(&report), [(DamagedObject::File(name), affected)]);
        let error = &report.findings[0].error;
        assert!(matches!(error, Error::Storage { .. }), "{error:?}");
    }
}

#[test]
fn damaged_index_does_not_matter_once_superseded() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let backups = [(); 2].map(|()| back_up(&repository, "", &noise_chunks(0..2)).unwrap());
    let index = names(dir.path(), ObjectKind::Index)[0];
    flip(dir.path(), index, 100);
    let expected = [(DamagedObject::File(index), sorted(backups.to_vec()))];
    assert_eq!(damage(&verify(&repository)), expected);

    repository.rebuild_index(&CancelToken::default()).unwrap();

    assert_eq!(damage(&verify(&repository)), []);
}

/// `rebuild-index` needs the directory and footer of a pack, so damage to them is found while it
/// can still be repaired, although every blob can still be read.
#[test]
fn damaged_pack_metadata_is_reported_and_retired() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let chunks = noise_chunks(0..2);
    back_up(&repository, "", &chunks).unwrap();
    let pack = pack_of(root, &chunks[0]);
    let ObjectName::Pack(id) = pack else {
        unreachable!()
    };
    // The last byte but the footer marker.
    let len = fs::metadata(path(root, pack)).unwrap().len();
    flip(root, pack, usize::try_from(len).unwrap() - 9);

    for options in [VerifyOptions::default(), QUICK] {
        let report = verify_with(&repository, &options);

        assert_eq!(damage(&report), [(DamagedObject::File(pack), vec![])]);
    }
    let report = repository.retire_damaged(&CancelToken::default()).unwrap();
    assert_eq!(report.retired, [id]);
}
