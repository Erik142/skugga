use super::*;

const CHUNK: ChunkSize = ChunkSize::DEFAULT;

fn random_bytes(len: usize) -> Vec<u8> {
    let mut bytes = vec![0; len];
    blake3::Hasher::new().finalize_xof().fill(&mut bytes);
    bytes
}

fn data(raw: &[u8]) -> Blob<'_> {
    Blob::new(BlobType::Data, raw, CHUNK).unwrap()
}

fn encoded(record: &BlobRecord<'_>) -> Vec<u8> {
    let mut bytes = Vec::new();
    record.write_to(&mut bytes);
    bytes
}

fn decode(record: &[u8]) -> Result<Vec<u8>, FormatError> {
    BlobRecord::parse(record, CHUNK)?.decode()
}

#[track_caller]
fn assert_corrupt(result: Result<Vec<u8>, FormatError>, case: &str) {
    assert!(
        matches!(result, Err(FormatError::Corrupt { .. })),
        "{case}: {result:?}"
    );
}

#[test]
fn compressible_blob_is_stored_as_zstd() {
    let raw = vec![7; 256 << 10];
    let record = data(&raw).compress();
    assert_eq!(record.info().encoding, Encoding::Zstd);
    assert!(record.info().stored_len < 1000);
    assert_eq!(decode(&encoded(&record)), Ok(raw));
}

#[test]
fn record_has_the_specified_layout() {
    let map = Blob::new(BlobType::Map, b"abc", CHUNK).unwrap();
    let mut expected = b"BLOB\x02\x00\x00\x00\x03\x00\x00\x00\x03\x00\x00\x00".to_vec();
    expected.extend_from_slice(map.id().as_bytes());
    expected.extend_from_slice(b"abc\0\0\0\0\0");
    let bytes = encoded(&map.compress());
    assert_eq!(bytes, expected);

    let parsed = BlobRecord::parse(&bytes, CHUNK).unwrap();
    assert_eq!(parsed.info().record_len(), 56);
    assert_eq!(encoded(&parsed), bytes);
}

#[test]
fn any_changed_byte_of_a_raw_record_is_corrupt() {
    let record = encoded(&data(&random_bytes(61)).compress());
    assert_eq!(record[5], 0, "the test needs a raw record");
    for position in 0..record.len() {
        let mut changed = record.clone();
        changed[position] ^= 1;
        assert_corrupt(decode(&changed), &format!("byte {position}"));
    }
    for len in 0..record.len() {
        assert_corrupt(decode(&record[..len]), &format!("length {len}"));
    }
}

#[test]
fn a_changed_zstd_record_never_gives_other_bytes() {
    let raw: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    let record = encoded(&data(&raw).compress());
    assert_eq!(record[5], 1, "the test needs a zstd record");
    for position in 0..record.len() {
        let mut changed = record.clone();
        changed[position] ^= 1;
        // Some bits of a frame do not affect its output.
        if decode(&changed) != Ok(raw.clone()) {
            assert_corrupt(decode(&changed), &format!("byte {position}"));
        }
    }
}

#[test]
fn zstd_blob_must_be_one_frame_of_the_declared_length() {
    let raw = [7; 5000];
    let compress = |bytes: &[u8]| zstd::bulk::compress(bytes, 3).unwrap();
    let frame = compress(&raw);
    let skippable = b"\x50\x2a\x4d\x18\x01\x00\x00\x00x";
    let decode_as = |raw_len: u32, stored: &[u8]| {
        let info = BlobInfo {
            blob_type: BlobType::Data,
            encoding: Encoding::Zstd,
            raw_len,
            stored_len: stored.len() as u32,
            id: data(&raw).id(),
        };
        let stored = Cow::Borrowed(stored);
        decode(&encoded(&BlobRecord { info, stored }))
    };

    assert_eq!(decode_as(5000, &frame), Ok(raw.to_vec()));
    assert_corrupt(decode_as(5001, &frame), "output is shorter");
    assert_corrupt(decode_as(4999, &frame), "output is longer");
    // The first five give the right bytes to a decoder that accepts several frames.
    for (name, stored) in [
        ("empty second frame", [&frame[..], &compress(&[])].concat()),
        ("content in two frames", compress(&raw[..2500]).repeat(2)),
        ("skippable frame after", [&frame[..], skippable].concat()),
        ("skippable frame before", [skippable, &frame[..]].concat()),
        ("trailing byte", [&frame[..], &[0]].concat()),
        ("skippable frame only", skippable.to_vec()),
        ("cut short", frame[..frame.len() - 1].to_vec()),
        ("not zstd", vec![0; 20]),
    ] {
        assert_corrupt(decode_as(5000, &stored), name);
    }
}

#[test]
fn short_zstd_output_is_not_filled_with_zeros() {
    let padded = [0; 5001];
    // The id fits the declared length, but the frame holds one byte less.
    let stored = data(&padded[..5000]).compress().stored;
    let stored_len = stored.len() as u32;
    let info = BlobInfo {
        stored_len,
        ..*data(&padded).compress().info()
    };
    let record = encoded(&BlobRecord { info, stored });
    assert_corrupt(decode(&record), "short output");
}

#[test]
fn invalid_lengths_are_corrupt() {
    let bytes = random_bytes(300_000);
    let above = CHUNK.bytes() + 1;
    let map_above = MAX_MAP_LEN + 1;
    for (blob_type, encoding, raw_len, stored_len) in [
        (BlobType::Data, Encoding::Raw, 0, 0),
        (BlobType::Data, Encoding::Raw, above, above),
        (BlobType::Data, Encoding::Zstd, above, 100),
        (BlobType::Map, Encoding::Zstd, map_above, 100),
        (BlobType::Data, Encoding::Raw, u32::MAX, u32::MAX),
        (BlobType::Data, Encoding::Raw, 1000, 999),
        (BlobType::Data, Encoding::Raw, 999, 1000),
        (BlobType::Data, Encoding::Zstd, 999, 1000),
        (BlobType::Data, Encoding::Zstd, 1000, 0),
    ] {
        let info = BlobInfo {
            blob_type,
            encoding,
            raw_len,
            stored_len,
            id: data(b"x").id(),
        };
        let expected = Err(FormatError::corrupt("blob length is outside the limits"));
        assert_eq!(info.check(CHUNK), expected, "{info:?}");
        // The lengths are refused even if enough bytes follow.
        let record = [&info.encode_header()[..], &bytes].concat();
        assert_corrupt(decode(&record), &format!("{info:?}"));
    }
}

#[test]
fn unknown_record_values_are_corrupt() {
    let record = encoded(&data(b"abc").compress());
    for (name, position, value) in [
        ("magic", 0, b'b'),
        ("type 0", 4, 0),
        ("type 3", 4, 3),
        ("encoding 2", 5, 2),
        ("reserved", 7, 1),
        ("padding", 55, 1),
    ] {
        let mut changed = record.clone();
        changed[position] = value;
        assert_corrupt(decode(&changed), name);
    }
}

#[test]
fn owned_record_equals_the_borrowed_one() {
    let chunk_size = ChunkSize::DEFAULT;
    // The first is stored raw, the second compressed.
    for (raw, encoding) in [(vec![1], Encoding::Raw), (vec![1; 1000], Encoding::Zstd)] {
        let blob = Blob::new(BlobType::Data, &raw, chunk_size).unwrap();
        let borrowed = blob.compress();
        let owned = blob.compress_owned();
        assert_eq!(owned.info().encoding, encoding);
        assert_eq!(owned.info().id, blob.id());
        assert_eq!(owned.into_record(), borrowed);
    }
}
