//! Rebuilding the index and reading around a damaged copy (FR-22, FR-23).

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use imgtool_format::blob::BlobType;
use imgtool_format::header::{self, ObjectId, TRAILER_LEN};
use imgtool_format::pack::PackEntry;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::session::SessionOptions;
use imgtool_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};
use imgtool_repo::{Error, Repository};

use common::fault_storage::{FaultStorage, Op};
use common::fixture::{back_up, backup_ids, create, noise_chunks, packs, read_chunks};

/// One pack per blob.
const PACK_PER_BLOB: u32 = 0;
const PACK_SIZE: u32 = 4 << 20;

fn names(root: &Path, kind: ObjectKind) -> Vec<ObjectName> {
    let listed = LocalStorage::new(root).list(kind).unwrap();
    let mut names: Vec<_> = listed.iter().map(|file| file.name).collect();
    names.sort();
    names
}

fn path(root: &Path, name: &ObjectName) -> PathBuf {
    root.join(name.to_string())
}

fn flip(root: &Path, name: &ObjectName, position: usize) {
    let mut bytes = fs::read(path(root, name)).unwrap();
    bytes[position] ^= 1;
    fs::write(path(root, name), bytes).unwrap();
}

fn delete_indexes(root: &Path) {
    for name in names(root, ObjectKind::Index) {
        fs::remove_file(path(root, &name)).unwrap();
    }
}

/// The content of every published file.
fn published(root: &Path) -> BTreeMap<ObjectName, Vec<u8>> {
    let kinds = [ObjectKind::Pack, ObjectKind::Index, ObjectKind::Manifest];
    let files = kinds.into_iter().flat_map(|kind| names(root, kind));
    files
        .chain([ObjectName::Config])
        .map(|name| (name, fs::read(path(root, &name)).unwrap()))
        .collect()
}

fn rebuild(repository: &Repository) -> imgtool_repo::rebuild::RebuildReport {
    repository.rebuild_index(&CancelToken::default()).unwrap()
}

#[test]
fn rebuilds_index_from_packs() {
    for pack_size in [PACK_PER_BLOB, PACK_SIZE] {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), pack_size);
        let contents = [noise_chunks(0..3), noise_chunks(2..5)];
        let ids = contents
            .each_ref()
            .map(|chunks| back_up(&repository, "", chunks).unwrap());
        let pack_count = names(dir.path(), ObjectKind::Pack).len();
        delete_indexes(dir.path());
        assert!(read_chunks(&repository, &ids[0]).is_err());

        let report = rebuild(&repository);

        assert_eq!(report.indexed_packs, pack_count as u64);
        assert!(report.unreadable_packs.is_empty(), "{report:?}");
        assert!(report.superseded_indexes.is_empty(), "{report:?}");
        for (id, chunks) in ids.iter().zip(&contents) {
            assert_eq!(&read_chunks(&repository, id).unwrap(), chunks);
        }
        // Writers deduplicate against the rebuilt index.
        back_up(&repository, "", &contents[0]).unwrap();
        assert_eq!(names(dir.path(), ObjectKind::Pack).len(), pack_count);
    }
}

/// Backs the chunks up again with the indexes out of sight, so that the writer cannot see that
/// they are stored and writes them a second time.
fn store_again(root: &Path, repository: &Repository, chunks: &[Vec<u8>]) {
    let hidden: Vec<_> = names(root, ObjectKind::Index)
        .into_iter()
        .map(|name| (path(root, &name), fs::read(path(root, &name)).unwrap()))
        .collect();
    delete_indexes(root);
    back_up(repository, "", chunks).unwrap();
    for (file, bytes) in hidden {
        fs::write(file, bytes).unwrap();
    }
}

#[test]
fn reads_intact_duplicate_copy() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_PER_BLOB);
    let chunks = noise_chunks(0..1);
    let first = back_up(&repository, "", &chunks).unwrap();
    store_again(dir.path(), &repository, &chunks);

    let is_data = |entry: &PackEntry| entry.info.blob_type == BlobType::Data;
    let copies: Vec<_> = names(dir.path(), ObjectKind::Pack)
        .into_iter()
        .filter(|name| {
            let file = fs::read(path(dir.path(), name)).unwrap();
            file.windows(chunks[0].len()).any(|part| part == chunks[0])
        })
        .collect();
    assert_eq!(copies.len(), 2, "the blob must be in two packs");
    let entries = packs(dir.path())
        .into_iter()
        .flat_map(|(_, entries)| entries);
    let entry = entries.into_iter().find(is_data).unwrap();

    // Whichever copy the reader tries first, one of the two rounds damages it.
    for damaged in &copies {
        let original = fs::read(path(dir.path(), damaged)).unwrap();
        // The data blob is alone in its pack, at the same offset in both.
        flip(dir.path(), damaged, entry.offset as usize + 100);
        let reader = repository.reader().unwrap();
        assert_eq!(reader.read_blob(&entry.info.id).unwrap(), chunks[0]);
        assert_eq!(read_chunks(&repository, &first).unwrap(), chunks);
        fs::write(path(dir.path(), damaged), original).unwrap();
    }

    // Without an intact copy, the damage is reported.
    for damaged in &copies {
        flip(dir.path(), damaged, entry.offset as usize + 100);
    }
    let result = repository.reader().unwrap().read_blob(&entry.info.id);
    assert!(
        matches!(result, Err(Error::Corrupt { object, .. }) if copies.contains(&object)),
        "{result:?}"
    );
}

#[test]
fn rebuild_reports_unreadable_packs_and_continues() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_PER_BLOB);
    let chunks = noise_chunks(0..3);
    back_up(&repository, "", &chunks).unwrap();
    let all = names(dir.path(), ObjectKind::Pack);
    let [bad_footer, short, ..] = all[..] else {
        panic!("{all:?}");
    };
    let len = fs::metadata(path(dir.path(), &bad_footer)).unwrap().len();
    flip(dir.path(), &bad_footer, len as usize - 20);
    fs::write(path(dir.path(), &short), b"IMGT").unwrap();
    delete_indexes(dir.path());

    let report = rebuild(&repository);

    assert_eq!(report.indexed_packs, all.len() as u64 - 2);
    let mut unreadable: Vec<_> = report.unreadable_packs.iter().map(|p| p.file).collect();
    unreadable.sort();
    assert_eq!(unreadable, [bad_footer, short]);
    for pack in &report.unreadable_packs {
        assert!(
            matches!(pack.error, Error::Corrupt { object, .. } if object == pack.file),
            "{pack:?}"
        );
    }
    let index = names(dir.path(), ObjectKind::Index);
    assert_eq!(index.len(), 1, "{index:?}");
}

#[test]
fn rebuild_supersedes_damaged_indexes_without_modifying_files() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let chunks = noise_chunks(0..2);
    let id = back_up(&repository, "", &chunks).unwrap();
    let damaged = names(dir.path(), ObjectKind::Index)[0];
    flip(dir.path(), &damaged, 100);
    assert!(matches!(
        read_chunks(&repository, &id),
        Err(Error::Corrupt { object, .. }) if object == damaged
    ));
    let before = published(dir.path());

    let report = rebuild(&repository);

    assert_eq!(report.superseded_indexes, [damaged]);
    assert_eq!(read_chunks(&repository, &id).unwrap(), chunks);
    let after = published(dir.path());
    assert_eq!(after.len(), before.len() + 1);
    for (name, bytes) in before {
        assert_eq!(after.get(&name), Some(&bytes), "{name}");
    }
    // The damaged file is not reported or superseded again as a reason for missing blobs.
    let unknown = imgtool_format::blob::BlobId::from_bytes([9; 32]);
    let result = repository.reader().unwrap().read_blob(&unknown);
    assert!(matches!(result, Err(Error::Missing { .. })), "{result:?}");
}

/// A flipped bit can make an index look like one of a newer version, which must not be ignored.
#[test]
fn rebuild_supersedes_an_index_with_a_flipped_header_bit() {
    for position in [8, 48, 52] {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), PACK_SIZE);
        let chunks = noise_chunks(0..2);
        let id = back_up(&repository, "", &chunks).unwrap();
        let damaged = names(dir.path(), ObjectKind::Index)[0];
        flip(dir.path(), &damaged, position);

        let report = rebuild(&repository);

        assert_eq!(report.superseded_indexes, [damaged], "byte {position}");
        assert_eq!(read_chunks(&repository, &id).unwrap(), chunks);
    }
}

#[test]
fn intact_index_of_a_newer_version_is_never_superseded() {
    for position in [8, 48, 52] {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), PACK_SIZE);
        back_up(&repository, "", &noise_chunks(0..2)).unwrap();
        let index = names(dir.path(), ObjectKind::Index)[0];
        let mut file = fs::read(path(dir.path(), &index)).unwrap();
        file.truncate(file.len() - TRAILER_LEN);
        file[position] ^= 2;
        header::seal(&mut file);
        fs::write(path(dir.path(), &index), file).unwrap();
        let before = published(dir.path());

        let results = [
            repository.rebuild_index(&CancelToken::default()).map(drop),
            repository.reader().map(drop),
            repository
                .start_session(&SessionOptions::default())
                .map(drop),
        ];

        for result in results {
            let refused = matches!(result, Err(Error::Unsupported { .. }));
            assert!(refused, "byte {position}: {result:?}");
        }
        assert_eq!(published(dir.path()), before);
    }
}

/// The index may be intact and unreadable only now, so it stays in force.
#[test]
fn rebuild_continues_without_an_unreadable_index() {
    let dir = tempfile::tempdir().unwrap();
    let chunks = noise_chunks(0..2);
    let id = back_up(&create(dir.path(), PACK_SIZE), "", &chunks).unwrap();
    let index = names(dir.path(), ObjectKind::Index)[0];
    let storage = FaultStorage::new(dir.path());
    let faults = storage.faults();
    let repository = Repository::open_in(Box::new(storage)).unwrap();
    faults.fail_reads_of(index);

    let report = rebuild(&repository);

    assert_eq!(report.superseded_indexes, []);
    let [unreadable] = &report.unreadable_indexes[..] else {
        panic!("{report:?}");
    };
    assert_eq!(unreadable.file, index);
    assert!(matches!(unreadable.error, Error::Storage { .. }));
    assert_eq!(read_chunks(&repository, &id).unwrap(), chunks);
}

#[test]
fn rebuild_is_refused_while_a_session_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let session = repository
        .start_session(&SessionOptions::default())
        .unwrap();

    let result = repository.rebuild_index(&CancelToken::default());
    assert!(matches!(result, Err(Error::Locked)), "{result:?}");

    drop(session);
    rebuild(&repository);
}

#[test]
fn rebuild_is_refused_on_a_newer_minor_version() {
    let dir = tempfile::tempdir().unwrap();
    back_up(&create(dir.path(), PACK_SIZE), "", &noise_chunks(0..1)).unwrap();
    let config = path(dir.path(), &ObjectName::Config);
    let mut file = fs::read(&config).unwrap();
    file.truncate(file.len() - TRAILER_LEN);
    file[10..12].copy_from_slice(&1_u16.to_le_bytes());
    header::seal(&mut file);
    fs::write(&config, file).unwrap();
    delete_indexes(dir.path());
    let repository = Repository::open(dir.path()).unwrap();

    let result = repository.rebuild_index(&CancelToken::default());

    assert!(
        matches!(result, Err(Error::Unsupported { .. })),
        "{result:?}"
    );
    assert!(names(dir.path(), ObjectKind::Index).is_empty());
}

/// Cancels a token when a pack is opened, and checks that publishing happens under the writer
/// lock.
#[derive(Debug)]
struct Watching {
    inner: LocalStorage,
    cancel_on_pack: Option<CancelToken>,
}

impl Storage for Watching {
    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        self.inner.create_tmp(id)
    }

    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        let second = self.inner.lock(LockName::Writer, LockMode::Exclusive)?;
        assert!(second.is_none(), "published without the writer lock");
        self.inner.publish(tmp, name)
    }

    fn sync_published(&self, name: &ObjectName) -> io::Result<()> {
        self.inner.sync_published(name)
    }

    fn sync_names(&self, names: &[ObjectName]) -> io::Result<()> {
        self.inner.sync_names(names)
    }

    fn open_read(&self, name: &ObjectName) -> io::Result<Box<dyn ReadFile>> {
        if let (ObjectName::Pack(_), Some(token)) = (name, &self.cancel_on_pack) {
            token.cancel();
        }
        self.inner.open_read(name)
    }

    fn list(&self, kind: ObjectKind) -> io::Result<Vec<ListedObject>> {
        self.inner.list(kind)
    }

    fn len(&self, name: &ObjectName) -> io::Result<u64> {
        self.inner.len(name)
    }

    fn modified(&self, name: &ObjectName) -> io::Result<SystemTime> {
        self.inner.modified(name)
    }

    fn remove(&self, name: &ObjectName) -> io::Result<()> {
        self.inner.remove(name)
    }

    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        self.inner.lock(name, mode)
    }
}

fn watched(root: &Path, cancel_on_pack: Option<CancelToken>) -> Repository {
    let inner = LocalStorage::new(root);
    let storage = Watching {
        inner,
        cancel_on_pack,
    };
    Repository::open_in(Box::new(storage)).unwrap()
}

#[test]
fn rebuild_publishes_under_the_writer_lock() {
    let dir = tempfile::tempdir().unwrap();
    back_up(&create(dir.path(), PACK_SIZE), "", &noise_chunks(0..1)).unwrap();
    delete_indexes(dir.path());

    rebuild(&watched(dir.path(), None));

    assert_eq!(names(dir.path(), ObjectKind::Index).len(), 1);
}

#[test]
fn cancelled_rebuild_publishes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    back_up(&create(dir.path(), PACK_PER_BLOB), "", &noise_chunks(0..3)).unwrap();
    delete_indexes(dir.path());
    let token = CancelToken::default();
    // Cancelled while the first of several packs is read.
    let repository = watched(dir.path(), Some(token.clone()));

    let result = repository.rebuild_index(&token);

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(names(dir.path(), ObjectKind::Index).is_empty());
}

#[test]
fn lost_storage_fails_the_rebuild() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_PER_BLOB);
    let id = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    delete_indexes(dir.path());
    let open = || {
        let storage = FaultStorage::new(dir.path());
        let faults = storage.faults();
        (Repository::open_in(Box::new(storage)).unwrap(), faults)
    };
    let (probe, faults) = open();
    let before = faults.log().len();
    rebuild(&probe);
    let log = faults.log();
    let first_pack = log
        .iter()
        .position(|op| matches!(op, Op::OpenRead(ObjectName::Pack(_))))
        .unwrap();
    let operations = log.len() - before;
    delete_indexes(dir.path());

    // Including while a pack is read, which must not pass for a damaged pack.
    for n in [first_pack - before, first_pack - before + 2, operations - 1] {
        let (repository, faults) = open();
        faults.stop_after(faults.log().len() + n);
        let result = repository.rebuild_index(&CancelToken::default());
        assert!(
            matches!(result, Err(Error::Storage { .. })),
            "{n}: {result:?}"
        );
    }
    delete_indexes(dir.path());
    rebuild(&repository);
    read_chunks(&repository, &id).unwrap();
    assert_eq!(backup_ids(&repository), [id]);
}
