//! Writing sessions, commit and reading back (FR-05, FR-06, FR-08 to FR-10, BR-01 to BR-03).

mod common;

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;

use imgtool_format::blob::{BlobId, BlobType, MAX_MAP_LEN};
use imgtool_format::header::ObjectId;
use imgtool_format::manifest::{ManifestContent, OmitReason, OmittedRange, OmittedRanges};
use imgtool_format::region_map::{CHUNKS_PER_REGION, Chunk};
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::error::{MissingObject, StorageOp};
use imgtool_repo::session::{Session, SessionOptions, SessionReport};
use imgtool_repo::storage::{LocalStorage, ObjectKind, ObjectName, Storage};
use imgtool_repo::{Error, Repository};
use proptest::collection::vec;
use proptest::prelude::*;

use common::fault_storage::{Damage, FaultStorage, Faults, Op};
use common::fixture::{
    CHUNK_SIZE, back_up, backup_ids, content, content_of, create, noise, noise_chunks, packs,
    read_chunks, region_map, region_map_of, store,
};

const PACK_SIZE: u32 = 256 << 10;
const NEVER_STORED: BlobId = BlobId::from_bytes([0xab; 32]);

fn start(repository: &Repository) -> Session<'_> {
    repository
        .start_session(&SessionOptions::default())
        .unwrap()
}

/// Opens a repository through storage with switchable faults.
fn open_with_faults(root: &Path) -> (Repository, Faults) {
    let storage = FaultStorage::new(root);
    let faults = storage.faults();
    (Repository::open_in(Box::new(storage)).unwrap(), faults)
}

fn put(session: &mut Session<'_>, blob_type: BlobType, raw: &[u8]) -> Result<BlobId, Error> {
    session.put(blob_type, raw, &CancelToken::default())
}

fn commit(session: Session<'_>, content: ManifestContent) -> Result<ObjectId, Error> {
    session.commit(content, &CancelToken::default())
}

fn missing(result: Result<ObjectId, Error>) -> MissingObject {
    match result {
        Err(Error::Missing { object }) => object,
        other => panic!("expected Missing, got {other:?}"),
    }
}

/// Why the finished backup could not be read back, after checking that it is the one named.
fn unverified(root: &Path, result: Result<ObjectId, Error>) -> Result<ObjectId, Error> {
    let Err(Error::Unverified { backup, source }) = result else {
        panic!("expected Unverified, got {result:?}");
    };
    let manifests = LocalStorage::new(root).list(ObjectKind::Manifest).unwrap();
    let name = ObjectName::Manifest(backup);
    assert!(manifests.iter().any(|file| file.name == name), "{backup}");
    Err(*source)
}

fn corrupt(result: Result<ObjectId, Error>) -> ObjectName {
    match result {
        Err(Error::Corrupt { object, .. }) => object,
        other => panic!("expected Corrupt, got {other:?}"),
    }
}

#[test]
fn stores_duplicate_blob_once() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let chunk = noise(1, CHUNK_SIZE as usize);
    let chunks = [chunk.clone(), chunk.clone()];

    let mut first = start(&repository);
    let content = store(&mut first, "first", &chunks).unwrap();
    let report = first.report();
    assert_eq!((report.blobs_seen, report.new_data_blobs), (3, 1));
    assert_eq!(report.new_map_blobs, 1);
    commit(first, content).unwrap();

    let mut second = start(&repository);
    let content = store(&mut second, "second", &chunks).unwrap();
    let expected = SessionReport {
        blobs_seen: 3,
        ..SessionReport::default()
    };
    assert_eq!(second.report(), expected);
    let second = commit(second, content).unwrap();

    let ids: Vec<_> = packs(dir.path())
        .into_iter()
        .flat_map(|(_, entries)| entries)
        .map(|entry| entry.info.id)
        .collect();
    assert_eq!(ids.len(), 2, "one chunk and one map");
    assert_ne!(ids[0], ids[1]);
    assert_eq!(read_chunks(&repository, &second).unwrap(), chunks);
}

#[test]
fn report_counts_raw_and_stored_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let mut session = start(&repository);
    put(&mut session, BlobType::Data, &noise(1, 1000)).unwrap();
    assert_eq!(session.report().raw_bytes, 1000);
    assert_eq!(session.report().stored_bytes, 1000);

    put(&mut session, BlobType::Data, &[7; 50_000]).unwrap();
    let report = session.report();
    assert_eq!(report.raw_bytes, 51_000);
    assert!((1001..2000).contains(&report.stored_bytes), "{report:?}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn blob_round_trip(
        shapes in vec((any::<u32>(), any::<bool>(), 1..=CHUNK_SIZE as usize), 1..12),
        full in any::<u32>(),
        target_pack_size in 0..=2 * PACK_SIZE,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut blobs: Vec<_> = shapes
            .into_iter()
            .map(|(seed, compressible, len)| {
                if compressible { vec![seed as u8; len] } else { noise(seed.into(), len) }
            })
            .collect();
        // Both ends of the range are always covered.
        blobs.push(vec![full as u8]);
        blobs.push(noise(full.into(), CHUNK_SIZE as usize));

        // A backup can refer only to blobs that fill their place in a stream, but every blob of
        // a session that commits is stored. The chunk makes the backup refer to a data blob.
        let repository = create(dir.path(), target_pack_size);
        let mut session = start(&repository);
        let put_blob = |raw: &Vec<u8>| put(&mut session, BlobType::Data, raw).unwrap();
        let ids: Vec<_> = blobs.iter().map(put_blob).collect();
        let chunks = [blobs[blobs.len() - 1].clone()];
        let content = store(&mut session, "", &chunks).unwrap();
        let id = commit(session, content).unwrap();

        let reopened = Repository::open(dir.path()).unwrap();
        let reader = reopened.reader().unwrap();
        let read: Vec<_> = ids.iter().map(|id| reader.read_blob(id).unwrap()).collect();
        prop_assert_eq!(read, blobs);
        prop_assert_eq!(read_chunks(&reopened, &id).unwrap(), chunks);
    }
}

#[test]
fn oversized_blob_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let mut session = start(&repository);
    for (blob_type, len) in [
        (BlobType::Data, CHUNK_SIZE + 1),
        (BlobType::Map, MAX_MAP_LEN + 1),
        (BlobType::Data, 0),
    ] {
        let result = put(&mut session, blob_type, &vec![1; len as usize]);
        assert!(
            matches!(result, Err(Error::InvalidArgument { .. })),
            "{blob_type:?} {len}: {result:?}"
        );
    }
    assert_eq!(session.report(), SessionReport::default());

    let chunks = noise_chunks(0..1);
    let content = store(&mut session, "", &chunks).unwrap();
    let id = commit(session, content).unwrap();
    assert_eq!(read_chunks(&repository, &id).unwrap(), chunks);
}

/// The names published in `log`, after checking that each file was flushed after its last write.
fn published(log: &[Op]) -> Vec<ObjectName> {
    let mut unflushed = HashSet::new();
    let mut names = Vec::new();
    for op in log {
        match op {
            Op::CreateTmp(id) | Op::Write(id, _) => drop(unflushed.insert(*id)),
            Op::Sync(id) => drop(unflushed.remove(id)),
            Op::Publish(id, name) => {
                assert!(!unflushed.contains(id), "{name} was not flushed");
                names.push(*name);
            }
            _ => {}
        }
    }
    names
}

#[test]
fn manifest_is_published_last() {
    let dir = tempfile::tempdir().unwrap();
    create(dir.path(), PACK_SIZE);
    let (repository, faults) = open_with_faults(dir.path());
    let options = SessionOptions {
        index_interval: 2 * u64::from(PACK_SIZE),
    };
    let mut session = repository.start_session(&options).unwrap();
    let content = store(&mut session, "", &noise_chunks(0..20)).unwrap();
    let id = commit(session, content).unwrap();

    let log = faults.log();
    let names = published(&log);
    let (last, before) = names.split_last().unwrap();
    assert_eq!(*last, ObjectName::Manifest(id));
    let count = |is_kind: fn(&ObjectName) -> bool| before.iter().filter(|n| is_kind(n)).count();
    // 20 chunks, 4 to a pack, and a pack for the map; an index after every second pack.
    assert_eq!(count(|name| matches!(name, ObjectName::Pack(_))), 6);
    assert_eq!(count(|name| matches!(name, ObjectName::Index(_))), 3);
    assert_eq!(before.len(), 9);

    // The lock is confirmed after everything else and before the manifest is written.
    let confirm = log.iter().position(|op| *op == Op::Confirm).unwrap();
    assert!(matches!(log[confirm + 1], Op::CreateTmp(tmp) if tmp == id));
    assert_eq!(published(&log[..confirm]).len(), before.len());
}

#[test]
fn refuses_commit_with_missing_blob() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let earlier = back_up(&repository, "earlier", &noise_chunks(0..2)).unwrap();

    let session = start(&repository);
    let result = commit(session, content("no map", 1, NEVER_STORED));
    assert_eq!(missing(result), MissingObject::Blob(NEVER_STORED));

    let mut session = start(&repository);
    let map = region_map(vec![Chunk::Zero, Chunk::Data(NEVER_STORED)]).encode();
    let map_id = put(&mut session, BlobType::Map, &map).unwrap();
    let result = commit(session, content("no data", 2, map_id));
    assert_eq!(missing(result), MissingObject::Blob(NEVER_STORED));

    // A data blob is not a map, even if its content looks like one.
    let mut session = start(&repository);
    let map = region_map(vec![Chunk::Zero]).encode();
    let data_id = put(&mut session, BlobType::Data, &map).unwrap();
    let result = commit(session, content("data as map", 1, data_id));
    assert_eq!(missing(result), MissingObject::Blob(data_id));

    assert_eq!(backup_ids(&repository), [earlier]);
}

#[test]
fn refuses_a_map_that_does_not_fit_the_stream() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let mut session = start(&repository);
    let map = region_map(vec![Chunk::Zero]).encode();
    let map_id = put(&mut session, BlobType::Map, &map).unwrap();

    let result = commit(session, content("", 2, map_id));

    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{result:?}"
    );
    assert_eq!(backup_ids(&repository), []);
}

/// Commits a volume of `len` bytes that holds zeros, except for its chunk number `position`,
/// which is a data blob of `blob_len` bytes.
fn commit_with_chunk(
    repository: &Repository,
    len: u64,
    position: usize,
    blob_len: u32,
) -> Result<ObjectId, Error> {
    let mut session = start(repository);
    let blob = put(&mut session, BlobType::Data, &noise(1, blob_len as usize))?;
    let mut chunks = vec![Chunk::Zero; len.div_ceil(CHUNK_SIZE.into()) as usize];
    chunks[position] = Chunk::Data(blob);
    let mut map_ids = Vec::new();
    let mut rest = len;
    for region in chunks.chunks(CHUNKS_PER_REGION as usize) {
        let region_len = rest.min(u64::from(CHUNKS_PER_REGION) * u64::from(CHUNK_SIZE));
        let map = region_map_of(region_len, region.to_vec()).encode();
        map_ids.push(put(&mut session, BlobType::Map, &map)?);
        rest -= region_len;
    }
    commit(session, content_of("", len, map_ids))
}

/// Format.md section 9: the raw length of a blob equals the length of the chunk.
#[test]
fn refuses_a_data_blob_that_does_not_fill_its_chunk() {
    const SHORT: u32 = 5120;
    let region_len = u64::from(CHUNKS_PER_REGION) * u64::from(CHUNK_SIZE);
    let one_and_short = u64::from(CHUNK_SIZE + SHORT);
    let mut wrong_and_right = Vec::new();
    for (len, position, right) in [
        (one_and_short, 0, CHUNK_SIZE),
        (one_and_short, 1, SHORT),
        (region_len + one_and_short, 1023, CHUNK_SIZE),
        (region_len + one_and_short, 1024, CHUNK_SIZE),
        (region_len + one_and_short, 1025, SHORT),
    ] {
        let lens = [1, SHORT - 1, SHORT, SHORT + 1, CHUNK_SIZE - 1, CHUNK_SIZE];
        wrong_and_right.extend(lens.map(|blob_len| (len, position, blob_len, blob_len == right)));
    }
    for (len, position, blob_len, fits) in wrong_and_right {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), PACK_SIZE);

        let result = commit_with_chunk(&repository, len, position, blob_len);

        let case = format!("{blob_len} bytes in chunk {position} of {len} bytes: {result:?}");
        let refused = matches!(result, Err(Error::InvalidArgument { .. }));
        assert_eq!((result.is_ok(), refused), (fits, !fits), "{case}");
        assert_eq!(
            backup_ids(&repository),
            Vec::from_iter(result.ok()),
            "{case}"
        );
    }
}

#[test]
fn success_requires_readback() {
    type IsExpected = fn(&ObjectName) -> bool;
    let cases: [(_, _, IsExpected); 3] = [
        (ObjectKind::Pack, Damage::Truncate, |name| {
            matches!(name, ObjectName::Pack(_))
        }),
        (ObjectKind::Index, Damage::Alter, |name| {
            matches!(name, ObjectName::Index(_))
        }),
        (ObjectKind::Manifest, Damage::Alter, |name| {
            matches!(name, ObjectName::Manifest(_))
        }),
    ];
    for (kind, damage, is_expected) in cases {
        let dir = tempfile::tempdir().unwrap();
        create(dir.path(), PACK_SIZE);
        let (repository, faults) = open_with_faults(dir.path());
        faults.damage_on_publish(kind, damage);

        let result = back_up(&repository, "", &noise_chunks(0..2));
        let object = corrupt(unverified(dir.path(), result));

        assert!(is_expected(&object), "{kind:?}: {object}");
        // The manifest stays: only its presence decides whether a backup exists (A4, BR-01).
        let manifests = LocalStorage::new(dir.path()).list(ObjectKind::Manifest);
        assert_eq!(manifests.unwrap().len(), 1, "{kind:?}");
    }
}

#[test]
fn readback_notices_a_pack_that_disappeared() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let chunks = noise_chunks(0..2);
    back_up(&repository, "", &chunks).unwrap();

    let mut session = start(&repository);
    let content = store(&mut session, "", &chunks).unwrap();
    // One pack per blob; the largest hold the data.
    let storage = LocalStorage::new(dir.path());
    let packs = storage.list(ObjectKind::Pack).unwrap();
    let victim = packs.iter().max_by_key(|pack| pack.len).unwrap().name;
    storage.remove(&victim).unwrap();

    let result = unverified(dir.path(), commit(session, content));
    assert_eq!(missing(result), MissingObject::File(victim));
}

#[test]
fn packs_are_closed_at_the_target_size() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let chunks = noise_chunks(0..9);
    let id = back_up(&repository, "", &chunks).unwrap();

    let mut lens: Vec<_> = packs(dir.path()).into_iter().map(|(len, _)| len).collect();
    lens.sort_unstable();
    let [last, full @ ..] = &lens[..] else {
        panic!("no packs");
    };
    let target = u64::from(PACK_SIZE);
    let one_more = target + u64::from(CHUNK_SIZE);
    assert!(*last < target, "{lens:?}");
    assert_eq!(full.len(), 2, "{lens:?}");
    assert!(
        full.iter().all(|len| (target..one_more).contains(len)),
        "{lens:?}"
    );
    assert_eq!(read_chunks(&repository, &id).unwrap(), chunks);
}

#[test]
fn index_is_published_during_a_long_session() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let options = SessionOptions {
        index_interval: u64::from(PACK_SIZE) * 3 / 2,
    };
    let indexes = || {
        LocalStorage::new(dir.path())
            .list(ObjectKind::Index)
            .unwrap()
            .len()
    };
    let mut session = repository.start_session(&options).unwrap();
    for (seed, expected) in [(0..4, 0), (4..8, 1), (8..12, 1), (12..16, 2)] {
        for chunk in noise_chunks(seed.clone()) {
            put(&mut session, BlobType::Data, &chunk).unwrap();
        }
        assert_eq!(indexes(), expected, "after {seed:?}");
    }
}

#[test]
fn refuses_a_manifest_above_its_limits() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let range = OmittedRange {
        offset: 0,
        len: 1,
        reason: OmitReason::PageFile,
    };
    let above_64_mib = vec![OmittedRanges {
        stream_index: 0,
        ranges: vec![range; (64 << 20) / 24 + 1],
    }];
    for (label_len, omitted) in [(1025, vec![]), (0, above_64_mib)] {
        let mut session = start(&repository);
        let label = "x".repeat(label_len);
        let mut content = store(&mut session, &label, &noise_chunks(0..1)).unwrap();
        content.omitted = omitted;
        let result = commit(session, content);
        assert!(
            matches!(result, Err(Error::InvalidArgument { .. })),
            "label of {label_len}: {result:?}"
        );
    }
    assert_eq!(backup_ids(&repository), []);
}

/// Checks that a session that failed refuses all further work but keeps its lock until dropped.
fn assert_ended(repository: &Repository, mut session: Session<'_>) {
    let result = put(&mut session, BlobType::Data, b"more");
    assert!(matches!(result, Err(Error::SessionEnded)), "{result:?}");
    let second = repository.start_session(&SessionOptions::default());
    assert!(matches!(second, Err(Error::Locked)));

    let result = commit(session, content("", 1, NEVER_STORED));
    assert!(matches!(result, Err(Error::SessionEnded)), "{result:?}");
}

#[test]
fn storage_error_ends_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let healthy = create(dir.path(), PACK_SIZE);
    let chunks = noise_chunks(0..3);

    let (repository, faults) = open_with_faults(dir.path());
    let mut session = start(&repository);
    faults.full_at(ObjectKind::Pack, 100_000);
    let result = store(&mut session, "", &chunks);
    assert!(matches!(result, Err(Error::StorageFull)), "{result:?}");
    assert_ended(&healthy, session);

    let (repository, faults) = open_with_faults(dir.path());
    let mut session = start(&repository);
    put(&mut session, BlobType::Data, &chunks[0]).unwrap();
    faults.stop_after(faults.log().len());
    let result = put(&mut session, BlobType::Data, &chunks[1]);
    let op = match result {
        Err(Error::Storage { op, .. }) => op,
        other => panic!("{other:?}"),
    };
    assert_eq!(op, StorageOp::Write);
    faults.recover();
    assert_ended(&healthy, session);

    // Both locks were released, and neither session left a backup.
    assert_eq!(backup_ids(&healthy), []);
    let id = back_up(&healthy, "", &chunks).unwrap();
    assert_eq!(read_chunks(&healthy, &id).unwrap(), chunks);
}

#[test]
fn cancelling_ends_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let cancel = CancelToken::default();
    let mut session = start(&repository);
    let content = store(&mut session, "", &noise_chunks(0..2)).unwrap();
    cancel.clone().cancel();

    let result = session.put(BlobType::Data, b"new", &cancel);
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_ended(&repository, session);

    let session = start(&repository);
    let result = session.commit(content, &cancel);
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(backup_ids(&repository), []);
}

#[test]
fn session_start_removes_leftovers_and_commit_confirms_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    create(dir.path(), PACK_SIZE);
    let storage = LocalStorage::new(dir.path());
    let leftover = ObjectId::from_bytes([9; 16]);
    storage
        .create_tmp(&leftover)
        .unwrap()
        .write_all(b"left")
        .unwrap();

    let (repository, faults) = open_with_faults(dir.path());
    let mut session = start(&repository);
    assert_eq!(storage.list(ObjectKind::Tmp).unwrap(), []);
    let content = store(&mut session, "", &noise_chunks(0..1)).unwrap();
    faults.fail_confirm();
    let result = commit(session, content);

    let op = match result {
        Err(Error::Storage { op, .. }) => op,
        other => panic!("{other:?}"),
    };
    assert_eq!(op, StorageOp::ConfirmLock);
    assert_eq!(backup_ids(&repository), []);
}

/// Sets the permissions of everything in a repository: `dirs` for directories, `files` for files.
#[cfg(unix)]
fn set_modes(path: &Path, dirs: u32, files: u32) {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    if !path.is_dir() {
        return fs::set_permissions(path, Permissions::from_mode(files)).unwrap();
    }
    // The directory must be writable, or at least searchable, while its entries are changed.
    fs::set_permissions(path, Permissions::from_mode(0o755)).unwrap();
    for entry in fs::read_dir(path).unwrap() {
        set_modes(&entry.unwrap().path(), dirs, files);
    }
    fs::set_permissions(path, Permissions::from_mode(dirs)).unwrap();
}

/// Readers need the lock file, and cannot create it themselves without write access.
#[cfg(unix)]
#[test]
fn stays_readable_when_write_access_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let chunks = noise_chunks(0..2);
    let read_only = |read: &dyn Fn(&Repository)| {
        set_modes(dir.path(), 0o555, 0o444);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            read(&Repository::open(dir.path()).unwrap());
        }));
        // Otherwise the directory could not be deleted.
        set_modes(dir.path(), 0o755, 0o644);
        result.unwrap();
    };

    let repository = create(dir.path(), PACK_SIZE);
    read_only(&|repository| assert_eq!(backup_ids(repository), []));

    // As in a repository that was copied without its locks.
    std::fs::remove_dir_all(dir.path().join("locks")).unwrap();
    let id = back_up(&repository, "", &chunks).unwrap();
    read_only(&|repository| {
        assert_eq!(backup_ids(repository), [id]);
        assert_eq!(read_chunks(repository, &id).unwrap(), chunks);
    });
}
