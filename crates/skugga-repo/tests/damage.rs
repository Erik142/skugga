//! Listing and reading when files are damaged or gone (FR-08, FR-12, FR-13, BR-01).

mod common;

use std::fs;
use std::path::Path;

use proptest::prelude::*;
use skugga_format::blob::{BlobId, BlobType, Encoding, RECORD_HEADER_LEN};
use skugga_format::header::ObjectId;
use skugga_format::pack::PackEntry;
use skugga_repo::cancel::CancelToken;
use skugga_repo::error::MissingObject;
use skugga_repo::reader::{BlobReader, DamagedIndex};
use skugga_repo::session::SessionOptions;
use skugga_repo::storage::{LocalStorage, LockMode, LockName, ObjectKind, ObjectName, Storage};
use skugga_repo::{Error, Repository};

use common::fault_storage::{FaultStorage, Faults};
use common::fixture::{
    CHUNK_SIZE, back_up, create, noise, noise_chunks, packs, read_chunks, store,
};

#[cfg(unix)]
use common::fixture::backup_ids;

const PACK_SIZE: u32 = 4 << 20;

/// The names of all files of one kind.
fn names(root: &Path, kind: ObjectKind) -> Vec<ObjectName> {
    let listed = LocalStorage::new(root).list(kind).unwrap();
    listed.iter().map(|file| file.name).collect()
}

fn flip(root: &Path, name: &ObjectName, position: usize, mask: u8) {
    let path = root.join(name.to_string());
    let mut bytes = fs::read(&path).unwrap();
    bytes[position] ^= mask;
    fs::write(path, bytes).unwrap();
}

/// The id of the data blob that holds `raw`.
fn data_id(root: &Path, raw: &[u8]) -> BlobId {
    let entries = packs(root).into_iter().flat_map(|(_, entries)| entries);
    let mut matching = entries.filter(|entry| {
        entry.info.blob_type == BlobType::Data && entry.info.raw_len as usize == raw.len()
    });
    matching.next().unwrap().info.id
}

fn readers_lock_is_free(storage: &LocalStorage) -> bool {
    let lock = storage.lock(LockName::Readers, LockMode::Exclusive);
    lock.unwrap().is_some()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn corrupt_blob_is_detected(
        seed in any::<u32>(),
        compressible in any::<bool>(),
        len in 1..=CHUNK_SIZE as usize,
        position in any::<prop::sample::Index>(),
        content_position in any::<prop::sample::Index>(),
        mask in 1..=u8::MAX,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), PACK_SIZE);
        let raw = if compressible { vec![seed as u8; len] } else { noise(seed.into(), len) };
        back_up(&repository, "", std::slice::from_ref(&raw)).unwrap();

        let [(_, entries)] = &packs(dir.path())[..] else {
            panic!("expected one pack");
        };
        let is_data = |entry: &&PackEntry| entry.info.blob_type == BlobType::Data;
        let entry = *entries.iter().find(is_data).unwrap();
        let pack = names(dir.path(), ObjectKind::Pack)[0];
        let start = entry.offset as usize;
        let reader = repository.reader().unwrap();
        let read_with_changed = |offset: usize| {
            flip(dir.path(), &pack, start + offset, mask);
            let result = reader.read_blob(&entry.info.id);
            flip(dir.path(), &pack, start + offset, mask);
            result
        };

        let anywhere = position.index(entry.info.record_len() as usize);
        for offset in (0..RECORD_HEADER_LEN).chain([anywhere]) {
            match read_with_changed(offset) {
                Ok(bytes) => prop_assert_eq!(&bytes, &raw, "offset {}", offset),
                Err(Error::Corrupt { object, .. }) => prop_assert_eq!(object, pack),
                Err(other) => prop_assert!(false, "offset {offset}: {other:?}"),
            }
        }
        if entry.info.encoding == Encoding::Raw {
            let offset = RECORD_HEADER_LEN + content_position.index(len);
            let result = read_with_changed(offset);
            prop_assert!(matches!(result, Err(Error::Corrupt { .. })), "{result:?}");
        }
        prop_assert_eq!(reader.read_blob(&entry.info.id).unwrap(), raw);
    }
}

#[test]
fn damaged_manifest_is_reported_separately() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let ids: Vec<_> = ["a", "b", "c"]
        .iter()
        .map(|label| back_up(&repository, label, &noise_chunks(0..1)).unwrap())
        .collect();
    let victim = ObjectName::Manifest(ids[1]);
    flip(dir.path(), &victim, 100, 1);

    let list = repository.backups().unwrap();

    let mut valid: Vec<_> = list.valid.iter().map(|backup| backup.id).collect();
    valid.sort();
    let mut expected = [ids[0], ids[2]];
    expected.sort();
    assert_eq!(valid, expected);
    let [damaged] = &list.damaged[..] else {
        panic!("{:?}", list.damaged);
    };
    assert_eq!(damaged.file, victim);
    assert!(
        matches!(damaged.error, Error::Corrupt { object, .. } if object == victim),
        "{:?}",
        damaged.error
    );
}

#[test]
fn missing_pack_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    // One pack per blob.
    let repository = create(dir.path(), 0);
    let chunks = [noise(1, 1000), noise(2, 2000), noise(3, 3000)];
    back_up(&repository, "", &chunks).unwrap();
    let ids: Vec<_> = chunks.iter().map(|raw| data_id(dir.path(), raw)).collect();
    let reader = repository.reader().unwrap();
    let victim = names(dir.path(), ObjectKind::Pack)
        .into_iter()
        .find(|name| {
            // The pack of the second blob is the one that holds its bytes.
            let file = fs::read(dir.path().join(name.to_string())).unwrap();
            file.windows(chunks[1].len()).any(|part| part == chunks[1])
        })
        .unwrap();
    fs::remove_file(dir.path().join(victim.to_string())).unwrap();

    for reader in [reader, repository.reader().unwrap()] {
        let result = reader.read_blob(&ids[1]);
        assert!(
            matches!(
                result,
                Err(Error::Missing { object: MissingObject::File(name) }) if name == victim
            ),
            "{result:?}"
        );
        for other in [0, 2] {
            assert_eq!(reader.read_blob(&ids[other]).unwrap(), chunks[other]);
        }
    }
}

#[test]
fn damaged_index_is_reported_for_blobs_only_it_lists() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let first = [noise(1, 1000)];
    back_up(&repository, "first", &first).unwrap();
    let damaged = names(dir.path(), ObjectKind::Index)[0];
    let second = [noise(2, 2000)];
    let second_backup = back_up(&repository, "second", &second).unwrap();
    let first_id = data_id(dir.path(), &first[0]);
    let second_id = data_id(dir.path(), &second[0]);
    flip(dir.path(), &damaged, 100, 1);

    let reader = repository.reader().unwrap();

    let result = reader.read_blob(&first_id);
    assert!(
        matches!(result, Err(Error::Corrupt { object, .. }) if object == damaged),
        "{result:?}"
    );
    assert_eq!(reader.read_blob(&second_id).unwrap(), second[0]);
    let manifest = repository.manifest(&second_backup).unwrap();
    let map_id = manifest.content().streams[0].map_ids[0];
    reader.read_blob(&map_id).unwrap();
}

fn back_up_at(repository: &Repository, created: u64) -> ObjectId {
    let mut session = repository
        .start_session(&SessionOptions::default())
        .unwrap();
    let mut content = store(&mut session, "", &noise_chunks(0..1)).unwrap();
    content.info.created = created;
    session.commit(content, &CancelToken::default()).unwrap()
}

#[test]
fn list_is_sorted_by_creation_time_and_ignores_foreign_names() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let times = [30, 10, 50, 20, 40];
    let ids: Vec<_> = times.map(|t| back_up_at(&repository, t)).into();
    let manifests = dir.path().join("manifests");
    for name in ["notes.txt", "0123.man", &format!("{}.man.bak", ids[0])] {
        fs::write(manifests.join(name), b"not a manifest").unwrap();
    }
    fs::write(manifests.join(format!("{}.man", "AB".repeat(16))), b"x").unwrap();
    fs::create_dir(manifests.join(format!("{}.man", "cd".repeat(16)))).unwrap();

    let list = repository.backups().unwrap();

    // A directory with the name of a manifest is reported, as prune stops at it.
    let directory = ObjectName::Manifest(ObjectId::from_bytes([0xcd; 16]));
    let damaged: Vec<_> = list.damaged.iter().map(|damaged| damaged.file).collect();
    assert_eq!(damaged, [directory], "{:?}", list.damaged);
    let listed: Vec<_> = list.valid.iter().map(|b| (b.info.created, b.id)).collect();
    let expected = [1, 3, 0, 4, 2].map(|i| (times[i], ids[i]));
    assert_eq!(listed, expected);
}

#[test]
fn listing_and_reading_take_the_shared_readers_lock() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let storage = LocalStorage::new(dir.path());
    let exclusive = storage
        .lock(LockName::Readers, LockMode::Exclusive)
        .unwrap()
        .unwrap();
    let listed = repository.backups();
    assert!(matches!(listed, Err(Error::Locked)), "{listed:?}");
    let reader = repository.reader();
    assert!(matches!(reader, Err(Error::Locked)), "{reader:?}");
    drop(exclusive);

    // Readers do not exclude each other, and each holds the lock for as long as it lives.
    let first = repository.reader().unwrap();
    let second = repository.reader().unwrap();
    repository.backups().unwrap();
    drop(first);
    assert!(!readers_lock_is_free(&storage));
    drop(second);
    assert!(readers_lock_is_free(&storage));
}

/// Callers may read blobs from several threads.
#[test]
fn reader_can_be_shared_between_threads() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<BlobReader<'_>>();
}

// Windows refuses to rename a directory that holds open files.
#[cfg(unix)]
#[test]
fn vanished_storage_is_not_reported_as_missing() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("repository");
    let repository = create(&root, PACK_SIZE);
    let chunks = [noise(1, 1000)];
    let backup = back_up(&repository, "", &chunks).unwrap();
    let id = data_id(&root, &chunks[0]);
    let unknown = ObjectId::from_bytes([7; 16]);
    let result = repository.manifest(&unknown);
    assert!(matches!(result, Err(Error::Missing { .. })), "{result:?}");
    let reader = repository.reader().unwrap();

    fs::rename(&root, parent.path().join("gone")).unwrap();

    let results = [
        reader.read_blob(&id).map(drop),
        repository.manifest(&backup).map(drop),
        repository.backups().map(drop),
        repository.reader().map(drop),
    ];
    for result in results {
        assert!(matches!(result, Err(Error::Storage { .. })), "{result:?}");
    }
    assert!(!root.exists(), "nothing may be created in its place");
}

/// Opens a repository through storage with switchable faults.
fn open_with_faults(root: &Path) -> (Repository, Faults) {
    let storage = FaultStorage::new(root);
    let faults = storage.faults();
    (Repository::open_in(Box::new(storage)).unwrap(), faults)
}

/// Two backups without a common chunk, and the index and manifest of the first.
fn two_backups(root: &Path) -> ([ObjectId; 2], ObjectName, ObjectName) {
    let repository = create(root, PACK_SIZE);
    let first = back_up(&repository, "first", &noise_chunks(0..2)).unwrap();
    let index = names(root, ObjectKind::Index)[0];
    let second = back_up(&repository, "second", &noise_chunks(2..4)).unwrap();
    ([first, second], index, ObjectName::Manifest(first))
}

/// `index` is the one that cannot be read; it lists the first backup.
fn assert_unreadable_index_is_bypassed(
    repository: &Repository,
    backups: [ObjectId; 2],
    index: ObjectName,
) {
    let assert_reported = |damaged: &[DamagedIndex]| {
        let [damaged] = damaged else {
            panic!("{damaged:?}");
        };
        assert_eq!(damaged.file, index);
        let error = &damaged.error;
        assert!(matches!(error, Error::Storage { .. }), "{error:?}");
    };
    assert_reported(repository.reader().unwrap().damaged_indexes());
    let session = repository.start_session(&SessionOptions::default());
    assert_reported(session.unwrap().damaged_indexes());

    let read = |id| read_chunks(repository, id);
    assert_eq!(read(&backups[1]).unwrap(), noise_chunks(2..4));
    let result = read(&backups[0]);
    assert!(
        matches!(&result, Err(Error::Corrupt { object, .. }) if *object == index),
        "{result:?}"
    );
    // A session stores again what only that index lists, here the whole first backup.
    let chunks = noise_chunks(0..2);
    let new = back_up(repository, "new", &chunks).unwrap();
    assert_eq!(read(&new).unwrap(), chunks);
    assert_eq!(read(&backups[0]).unwrap(), chunks);
}

#[test]
fn index_with_a_read_error_does_not_block_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let (backups, index, _) = two_backups(dir.path());
    let (repository, faults) = open_with_faults(dir.path());
    faults.fail_reads_of(index);
    assert_unreadable_index_is_bypassed(&repository, backups, index);
}

#[cfg(unix)]
#[test]
fn files_without_read_permission_do_not_block_the_others() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (backups, index, manifest) = two_backups(dir.path());
    let deny = |name: ObjectName| {
        let path = dir.path().join(name.to_string());
        fs::set_permissions(path, fs::Permissions::from_mode(0o0)).unwrap();
    };
    let repository = Repository::open(dir.path()).unwrap();
    deny(index);
    assert_unreadable_index_is_bypassed(&repository, backups, index);

    let before = backup_ids(&repository).len();
    deny(manifest);
    let list = repository.backups().unwrap();
    assert_eq!(list.valid.len(), before - 1);
    let [damaged] = &list.damaged[..] else {
        panic!("{:?}", list.damaged);
    };
    assert_eq!(damaged.file, manifest);
    assert!(
        matches!(&damaged.error, Error::Storage { source, .. }
            if source.kind() == std::io::ErrorKind::PermissionDenied),
        "{:?}",
        damaged.error
    );
}

/// If everything fails, no single file is to blame.
#[test]
fn storage_lost_while_loading_is_not_reported_as_damage() {
    type Load = fn(&Repository) -> Result<(), Error>;
    let loads: [Load; 2] = [
        |repository| repository.backups().map(drop),
        |repository| repository.reader().map(drop),
    ];
    let dir = tempfile::tempdir().unwrap();
    two_backups(dir.path());
    for load in loads {
        let (repository, faults) = open_with_faults(dir.path());
        let before = faults.log().len();
        load(&repository).unwrap();
        let operations = faults.log().len() - before;
        for steps in 0..operations {
            let (repository, faults) = open_with_faults(dir.path());
            faults.stop_after(before + steps);
            let result = load(&repository);
            assert!(
                matches!(result, Err(Error::Storage { .. })),
                "{steps}: {result:?}"
            );
        }
    }
}

/// Which bytes of a file header say that a newer version wrote it: version, suite and flags.
const FEATURE_BYTES: [usize; 3] = [8, 48, 52];

#[test]
fn flipped_header_bit_of_an_index_does_not_block_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let (backups, index, _) = two_backups(dir.path());
    let repository = Repository::open(dir.path()).unwrap();
    for position in FEATURE_BYTES {
        flip(dir.path(), &index, position, 2);
        let chunks = read_chunks(&repository, &backups[1]);
        assert_eq!(chunks.unwrap(), noise_chunks(2..4), "byte {position}");
        flip(dir.path(), &index, position, 2);
    }
}
