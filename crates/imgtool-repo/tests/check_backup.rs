//! Checking that a backup can be read before anything relies on it (image-restore FR-07).

mod common;

use std::fs;
use std::path::Path;

use imgtool_format::blob::{BlobId, BlobInfo, BlobType, Encoding};
use imgtool_format::header::{HEADER_LEN, ObjectId};
use imgtool_format::index::{Index, IndexedPack};
use imgtool_format::manifest::{Manifest, ManifestContent};
use imgtool_format::pack::PackEntry;
use imgtool_format::region_map::{CHUNKS_PER_REGION, Chunk};
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::error::MissingObject;
use imgtool_repo::session::{Session, SessionOptions};
use imgtool_repo::storage::{LocalStorage, ObjectKind, ObjectName, Storage};
use imgtool_repo::{Error, Repository};

use common::fault_storage::{FaultStorage, Op};
use common::fixture::{
    CHUNK_SIZE, back_up, chunk_size, content, content_of, create, noise, noise_chunks, region_map,
    region_map_of, store,
};

const FORGED: ObjectId = ObjectId::from_bytes([0xF0; 16]);
const NEVER_STORED: BlobId = BlobId::from_bytes([0xab; 32]);

fn check(repository: &Repository, manifest: &Manifest) -> Result<(), Error> {
    let reader = repository.reader().unwrap();
    reader.check_backup(manifest, &CancelToken::default(), |_| {})
}

/// Publishes what `put` stores, by committing another backup.
fn publish(repository: &Repository, put: impl FnOnce(&mut Session<'_>) -> BlobId) -> BlobId {
    let mut session = repository
        .start_session(&SessionOptions::default())
        .unwrap();
    let id = put(&mut session);
    let other = store(&mut session, "", &noise_chunks(900..901)).unwrap();
    session.commit(other, &CancelToken::default()).unwrap();
    id
}

fn publish_blob(repository: &Repository, blob_type: BlobType, raw: &[u8]) -> BlobId {
    let cancel = CancelToken::default();
    publish(repository, |session| {
        session.put(blob_type, raw, &cancel).unwrap()
    })
}

fn manifest(repository: &Repository, content: ManifestContent) -> Manifest {
    Manifest::new(repository.id(), FORGED, content, chunk_size()).unwrap()
}

/// The backup of a volume with one chunk, which refers to this data blob. A session would refuse
/// to commit some of them.
fn backup_of(repository: &Repository, chunk: BlobId) -> Manifest {
    let map = region_map(vec![Chunk::Data(chunk)]).encode();
    let map_id = publish_blob(repository, BlobType::Map, &map);
    manifest(repository, content("", 1, map_id))
}

#[test]
fn intact_backup_needs_no_storage_call_per_data_blob() {
    let dir = tempfile::tempdir().unwrap();
    // One pack per blob.
    let id = back_up(&create(dir.path(), 0), "", &noise_chunks(0..10)).unwrap();
    let storage = FaultStorage::new(dir.path());
    let faults = storage.faults();
    let repository = Repository::open_in(Box::new(storage)).unwrap();
    let manifest = repository.manifest(&id).unwrap();
    let reader = repository.reader().unwrap();
    let before = faults.log().len();

    reader
        .check_backup(&manifest, &CancelToken::default(), |_| {})
        .unwrap();

    let log = &faults.log()[before..];
    // The only file that is read holds the map.
    assert!(
        matches!(
            log,
            [Op::List(ObjectKind::Pack), Op::OpenRead(opened), Op::Read(read)] if opened == read
        ),
        "{log:?}"
    );
}

#[test]
fn cancel_ends_the_check() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let id = back_up(&repository, "", &noise_chunks(0..1)).unwrap();
    let manifest = repository.manifest(&id).unwrap();
    let cancel = CancelToken::default();
    cancel.cancel();

    let result = repository
        .reader()
        .unwrap()
        .check_backup(&manifest, &cancel, |_| {});

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
}

/// The last chunk of a region and of a stream count with their own lengths.
#[test]
fn each_region_is_reported_with_its_length() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let region_len = u64::from(CHUNKS_PER_REGION) * u64::from(CHUNK_SIZE);
    let lens = [region_len, 512];
    let map_ids = lens.map(|len| {
        let chunks = vec![Chunk::Zero; len.div_ceil(CHUNK_SIZE.into()) as usize];
        let map = region_map_of(len, chunks).encode();
        publish_blob(&repository, BlobType::Map, &map)
    });
    let content = content_of("", lens.iter().sum(), map_ids.into());
    let manifest = manifest(&repository, content);
    let reader = repository.reader().unwrap();
    let mut reported = Vec::new();

    let on_region = |len| reported.push(len);
    let result = reader.check_backup(&manifest, &CancelToken::default(), on_region);

    result.unwrap();
    assert_eq!(reported, lens);
}

/// The largest pack. With one pack per blob, that is the one of a full chunk.
fn data_pack(root: &Path) -> ObjectName {
    let packs = LocalStorage::new(root).list(ObjectKind::Pack).unwrap();
    packs.iter().max_by_key(|pack| pack.len).unwrap().name
}

#[test]
fn damaged_packs_are_named() {
    type Damage = fn(&Path);
    let remove: Damage = |path| fs::remove_file(path).unwrap();
    let truncate: Damage = |path| {
        let bytes = fs::read(path).unwrap();
        fs::write(path, &bytes[..bytes.len() - 1]).unwrap();
    };
    for (damage, is_missing) in [(remove, true), (truncate, false)] {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), 0);
        let id = back_up(&repository, "", &noise_chunks(0..1)).unwrap();
        let pack = data_pack(dir.path());
        let manifest = repository.manifest(&id).unwrap();
        check(&repository, &manifest).unwrap();
        damage(&dir.path().join(pack.to_string()));

        match check(&repository, &manifest) {
            Err(Error::Missing { object }) => {
                assert_eq!((object, is_missing), (MissingObject::File(pack), true));
            }
            Err(Error::Corrupt { object, .. }) => assert_eq!((object, is_missing), (pack, false)),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn wrong_references_are_named() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);

    let result = check(&repository, &backup_of(&repository, NEVER_STORED));
    let unknown = MissingObject::Blob(NEVER_STORED);
    assert!(
        matches!(&result, Err(Error::Missing { object }) if *object == unknown),
        "{result:?}"
    );

    // A valid map, but not that of a stream of two chunks.
    let map = region_map(vec![Chunk::Zero]).encode();
    let map_id = publish_blob(&repository, BlobType::Map, &map);
    let result = check(&repository, &manifest(&repository, content("", 2, map_id)));
    let forged = ObjectName::Manifest(FORGED);
    assert!(
        matches!(&result, Err(Error::Corrupt { object, .. }) if *object == forged),
        "{result:?}"
    );

    let short = publish_blob(&repository, BlobType::Data, &noise(1, 60_000));
    let pack = data_pack_of(dir.path(), 60_000);
    let result = check(&repository, &backup_of(&repository, short));
    assert!(
        matches!(&result, Err(Error::Corrupt { object, .. }) if *object == pack),
        "{result:?}"
    );
}

/// The pack that holds a single blob of `raw_len` bytes that do not compress.
fn data_pack_of(root: &Path, raw_len: u64) -> ObjectName {
    let packs = LocalStorage::new(root).list(ObjectKind::Pack).unwrap();
    let mut packs = packs.iter().filter(|pack| {
        let overhead = pack.len.saturating_sub(raw_len);
        (1..1000).contains(&overhead)
    });
    packs.next().unwrap().name
}

/// A copy of [`NEVER_STORED`] that an index lists.
#[derive(Debug, Clone, Copy)]
struct ForgedCopy {
    blob_type: BlobType,
    raw_len: u32,
    /// By how much the pack file is longer than it must be; `None` if there is none.
    pack_excess: Option<u64>,
}

const GOOD: ForgedCopy = ForgedCopy {
    blob_type: BlobType::Data,
    raw_len: CHUNK_SIZE,
    pack_excess: Some(0),
};

/// Each lacks one thing.
const BAD: [ForgedCopy; 4] = [
    ForgedCopy {
        blob_type: BlobType::Map,
        ..GOOD
    },
    ForgedCopy {
        raw_len: CHUNK_SIZE - 512,
        ..GOOD
    },
    ForgedCopy {
        pack_excess: None,
        ..GOOD
    },
    ForgedCopy {
        pack_excess: Some(1),
        ..GOOD
    },
];

/// Writes an index with these copies, each in a pack of its own.
fn forge_index(root: &Path, repository: &Repository, copies: &[ForgedCopy]) {
    let mut packs = Vec::new();
    for (number, copy) in (1..).zip(copies) {
        let info = BlobInfo {
            blob_type: copy.blob_type,
            encoding: Encoding::Raw,
            raw_len: copy.raw_len,
            stored_len: copy.raw_len,
            id: NEVER_STORED,
        };
        let offset = HEADER_LEN as u32;
        let id = ObjectId::from_bytes([number; 16]);
        let entries = vec![PackEntry { offset, info }];
        let pack = IndexedPack::new(id, entries, chunk_size()).unwrap();
        if let Some(excess) = copy.pack_excess {
            let path = root.join(ObjectName::Pack(id).to_string());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![0; (pack.file_len() + excess) as usize]).unwrap();
        }
        packs.push(pack);
    }
    let index = Index::new(repository.id(), FORGED, vec![], packs).unwrap();
    let path = root.join(ObjectName::Index(FORGED).to_string());
    fs::write(path, index.encode()).unwrap();
}

/// Existence, length of the pack, type and raw length must hold for the same copy.
#[test]
fn one_copy_must_have_everything() {
    let mut cases = vec![(vec![GOOD], true)];
    for bad in BAD {
        cases.push((vec![bad], false));
        cases.push((vec![bad, GOOD], true));
        cases.push((vec![GOOD, bad], true));
        cases.extend(BAD.map(|other| (vec![bad, other], false)));
    }
    for (copies, is_usable) in cases {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), 0);
        let manifest = backup_of(&repository, NEVER_STORED);
        forge_index(dir.path(), &repository, &copies);

        let result = check(&repository, &manifest);

        assert_eq!(result.is_ok(), is_usable, "{copies:?}: {result:?}");
    }
}
