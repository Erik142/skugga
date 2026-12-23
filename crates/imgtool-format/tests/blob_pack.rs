//! Blob identity and limits, and the layout of pack files.

use imgtool_format::blob::{Blob, BlobInfo, BlobRecord, BlobType, Encoding, MAX_MAP_LEN};
use imgtool_format::config::{ChunkSize, MAX_PACK_SIZE};
use imgtool_format::header::{FileHeader, FileKind, HEADER_LEN, ObjectId};
use imgtool_format::pack::{
    DIRECTORY_ENTRY_LEN, FOOTER_LEN, MAX_PACK_BLOBS, PackBuilder, PackEntry, PackOutline,
    RecordWalk, encode_tail,
};
use imgtool_format::{Feature, FormatError};
use proptest::prelude::*;

const CHUNK: ChunkSize = ChunkSize::DEFAULT;
const LARGEST_CHUNK: u32 = 4 << 20;
const HEADER: FileHeader = FileHeader::new(
    ObjectId::from_bytes([0x11; 16]),
    ObjectId::from_bytes([0x22; 16]),
);

fn random_bytes(len: usize) -> Vec<u8> {
    let mut bytes = vec![0; len];
    blake3::Hasher::new().finalize_xof().fill(&mut bytes);
    bytes
}

fn encoded(blob_type: BlobType, raw: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let blob = Blob::new(blob_type, raw, CHUNK).unwrap();
    blob.compress().write_to(&mut bytes);
    bytes
}

fn decode(record: &[u8]) -> Result<Vec<u8>, FormatError> {
    BlobRecord::parse(record, CHUNK)?.decode()
}

#[track_caller]
fn assert_corrupt<T: std::fmt::Debug>(result: Result<T, FormatError>, case: &str) {
    assert!(
        matches!(result, Err(FormatError::Corrupt { .. })),
        "{case}: {result:?}"
    );
}

/// Three records: compressed data, raw data that needs padding, and a map.
fn sample_pack() -> (Vec<u8>, Vec<PackEntry>) {
    let mut file = Vec::new();
    let mut builder = PackBuilder::start(HEADER, &mut file);
    for (blob_type, raw) in [
        (BlobType::Data, vec![7; 5000]),
        (BlobType::Data, b"abc".to_vec()),
        (BlobType::Map, random_bytes(100)),
    ] {
        let record = Blob::new(blob_type, &raw, CHUNK).unwrap().compress();
        builder.append(&record, &mut file).unwrap();
    }
    let entries = builder.finish(&mut file);
    (file, entries)
}

fn directory_offset(file: &[u8], entries: &[PackEntry]) -> usize {
    file.len() - FOOTER_LEN - entries.len() * DIRECTORY_ENTRY_LEN
}

fn parse_pack(file: &[u8]) -> Result<Vec<PackEntry>, FormatError> {
    let header = file.first_chunk().expect("the test file has a header");
    let footer = file.last_chunk().expect("the test file has a footer");
    let outline = PackOutline::parse(header, footer, file.len() as u64)?;
    let range = outline.directory_range();
    outline.entries(&file[range.start as usize..range.end as usize], CHUNK)
}

/// Parses header, directory and footer without having the records.
fn parse_tail(entries: &[PackEntry], file_len: u64) -> Result<Vec<PackEntry>, FormatError> {
    let tail = encode_tail(&HEADER, entries);
    let (directory, footer) = tail.split_last_chunk().unwrap();
    let chunk_size = ChunkSize::new(LARGEST_CHUNK).unwrap();
    PackOutline::parse(&HEADER.encode(FileKind::Pack), footer, file_len)?
        .entries(directory, chunk_size)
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

fn file_len(entries: &[PackEntry]) -> u64 {
    let records: u64 = entries.iter().map(|entry| entry.info.record_len()).sum();
    (HEADER_LEN + entries.len() * DIRECTORY_ENTRY_LEN + FOOTER_LEN) as u64 + records
}

/// Applies a change and corrects the footer hash.
fn rehashed(file: &[u8], directory: usize, change: impl FnOnce(&mut [u8])) -> Vec<u8> {
    let mut changed = file.to_vec();
    change(&mut changed);
    let hash_at = file.len() - 40;
    let mut hasher = blake3::Hasher::new();
    hasher.update(&changed[..HEADER_LEN]);
    hasher.update(&changed[directory..hash_at]);
    changed[hash_at..hash_at + 32].copy_from_slice(hasher.finalize().as_bytes());
    changed
}

// The expected ids come from a separate implementation written from the BLAKE3 specification.
#[test]
fn blob_id_matches_golden_vectors() {
    let long: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    let rows: [(&[u8], &str, &str); 2] = [
        (
            b"imgtool",
            "fd671d3add8ce9f28a0924f853bc5844107fa9bef455b752d07823c1d0ced3a8",
            "591ec147212e7eeda41037afecb470584e079f397bcdcca25fd9f3d21912425b",
        ),
        (
            &long,
            "45b9fbf3c26a95730c7f7b8e4863bdf4f04c5ba76c41e3e57750d320e3d4b564",
            "ac8898400202db5f5816f8643e99bb32eb9f646c568224cbdd4ddcce5716fc89",
        ),
    ];
    let id = |blob_type, raw| Blob::new(blob_type, raw, CHUNK).unwrap().id().to_string();
    for (raw, data, map) in rows {
        assert_eq!(id(BlobType::Data, raw), data, "{} bytes", raw.len());
        assert_eq!(id(BlobType::Map, raw), map, "{} bytes", raw.len());
        assert_ne!(data, map);
    }
}

#[test]
fn incompressible_blob_is_stored_raw() {
    let raw = random_bytes(256 << 10);
    let record = Blob::new(BlobType::Data, &raw, CHUNK).unwrap().compress();
    assert_eq!(record.info().encoding, Encoding::Raw);
    assert_eq!(record.info().stored_len, 262_144);
    assert!(record.decode() == Ok(raw));
}

#[test]
fn blob_length_limits_are_inclusive() {
    for (blob_type, max) in [
        (BlobType::Data, CHUNK.bytes()),
        (BlobType::Map, MAX_MAP_LEN),
    ] {
        let bytes = random_bytes(max as usize + 1);
        for len in [1, max] {
            let raw = &bytes[..len as usize];
            let decoded = decode(&encoded(blob_type, raw));
            assert!(decoded.as_deref() == Ok(raw), "{blob_type:?} {len}");
        }
        for len in [0, max + 1] {
            let result = Blob::new(blob_type, &bytes[..len as usize], CHUNK).map(|blob| blob.id());
            assert!(
                matches!(result, Err(FormatError::InvalidArgument { .. })),
                "{blob_type:?} {len}"
            );
        }
    }
}

#[test]
fn pack_round_trips_and_has_the_specified_layout() {
    let (file, entries) = sample_pack();
    let directory = directory_offset(&file, &entries);
    let footer = file.len() - FOOTER_LEN;

    assert_eq!(file[..HEADER_LEN], HEADER.encode(FileKind::Pack));
    let mut last = entries[2].info.id.as_bytes().to_vec();
    last.extend_from_slice(&entries[2].offset.to_le_bytes());
    last.extend_from_slice(&[100, 0, 0, 0, 100, 0, 0, 0, 2, 0, 0, 0]);
    assert_eq!(file[footer - DIRECTORY_ENTRY_LEN..footer], last);
    assert_eq!(file[footer..][..8], (directory as u64).to_le_bytes());
    assert_eq!(file[footer + 8..][..8], [3, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(file[footer + 16..][..8], (file.len() as u64).to_le_bytes());
    assert_eq!(rehashed(&file, directory, |_| ()), file);
    assert_eq!(file[footer + 56..], *b"IMGTPKE1");

    assert_eq!(parse_pack(&file), Ok(entries.clone()));
    assert_eq!(encode_tail(&HEADER, &entries), file[directory..]);
    let contents = [&[7; 5000][..], b"abc", &random_bytes(100)];
    for (entry, raw) in entries.iter().zip(contents) {
        let record = &file[entry.offset as usize..];
        assert_eq!(entry.decode_blob(record, CHUNK).as_deref(), Ok(raw));
    }
}

#[test]
fn another_valid_record_is_not_returned_for_an_entry() {
    let (file, entries) = sample_pack();
    let record = &file[entries[1].offset as usize..];
    assert_corrupt(entries[0].decode_blob(record, CHUNK), "wrong record");
}

#[test]
fn empty_pack_round_trips() {
    let mut file = Vec::new();
    PackBuilder::start(HEADER, &mut file).finish(&mut file);
    assert_eq!(file.len(), HEADER_LEN + FOOTER_LEN);
    assert_eq!(parse_pack(&file), Ok(Vec::new()));
}

#[test]
fn any_change_to_pack_metadata_is_refused() {
    let (file, entries) = sample_pack();
    for position in (0..HEADER_LEN).chain(directory_offset(&file, &entries)..file.len()) {
        let mut changed = file.clone();
        changed[position] ^= 1;
        assert!(parse_pack(&changed).is_err(), "byte {position}");
    }
    for len in HEADER_LEN + FOOTER_LEN..file.len() {
        assert_corrupt(parse_pack(&file[..len]), "truncated");
    }
}

#[test]
fn newer_pack_format_is_unsupported_despite_a_wrong_footer() {
    let (mut file, _) = sample_pack();
    file[8] = 2;
    file.push(0);
    let what = Feature::MajorVersion(2);
    assert_eq!(parse_pack(&file), Err(FormatError::Unsupported { what }));
}

#[test]
fn invalid_pack_fields_are_corrupt_despite_a_valid_hash() {
    let (file, entries) = sample_pack();
    let directory = directory_offset(&file, &entries);
    let footer = file.len() - FOOTER_LEN;
    for (name, position, value) in [
        ("directory offset", footer, file[footer] ^ 8),
        ("directory offset overflow", footer + 7, 0xff),
        ("entry count", footer + 8, 2),
        ("entry count overflow", footer + 11, 0xff),
        ("footer reserved", footer + 12, 1),
        ("file length", footer + 16, file[footer + 16] ^ 8),
        ("entry offset", directory + 32, 72),
        ("entry stored length", directory + 36, 0),
        ("entry raw length", directory + 43, 1),
        ("entry type", directory + 44, 0),
        ("entry encoding", directory + 45, 2),
        ("entry reserved", directory + 47, 1),
        // One byte less stored, without a change of the padded length.
        ("length of a raw blob", directory + 2 * 48 + 36, 99),
    ] {
        let changed = rehashed(&file, directory, |bytes| bytes[position] = value);
        assert_corrupt(parse_pack(&changed), name);
    }
}

#[test]
fn records_must_fill_the_space_before_the_directory() {
    let valid = synthetic_entries([100, 200, 300]);
    let len = file_len(&valid);
    assert_eq!(parse_tail(&valid, len), Ok(valid.clone()));
    // The last entry decides where `encode_tail` says that the directory starts.
    for (name, index, offset) in [
        ("starts in the header", 0, 0),
        ("gap after the header", 0, HEADER_LEN as u32 + 8),
        ("overlap", 1, valid[1].offset - 8),
        ("gap", 1, valid[1].offset + 8),
        ("beyond the directory", 1, u32::MAX),
        ("last entry beyond the directory", 2, u32::MAX),
    ] {
        let mut changed = valid.clone();
        changed[index].offset = offset;
        assert_corrupt(parse_tail(&changed, len), name);
    }

    let (file, entries) = sample_pack();
    let directory = directory_offset(&file, &entries);
    // Shorten the last record, so that the directory no longer follows it.
    let changed = rehashed(&file, directory, |bytes| {
        bytes[directory + 2 * 48 + 36] = 50;
        bytes[directory + 2 * 48 + 40] = 50;
    });
    assert_corrupt(parse_pack(&changed), "gap before the directory");
}

/// Record lengths that fill a pack to exactly 1 GiB.
fn full_pack_lens() -> Vec<u32> {
    let mut lens = vec![LARGEST_CHUNK; 255];
    let used = file_len(&synthetic_entries(lens.iter().copied()));
    let overhead = file_len(&synthetic_entries([8])) - file_len(&[]) - 8;
    lens.push((u64::from(MAX_PACK_SIZE) - used - overhead) as u32);
    lens
}

#[test]
fn pack_limits_are_inclusive_when_parsing() {
    let mut lens = full_pack_lens();
    let full = synthetic_entries(lens.iter().copied());
    assert_eq!(file_len(&full), 1 << 30);
    assert_eq!(parse_tail(&full, 1 << 30), Ok(full));
    lens[255] += 8;
    let above = synthetic_entries(lens);
    assert_corrupt(parse_tail(&above, (1 << 30) + 8), "size");

    let mut many = synthetic_entries(std::iter::repeat_n(1, (1 << 20) + 1));
    assert_corrupt(parse_tail(&many, file_len(&many)), "count");
    many.pop();
    assert!(parse_tail(&many, file_len(&many)) == Ok(many));
}

#[test]
fn builder_stops_at_the_size_limit() {
    let chunk_size = ChunkSize::new(LARGEST_CHUNK).unwrap();
    let raw = random_bytes(LARGEST_CHUNK as usize);
    let record = |len: u32| {
        let raw = &raw[..len as usize];
        let blob = Blob::new(BlobType::Data, raw, chunk_size).unwrap();
        blob.compress()
    };
    let last = full_pack_lens()[255];
    let mut out = Vec::new();
    let mut builder = PackBuilder::start(HEADER, &mut out);
    let largest = record(LARGEST_CHUNK);
    for _ in 0..255 {
        out.clear();
        builder.append(&largest, &mut out).unwrap();
    }
    out.clear();
    let too_long = record(last + 1);
    assert!(!builder.has_room_for(&too_long));
    assert!(matches!(
        builder.append(&too_long, &mut out),
        Err(FormatError::InvalidArgument { .. })
    ));
    assert!(out.is_empty());

    builder.append(&record(last), &mut out).unwrap();
    assert_eq!(builder.file_len(), 1 << 30);
}

#[test]
fn builder_stops_at_the_blob_limit() {
    let blob = Blob::new(BlobType::Data, b"x", CHUNK).unwrap();
    let record = blob.compress();
    let mut out = Vec::new();
    let mut builder = PackBuilder::start(HEADER, &mut out);
    for _ in 0..1 << 20 {
        out.clear();
        builder.append(&record, &mut out).unwrap();
    }
    assert!(!builder.has_room_for(&record));
    assert!(builder.append(&record, &mut out).is_err());
}

#[test]
fn walk_finds_the_records_without_the_footer() {
    let (file, entries) = sample_pack();
    let expected: Vec<_> = entries.iter().map(|e| Ok((e.offset, e.info))).collect();
    let walk = |bytes| {
        RecordWalk::new(bytes, CHUNK)
            .unwrap()
            .map(|item| item.map(|(offset, record)| (offset, *record.info())))
            .collect::<Vec<_>>()
    };

    assert_eq!(walk(&file[..directory_offset(&file, &entries)]), expected);
    // With the rest of the file, the walk ends with one error where the directory starts.
    let found = walk(&file);
    assert_eq!(found[..3], expected);
    assert_eq!(found.len(), 4);
    assert_corrupt(found[3], "directory");
}

#[test]
fn walk_is_bounded() {
    let record = encoded(BlobType::Data, b"x");
    let mut file = HEADER.encode(FileKind::Pack).to_vec();
    file.extend_from_slice(&record.repeat(MAX_PACK_BLOBS));
    assert!(RecordWalk::new(&file, CHUNK).unwrap().all(|r| r.is_ok()));
    file.extend_from_slice(&record);
    let mut walk = RecordWalk::new(&file, CHUNK).unwrap();
    assert_corrupt(walk.nth(MAX_PACK_BLOBS).unwrap(), "count");
    assert!(walk.next().is_none());

    let mut large = vec![0; MAX_PACK_SIZE as usize + 1];
    large[..HEADER_LEN].copy_from_slice(&file[..HEADER_LEN]);
    assert_corrupt(RecordWalk::new(&large, CHUNK).map(|_| ()), "size");
    large.pop();
    assert!(RecordWalk::new(&large, CHUNK).is_ok());
}

/// Runs every parser. Only a panic is a failure.
fn parse_everything(bytes: &[u8]) {
    let _ = decode(bytes);
    if let Ok(walk) = RecordWalk::new(bytes, CHUNK) {
        walk.flatten().for_each(|(_, record)| drop(record.decode()));
    }
    if bytes.len() >= HEADER_LEN + FOOTER_LEN {
        let _ = parse_pack(bytes);
    }
}

proptest! {
    #[test]
    fn arbitrary_blobs_round_trip(
        raw in prop::collection::vec(0u8..4, 1..3000),
        map in any::<bool>(),
    ) {
        let blob_type = if map { BlobType::Map } else { BlobType::Data };
        prop_assert_eq!(decode(&encoded(blob_type, &raw)), Ok(raw));
    }

    #[test]
    fn arbitrary_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..400)) {
        parse_everything(&bytes);
        parse_everything(&[b"BLOB\x01\x01\0\0", &bytes[..]].concat());
        parse_everything(&[&HEADER.encode(FileKind::Pack), &bytes[..]].concat());
    }

    #[test]
    fn changed_pack_never_panics(
        changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..8),
    ) {
        let (file, entries) = sample_pack();
        let changed = rehashed(&file, directory_offset(&file, &entries), |bytes| {
            for (position, value) in changes {
                bytes[position.index(file.len())] = value;
            }
        });
        parse_everything(&changed);
    }
}
