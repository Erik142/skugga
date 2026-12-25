//! Index and tombstone files through the public API (FR-03, FR-18).

use imgtool_format::blob::{Blob, BlobInfo, BlobType, Encoding};
use imgtool_format::config::{ChunkSize, MAX_PACK_SIZE};
use imgtool_format::header::{FileHeader, FileKind, HEADER_LEN, ObjectId, TRAILER_LEN, seal};
use imgtool_format::index::{EMPTY_INDEX_LEN, Index, IndexedPack, MAX_INDEX_LEN};
use imgtool_format::pack::{MAX_PACK_BLOBS, PackBuilder, PackEntry};
use imgtool_format::tombstone::{MAX_TOMBSTONE_LEN, Tombstone};
use imgtool_format::{Feature, FormatError};
use proptest::collection::{hash_map, hash_set, vec};
use proptest::prelude::*;

const CHUNK: ChunkSize = ChunkSize::DEFAULT;
const REPOSITORY: ObjectId = id(0x11);
const OBJECT: ObjectId = id(0x22);
/// Where the payload starts, and its fixed part ends.
const PAYLOAD: usize = HEADER_LEN;
const PREFIX_END: usize = PAYLOAD + 8;

const fn id(byte: u8) -> ObjectId {
    ObjectId::from_bytes([byte; 16])
}

fn parse_index(file: &[u8]) -> Result<Index, FormatError> {
    Index::parse(file, REPOSITORY, OBJECT, CHUNK)
}

fn parse_tombstone(file: &[u8]) -> Result<Tombstone, FormatError> {
    Tombstone::parse(file, REPOSITORY, OBJECT)
}

/// Builds a real pack and returns its length and directory entries.
fn pack(blobs: &[(BlobType, Vec<u8>)]) -> (u64, Vec<PackEntry>) {
    let mut file = Vec::new();
    let mut builder = PackBuilder::start(FileHeader::new(REPOSITORY, id(1)), &mut file);
    for (blob_type, raw) in blobs {
        let record = Blob::new(*blob_type, raw, CHUNK).unwrap().compress();
        builder.append(&record, &mut file).unwrap();
    }
    let entries = builder.finish(&mut file);
    (file.len() as u64, entries)
}

fn sample_entries() -> (u64, Vec<PackEntry>) {
    pack(&[
        (BlobType::Data, vec![7; 5000]),
        (BlobType::Map, b"abc".to_vec()),
    ])
}

/// Two superseded indexes, a pack with two blobs and an empty pack.
fn sample_index() -> Index {
    let (_, entries) = sample_entries();
    let packs = vec![
        IndexedPack::new(id(0xa1), entries, CHUNK).unwrap(),
        IndexedPack::new(id(0xa2), vec![], CHUNK).unwrap(),
    ];
    Index::new(REPOSITORY, OBJECT, vec![id(0xb1), id(0xb2)], packs).unwrap()
}

/// Entries of raw data blobs with the given lengths that follow each other.
fn synthetic_entries(raw_lens: impl IntoIterator<Item = u32>) -> Vec<PackEntry> {
    let id = Blob::new(BlobType::Data, b"x", CHUNK).unwrap().id();
    let mut offset = HEADER_LEN as u32;
    let entry = |raw_len| {
        let info = BlobInfo {
            blob_type: BlobType::Data,
            encoding: Encoding::Raw,
            raw_len,
            stored_len: raw_len,
            id,
        };
        let entry = PackEntry { offset, info };
        offset += info.record_len() as u32;
        entry
    };
    raw_lens.into_iter().map(entry).collect()
}

/// A file with this payload and a correct trailer.
fn sealed(kind: FileKind, payload: &[u8]) -> Vec<u8> {
    let mut file = FileHeader::new(REPOSITORY, OBJECT).encode(kind).to_vec();
    file.extend_from_slice(payload);
    seal(&mut file);
    file
}

/// Applies a change to everything before the trailer and corrects the trailer.
fn resealed(file: &[u8], change: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut changed = file[..file.len() - TRAILER_LEN].to_vec();
    change(&mut changed);
    seal(&mut changed);
    changed
}

#[track_caller]
fn assert_corrupt<T>(result: Result<T, FormatError>, case: &str) {
    let error = result.err();
    assert!(
        matches!(error, Some(FormatError::Corrupt { .. })),
        "{case}: {error:?}"
    );
}

#[track_caller]
fn assert_invalid<T>(result: Result<T, FormatError>, case: &str) {
    let error = result.err();
    assert!(
        matches!(error, Some(FormatError::InvalidArgument { .. })),
        "{case}: {error:?}"
    );
}

#[test]
fn index_round_trips_and_has_the_specified_layout() {
    let index = sample_index();
    let file = index.encode();
    let (pack_len, entries) = sample_entries();

    let mut payload = vec![2, 0, 0, 0, 2, 0, 0, 0];
    payload.extend_from_slice(&[0xb1; 16]);
    payload.extend_from_slice(&[0xb2; 16]);
    payload.extend_from_slice(&[0xa1; 16]);
    payload.extend_from_slice(&pack_len.to_le_bytes());
    payload.extend_from_slice(&[2, 0, 0, 0, 0, 0, 0, 0]);
    for (entry, codes) in entries.iter().zip([[1, 1, 0, 0], [2, 0, 0, 0]]) {
        payload.extend_from_slice(entry.info.id.as_bytes());
        payload.extend_from_slice(&entry.offset.to_le_bytes());
        payload.extend_from_slice(&entry.info.stored_len.to_le_bytes());
        payload.extend_from_slice(&entry.info.raw_len.to_le_bytes());
        payload.extend_from_slice(&codes);
    }
    payload.extend_from_slice(&[0xa2; 16]);
    payload.extend_from_slice(&[128, 0, 0, 0, 0, 0, 0, 0]);
    payload.extend_from_slice(&[0; 8]);
    assert_eq!(file, sealed(FileKind::Index, &payload));

    let parsed = parse_index(&file).unwrap();
    assert_eq!(parsed, index);
    assert_eq!(parsed.superseded(), [id(0xb1), id(0xb2)]);
    assert_eq!(parsed.packs()[0].id(), id(0xa1));
    assert_eq!(parsed.packs()[0].file_len(), pack_len);
    assert_eq!(parsed.packs()[0].entries(), entries);
    assert_eq!(parsed.encode(), file);
}

#[test]
fn encoded_len_predicts_the_file_length() {
    let index = sample_index();
    let packs: usize = index.packs().iter().map(IndexedPack::encoded_len).sum();
    assert_eq!(index.encode().len(), EMPTY_INDEX_LEN + 2 * 16 + packs);
}

#[test]
fn tombstone_round_trips_and_has_the_specified_layout() {
    let tombstone = Tombstone::new(REPOSITORY, OBJECT, vec![id(3), id(4)]).unwrap();
    let file = tombstone.encode();
    let payload = [&[2, 0, 0, 0, 0, 0, 0, 0][..], &[3; 16], &[4; 16]].concat();
    assert_eq!(file, sealed(FileKind::Tombstone, &payload));

    let parsed = parse_tombstone(&file).unwrap();
    assert_eq!(parsed, tombstone);
    assert_eq!(parsed.packs(), [id(3), id(4)]);
    assert_eq!(parsed.encode(), file);
}

#[test]
fn files_without_content_round_trip() {
    let index = Index::new(REPOSITORY, OBJECT, vec![], vec![]).unwrap();
    assert_eq!(parse_index(&index.encode()), Ok(index));
    let tombstone = Tombstone::new(REPOSITORY, OBJECT, vec![]).unwrap();
    assert_eq!(parse_tombstone(&tombstone.encode()), Ok(tombstone));
}

#[test]
fn minor_version_and_compatible_flags_are_kept() {
    let newer = |bytes: &mut Vec<u8>| {
        bytes[10] = 3;
        bytes[56] = 0x80;
    };
    let file = resealed(&sample_index().encode(), newer);
    assert!(parse_index(&file).unwrap().encode() == file);
    let tombstone = Tombstone::new(REPOSITORY, OBJECT, vec![id(3)]).unwrap();
    let file = resealed(&tombstone.encode(), newer);
    assert!(parse_tombstone(&file).unwrap().encode() == file);
}

#[test]
fn unknown_major_version_or_incompatible_flag_is_unsupported() {
    let tombstone = Tombstone::new(REPOSITORY, OBJECT, vec![id(3)]).unwrap();
    for (position, what) in [
        (8, Feature::MajorVersion(2)),
        (52, Feature::IncompatibleFlags(2)),
    ] {
        let expected = FormatError::Unsupported { what };
        let (index, tombstone) = (sample_index().encode(), tombstone.encode());
        let change = |file: &mut Vec<u8>| file[position] = 2;
        let result = parse_index(&resealed(&index, change));
        assert_eq!(result, Err(expected));
        let result = parse_tombstone(&resealed(&tombstone, change));
        assert_eq!(result, Err(expected));

        // The end marker is changed as well: a newer format may have another one.
        let without_marker = |mut file: Vec<u8>| {
            file[position] = 2;
            *file.last_mut().unwrap() = b'2';
            file
        };
        assert_eq!(parse_index(&without_marker(index)), Err(expected));
        assert_eq!(parse_tombstone(&without_marker(tombstone)), Err(expected));
    }
}

#[test]
fn files_of_another_repository_or_name_are_corrupt() {
    let index = sample_index().encode();
    let tombstone = Tombstone::new(REPOSITORY, OBJECT, vec![id(3)]).unwrap();
    let tombstone = tombstone.encode();
    for (repository, object) in [(id(9), OBJECT), (REPOSITORY, id(9))] {
        assert_corrupt(Index::parse(&index, repository, object, CHUNK), "index");
        let parsed = Tombstone::parse(&tombstone, repository, object);
        assert_corrupt(parsed, "tombstone");
    }
    assert_corrupt(parse_index(&tombstone), "tombstone as index");
    assert_corrupt(parse_tombstone(&index), "index as tombstone");
}

#[test]
fn any_changed_or_missing_byte_is_refused() {
    let index = sample_index().encode();
    let tombstone = Tombstone::new(REPOSITORY, OBJECT, vec![id(3)]).unwrap();
    let tombstone = tombstone.encode();
    for position in 0..index.len() {
        let mut changed = index.clone();
        changed[position] ^= 1;
        assert_corrupt(parse_index(&changed), "index with a changed byte");
        assert_corrupt(parse_index(&index[..position]), "truncated index");
    }
    for position in 0..tombstone.len() {
        let mut changed = tombstone.clone();
        changed[position] ^= 1;
        assert_corrupt(parse_tombstone(&changed), "tombstone with a changed byte");
        assert_corrupt(parse_tombstone(&tombstone[..position]), "truncated");
    }
}

#[test]
fn invalid_index_fields_are_corrupt_despite_a_valid_checksum() {
    let file = sample_index().encode();
    let first_pack = PREFIX_END + 2 * 16;
    let entry = first_pack + 32;
    for (name, position, value) in [
        ("fewer packs", PAYLOAD, 1),
        ("more packs", PAYLOAD, 3),
        ("pack count overflow", PAYLOAD + 3, 0xff),
        ("fewer superseded", PAYLOAD + 4, 1),
        ("more superseded", PAYLOAD + 4, 3),
        ("superseded count overflow", PAYLOAD + 7, 0xff),
        ("pack length", first_pack + 16, file[first_pack + 16] ^ 8),
        ("pack length overflow", first_pack + 23, 0xff),
        ("fewer blobs", first_pack + 24, 1),
        ("more blobs", first_pack + 24, 3),
        ("blob count overflow", first_pack + 27, 0xff),
        ("pack reserved", first_pack + 28, 1),
        ("offset in the header", entry + 32, 56),
        ("overlap", entry + 48 + 32, file[entry + 48 + 32] - 8),
        ("offset outside the pack", entry + 48 + 35, 0xff),
        ("stored length", entry + 36, 0),
        ("raw length", entry + 43, 1),
        ("type", entry + 44, 0),
        ("encoding", entry + 45, 2),
        ("entry reserved", entry + 46, 1),
    ] {
        assert_ne!(file[position], value, "{name} changes nothing");
        let changed = resealed(&file, |bytes| bytes[position] = value);
        assert_corrupt(parse_index(&changed), name);
    }
    let longer = resealed(&file, |bytes| bytes.push(0));
    assert_corrupt(parse_index(&longer), "trailing byte");
}

#[test]
fn invalid_tombstone_fields_are_corrupt_despite_a_valid_checksum() {
    let tombstone = Tombstone::new(REPOSITORY, OBJECT, vec![id(3), id(4)]).unwrap();
    let file = tombstone.encode();
    for (name, position, value) in [
        ("fewer packs", PAYLOAD, 1),
        ("more packs", PAYLOAD, 3),
        ("count overflow", PAYLOAD + 3, 0xff),
        ("reserved", PAYLOAD + 4, 1),
    ] {
        let changed = resealed(&file, |bytes| bytes[position] = value);
        assert_corrupt(parse_tombstone(&changed), name);
    }
    let longer = resealed(&file, |bytes| bytes.push(0));
    assert_corrupt(parse_tombstone(&longer), "trailing byte");
}

fn empty_pack(number: u8) -> IndexedPack {
    IndexedPack::new(id(number), vec![], CHUNK).unwrap()
}

fn filled_pack(number: u8) -> IndexedPack {
    IndexedPack::new(id(number), sample_entries().1, CHUNK).unwrap()
}

#[test]
fn index_file_with_repeated_ids_is_corrupt() {
    let packs = vec![filled_pack(0xa1), empty_pack(0xa2), empty_pack(0xa3)];
    let superseded = vec![id(0xb1), id(0xb2), id(0xb3)];
    let file = Index::new(REPOSITORY, OBJECT, superseded, packs);
    let file = file.unwrap().encode();
    let third_pack = PREFIX_END + 3 * 16 + filled_pack(0xa1).encoded_len() + 32;

    for (case, position, value) in [
        ("supersedes itself", PREFIX_END + 16, OBJECT),
        ("superseded twice", PREFIX_END + 2 * 16, id(0xb1)),
        ("pack twice", third_pack, id(0xa2)),
        ("pack twice with other lengths", third_pack, id(0xa1)),
    ] {
        let repeated = resealed(&file, |bytes| {
            bytes[position..][..16].copy_from_slice(value.as_bytes());
        });
        assert_corrupt(parse_index(&repeated), case);
    }
}

#[test]
fn index_with_repeated_ids_cannot_be_built() {
    let (one, two) = (id(0xb1), id(0xb2));
    let (first, second) = (empty_pack(1), empty_pack(2));
    let longer = filled_pack(1);
    for (case, superseded, packs) in [
        ("supersedes itself", vec![one, OBJECT], vec![]),
        ("superseded twice", vec![one, two, one], vec![]),
        (
            "pack twice",
            vec![],
            vec![first.clone(), second, first.clone()],
        ),
        ("pack twice with other lengths", vec![], vec![first, longer]),
    ] {
        assert_invalid(Index::new(REPOSITORY, OBJECT, superseded, packs), case);
    }
    // Names of different kinds of file have nothing to do with each other.
    let packs = vec![empty_pack(0xb1), empty_pack(0x22)];
    Index::new(REPOSITORY, OBJECT, vec![one], packs).unwrap();
}

#[test]
fn tombstone_with_repeated_ids_is_refused() {
    let file = Tombstone::new(REPOSITORY, OBJECT, vec![id(3), id(4), id(5)]);
    let file = file.unwrap().encode();
    let repeated = resealed(&file, |bytes| bytes[PREFIX_END + 2 * 16..].fill(3));
    assert_corrupt(parse_tombstone(&repeated), "pack twice");
    let refused = Tombstone::new(REPOSITORY, OBJECT, vec![id(3), id(4), id(3)]);
    assert_invalid(refused, "pack twice");
}

/// Different ids in ascending order, because sorting others takes a minute in a debug build.
fn distinct_ids(count: usize) -> Vec<ObjectId> {
    let id = |number: usize| ObjectId::from_bytes((number as u128).to_be_bytes());
    (0..count).map(id).collect()
}

#[test]
fn file_size_limits_are_inclusive() {
    // Ids alone can fill both kinds of file to exactly the limit.
    let ids = |max_len: usize| distinct_ids((max_len - HEADER_LEN - 8 - TRAILER_LEN) / 16);

    let mut packs = ids(MAX_TOMBSTONE_LEN);
    let tombstone = Tombstone::new(REPOSITORY, OBJECT, packs.clone()).unwrap();
    let file = tombstone.encode();
    assert_eq!(file.len(), 16 << 20);
    assert!(parse_tombstone(&file) == Ok(tombstone));
    packs.push(id(5));
    assert_invalid(Tombstone::new(REPOSITORY, OBJECT, packs), "tombstone");
    let above = resealed(&file, |bytes| {
        bytes[PAYLOAD..][..4].copy_from_slice(&1_048_570u32.to_le_bytes());
        bytes.extend_from_slice(&[5; 16]);
    });
    assert_corrupt(parse_tombstone(&above), "tombstone");

    let mut superseded = ids(MAX_INDEX_LEN);
    let index = Index::new(REPOSITORY, OBJECT, superseded.clone(), vec![]).unwrap();
    let file = index.encode();
    assert_eq!(file.len(), 256 << 20);
    assert!(parse_index(&file) == Ok(index));
    superseded.push(id(5));
    let refused = Index::new(REPOSITORY, OBJECT, superseded, vec![]);
    assert_invalid(refused, "index");
    let above = resealed(&file, |bytes| {
        bytes[PAYLOAD + 4..][..4].copy_from_slice(&16_777_210u32.to_le_bytes());
        bytes.extend_from_slice(&[5; 16]);
    });
    assert_corrupt(parse_index(&above), "index");
}

#[test]
fn blob_count_limit_per_pack_is_inclusive() {
    let mut entries = synthetic_entries(std::iter::repeat_n(1, MAX_PACK_BLOBS + 1));
    assert_invalid(IndexedPack::new(id(1), entries.clone(), CHUNK), "count");
    entries.pop();
    let pack = IndexedPack::new(id(1), entries, CHUNK).unwrap();
    let index = Index::new(REPOSITORY, OBJECT, vec![], vec![pack]).unwrap();
    let file = index.encode();
    assert!(parse_index(&file) == Ok(index));

    // One more entry that is valid in itself, in a pack whose length allows for it.
    let above = resealed(&file, |bytes| {
        let mut last = *bytes.last_chunk::<48>().unwrap();
        let offset = u32::from_le_bytes(*last[32..].first_chunk().unwrap()) + 56;
        last[32..36].copy_from_slice(&offset.to_le_bytes());
        bytes.extend_from_slice(&last);
        let len = u64::from(offset) + 56 + (MAX_PACK_BLOBS as u64 + 1) * 48 + 64;
        bytes[PREFIX_END + 16..][..8].copy_from_slice(&len.to_le_bytes());
        bytes[PREFIX_END + 24..][..4].copy_from_slice(&0x0010_0001u32.to_le_bytes());
    });
    assert_corrupt(parse_index(&above), "count");
}

#[test]
fn pack_size_limit_is_inclusive() {
    // Every full record takes 48 + 48 bytes besides its content.
    let mut lens = vec![CHUNK.bytes(); 4094];
    let used = 128 + 4094 * (u64::from(CHUNK.bytes()) + 96);
    lens.push((u64::from(MAX_PACK_SIZE) - used - 96) as u32);
    let pack = IndexedPack::new(id(1), synthetic_entries(lens.iter().copied()), CHUNK).unwrap();
    assert_eq!(pack.file_len(), 1 << 30);
    let index = Index::new(REPOSITORY, OBJECT, vec![], vec![pack]).unwrap();
    assert!(parse_index(&index.encode()) == Ok(index));

    lens[4094] += 8;
    let above = synthetic_entries(lens);
    assert_invalid(IndexedPack::new(id(1), above, CHUNK), "size");
}

#[test]
fn entries_that_no_pack_can_have_are_refused_when_writing() {
    let valid = synthetic_entries([100, 200]);
    assert!(IndexedPack::new(id(1), valid.clone(), CHUNK).is_ok());
    let refused = |name, change: fn(&mut PackEntry)| {
        let mut entries = valid.clone();
        change(&mut entries[1]);
        assert_invalid(IndexedPack::new(id(1), entries, CHUNK), name);
    };
    refused("overlap", |entry| entry.offset -= 8);
    refused("gap", |entry| entry.offset += 8);
    refused("empty blob", |entry| entry.info.raw_len = 0);
    refused("raw and stored length", |entry| entry.info.stored_len = 199);
}

/// Runs both parsers. Accepted files must re-encode to the same bytes.
fn parse_everything(bytes: &[u8]) {
    if let Ok(index) = parse_index(bytes) {
        assert_eq!(index.encode(), bytes);
    }
    if let Ok(tombstone) = parse_tombstone(bytes) {
        assert_eq!(tombstone.encode(), bytes);
    }
}

fn blobs() -> impl Strategy<Value = Vec<(BlobType, Vec<u8>)>> {
    let blob_type = prop_oneof![Just(BlobType::Data), Just(BlobType::Map)];
    vec((blob_type, vec(0u8..4, 1..100)), 0..5)
}

proptest! {
    #[test]
    fn arbitrary_indexes_and_tombstones_round_trip(
        superseded in hash_set(any::<[u8; 16]>(), 0..5),
        packs in hash_map(any::<[u8; 16]>(), blobs(), 0..5),
    ) {
        let ids: Vec<_> = superseded.into_iter().map(ObjectId::from_bytes).collect();
        let packs = packs
            .iter()
            .map(|(pack_id, blobs)| {
                let (len, entries) = pack(blobs);
                let pack = IndexedPack::new(ObjectId::from_bytes(*pack_id), entries, CHUNK);
                let pack = pack.unwrap();
                assert_eq!(pack.file_len(), len);
                pack
            })
            .collect();
        let index = Index::new(REPOSITORY, OBJECT, ids.clone(), packs).unwrap();
        prop_assert_eq!(parse_index(&index.encode()), Ok(index));
        let tombstone = Tombstone::new(REPOSITORY, OBJECT, ids).unwrap();
        prop_assert_eq!(parse_tombstone(&tombstone.encode()), Ok(tombstone));
    }

    #[test]
    fn arbitrary_bytes_never_panic(bytes in vec(any::<u8>(), 0..400)) {
        parse_everything(&bytes);
        parse_everything(&sealed(FileKind::Index, &bytes));
        parse_everything(&sealed(FileKind::Tombstone, &bytes));
        // Small counts, so that the parser gets past them.
        parse_everything(&sealed(FileKind::Index, &[&[2, 0, 0, 0, 1, 0, 0, 0], &bytes[..]].concat()));
    }

    #[test]
    fn changed_index_never_panics(
        changes in vec((any::<prop::sample::Index>(), any::<u8>()), 1..8),
    ) {
        let changed = resealed(&sample_index().encode(), |bytes| {
            for (position, value) in changes {
                let position = position.index(bytes.len());
                bytes[position] = value;
            }
        });
        parse_everything(&changed);
    }
}
