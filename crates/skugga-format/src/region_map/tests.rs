use super::*;

const KIB: u32 = 1024;
const ID: BlobId = BlobId::from_bytes([0xab; 32]);

fn shape(chunk_size: u32, unit: u32, len: u64) -> RegionShape {
    let chunk_size = ChunkSize::new(chunk_size).unwrap();
    RegionShape::new(chunk_size, AllocationUnit::new(unit).unwrap(), len).unwrap()
}

fn is_invalid_argument<T>(result: &Result<T, FormatError>) -> bool {
    matches!(result, Err(FormatError::InvalidArgument { .. }))
}

#[test]
fn region_map_has_the_specified_layout() {
    // Two chunks of 16 units; the last unit is short.
    let shape = shape(64 * KIB, 4096, 128 * 1024 - 100);
    let map = RegionMap::new(
        &shape,
        vec![Chunk::Data(ID), Chunk::Zero],
        vec![1, 0, 0, 0x80],
    );

    let mut expected = b"MAPR\x02\0\0\0\0\x10\0\0\x04\0\0\0".to_vec();
    expected.extend_from_slice(&[1, 2, 0, 0, 0, 0, 0, 0]);
    expected.extend_from_slice(&[0xab; 32]);
    expected.extend_from_slice(&[0; 32]);
    expected.extend_from_slice(&[1, 0, 0, 0x80, 0, 0, 0, 0]);

    let map = map.unwrap();
    assert_eq!(map.encode(), expected);
    assert_eq!(RegionMap::parse(&expected, &shape), Ok(map));
}

#[test]
fn allocation_unit_limits_are_inclusive() {
    for valid in [512, 4096, 2048 * KIB] {
        assert_eq!(
            AllocationUnit::new(valid).map(AllocationUnit::bytes),
            Ok(valid)
        );
    }
    for invalid in [0, 256, 513, 3072, 4096 * KIB, u32::MAX] {
        assert!(
            is_invalid_argument(&AllocationUnit::new(invalid)),
            "{invalid}"
        );
    }
}

#[test]
fn region_length_limits_are_inclusive() {
    let new = |len| RegionShape::new(ChunkSize::DEFAULT, AllocationUnit::new(4096).unwrap(), len);
    assert!(new(1).is_ok());
    assert!(new(256 << 20).is_ok());
    assert!(is_invalid_argument(&new(0)));
    assert!(is_invalid_argument(&new((256 << 20) + 1)));
}

#[test]
fn largest_region_is_accepted() {
    let shape = shape(4096 * KIB, 512, 4 << 30);
    let map = RegionMap::new(&shape, vec![Chunk::Data(ID); 1024], vec![0xff; 1 << 20]).unwrap();
    let bytes = map.encode();
    assert_eq!(bytes.len(), 16 + 1024 + 32 * 1024 + (1 << 20));
    assert_eq!(RegionMap::parse(&bytes, &shape), Ok(map));
}

#[test]
fn unit_larger_than_a_chunk_covers_all_its_chunks() {
    // Units of 128 KiB over chunks of 64 KiB: the first unit is used, the short second is not.
    let shape = shape(64 * KIB, 128 * KIB, 3 * 64 * 1024);
    let map = |chunks: [Chunk; 3]| RegionMap::new(&shape, chunks.to_vec(), vec![1]);
    assert!(map([Chunk::Zero, Chunk::Data(ID), Chunk::Unused]).is_ok());
    assert!(is_invalid_argument(&map([
        Chunk::Zero,
        Chunk::Unused,
        Chunk::Unused
    ])));
    assert!(is_invalid_argument(&map([
        Chunk::Zero,
        Chunk::Zero,
        Chunk::Zero
    ])));
}

#[test]
fn map_of_another_shape_is_refused() {
    let shape = shape(64 * KIB, 4096, 2 * 64 * 1024);
    assert!(is_invalid_argument(&RegionMap::new(
        &shape,
        vec![Chunk::Zero],
        vec![1; 4]
    )));
    assert!(is_invalid_argument(&RegionMap::new(
        &shape,
        vec![Chunk::Zero; 2],
        vec![1; 3]
    )));

    let valid = RegionMap::new(&shape, vec![Chunk::Zero; 2], vec![1; 4])
        .unwrap()
        .encode();
    let with_byte = |position: usize, value: u8| {
        let mut bytes = valid.clone();
        bytes[position] = value;
        bytes
    };
    let mut longer = valid.clone();
    longer.extend_from_slice(&[0; 8]);
    for (name, bytes) in [
        ("magic", with_byte(0, b'X')),
        ("chunk count below", with_byte(4, 1)),
        ("chunk count above", with_byte(4, 3)),
        ("chunk count near 2^32", with_byte(7, 0xff)),
        ("allocation unit", with_byte(9, 0x20)),
        ("bitmap length", with_byte(12, 3)),
        ("bitmap length near 2^32", with_byte(15, 0xff)),
        ("unlisted kind", with_byte(16, 3)),
        ("trailing bytes", longer),
        ("truncated", valid[..valid.len() - 1].to_vec()),
        ("empty", vec![]),
    ] {
        let result = RegionMap::parse(&bytes, &shape);
        assert!(
            matches!(result, Err(FormatError::Corrupt { .. })),
            "{name}: {result:?}"
        );
    }
}

#[test]
fn unused_units_are_refused_where_all_must_be_used() {
    // Two chunks of 16 units; the last unit is short.
    let any = shape(64 * KIB, 4096, 128 * 1024 - 100);
    let all_used = any.with_all_units_used();
    let zeros = || vec![Chunk::Zero; 2];

    let full = RegionMap::new(&all_used, zeros(), vec![0xff; 4]).unwrap();
    assert_eq!(RegionMap::parse(&full.encode(), &all_used), Ok(full));

    let detail = "region map has an unused unit in a stream of all sectors";
    for (name, chunks, used) in [
        ("first unit", zeros(), [0xfe, 0xff, 0xff, 0xff]),
        ("short last unit", zeros(), [0xff, 0xff, 0xff, 0x7f]),
        (
            "whole chunk",
            vec![Chunk::Unused, Chunk::Zero],
            [0, 0, 0xff, 0xff],
        ),
    ] {
        let new = |shape| RegionMap::new(shape, chunks.clone(), used.to_vec());
        let refused = Err(FormatError::InvalidArgument { detail });
        assert_eq!(new(&all_used), refused, "{name}");
        let bytes = new(&any).unwrap().encode();
        let corrupt = Err(FormatError::Corrupt { detail });
        assert_eq!(RegionMap::parse(&bytes, &all_used), corrupt, "{name}");
    }
}
