use imgtool_format::gpt::SectorSize;

use super::*;

/// 1024 bytes with the check value 0x0201 and the original bytes 3, 4 and 5, 6.
fn protected() -> Vec<u8> {
    let mut bytes = vec![0; 1024];
    bytes[..4].copy_from_slice(b"FILE");
    bytes[4] = 48;
    bytes[6] = 3;
    bytes[RECORD_FLAGS] = 1;
    bytes[48..54].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
    bytes[510..512].copy_from_slice(&[1, 2]);
    bytes[1022..].copy_from_slice(&[1, 2]);
    bytes
}

#[test]
fn fixups_are_undone() {
    let record = FileRecord::parse(protected()).unwrap();
    assert_eq!(record.bytes[508..514], [0, 0, 3, 4, 0, 0]);
    assert_eq!(record.bytes[1020..], [0, 0, 5, 6]);
}

#[test]
fn broken_fixups_are_refused() {
    // Offset and new value of one byte.
    for (at, value) in [
        (510, 0),
        (511, 0),
        (1022, 0),
        (1023, 0),
        (48, 0),
        // Other counts, and tables behind the end.
        (6, 0),
        (6, 2),
        (6, 4),
        (7, 1),
        (5, 4),
        (5, 0xFF),
    ] {
        let mut bytes = protected();
        bytes[at] = value;
        assert!(FileRecord::parse(bytes).is_err(), "byte {at} = {value}");
    }
    // Consistent content, but a table at an odd offset, in the header, or in the end of a unit.
    for (offset, table) in [(49, [1, 2, 3, 4, 5, 6]), (506, [1, 2, 3, 4, 1, 2])] {
        let mut bytes = protected();
        bytes[4..6].copy_from_slice(&(offset as u16).to_le_bytes());
        bytes[offset..offset + 6].copy_from_slice(&table);
        assert!(FileRecord::parse(bytes).is_err(), "table at {offset}");
    }
    let mut bytes = protected();
    bytes[4] = 6;
    bytes[510..512].copy_from_slice(&[3, 0]);
    bytes[1022..].copy_from_slice(&[3, 0]);
    assert!(FileRecord::parse(bytes).is_err(), "table in the header");

    assert!(FileRecord::parse(protected()[..1023].to_vec()).is_err());
    assert!(FileRecord::parse(b"FILE".to_vec()).is_err());
}

/// A record with these attributes.
fn record(attributes: &[u8]) -> FileRecord {
    let mut bytes = protected();
    bytes[20] = 56;
    bytes[24..28].copy_from_slice(&(56 + attributes.len() as u32).to_le_bytes());
    bytes[56..56 + attributes.len()].copy_from_slice(attributes);
    FileRecord::parse(bytes).unwrap()
}

fn attribute(kind: u32, name_len: u8, len: usize) -> Vec<u8> {
    let mut bytes = vec![0; len];
    bytes[..4].copy_from_slice(&kind.to_le_bytes());
    bytes[4..8].copy_from_slice(&(len as u32).to_le_bytes());
    bytes[NAME_LEN] = name_len;
    bytes
}

#[test]
fn the_unnamed_data_attribute_is_found_behind_others() {
    let mut attributes = attribute(0x10, 0, 72);
    attributes.extend(attribute(TYPE_DATA, 4, 32));
    attributes.extend(attribute(TYPE_DATA, 0, 40));
    attributes.extend(attribute(TYPE_DATA, 0, 24));
    attributes.extend(TYPE_END.to_le_bytes());
    assert_eq!(record(&attributes).unnamed_data().unwrap().len(), 40);
}

#[test]
fn damaged_attribute_lists_are_refused() {
    let end = TYPE_END.to_le_bytes();
    let mut too_long = attribute(TYPE_DATA, 0, 24);
    too_long[4] = 25;
    let mut too_short = attribute(TYPE_DATA, 0, 24);
    too_short[4] = 23;
    let named = [attribute(TYPE_DATA, 1, 24), end.to_vec()].concat();
    let rows: [(&str, &[u8]); 7] = [
        ("empty", &[]),
        ("only the end", &end),
        ("only a named one", &named),
        ("without an end", &attribute(0x10, 0, 24)),
        ("cut off type", &end[..3]),
        ("longer than the record", &too_long),
        ("shorter than its header", &too_short),
    ];
    for (what, attributes) in rows {
        assert!(record(attributes).unnamed_data().is_err(), "{what}");
    }

    for (at, value) in [(20, 0xFF), (21, 0xFF), (25, 5), (27, 0xFF)] {
        let mut damaged = record(&end);
        damaged.bytes[at] = value;
        assert!(damaged.unnamed_data().is_err(), "byte {at} = {value}");
    }
}
/// 100 clusters of 512 bytes.
fn geometry() -> Geometry {
    let mut sector = [0; 512];
    sector[11..13].copy_from_slice(&512_u16.to_le_bytes());
    sector[13] = 1;
    sector[40] = 100;
    sector[64] = 2;
    Geometry::parse(&sector, &(0..100 * 512), SectorSize::B512).unwrap()
}

/// A non-resident attribute with these runs and three equal sizes.
fn data_attribute(clusters: u8, runs: &[u8]) -> Vec<u8> {
    let mut bytes = attribute(TYPE_DATA, 0, 80);
    bytes[NON_RESIDENT] = 1;
    bytes[HIGHEST_CLUSTER] = clusters - 1;
    bytes[RUNS_OFFSET] = 64;
    for size in [ALLOCATED_LEN, DATA_LEN, VALID_LEN] {
        bytes[size + 1] = clusters * 2;
    }
    bytes[64..64 + runs.len()].copy_from_slice(runs);
    bytes
}

#[test]
fn whole_data_needs_one_attribute_that_fits_into_the_volume() {
    const RUNS: [u8; 7] = [0x11, 50, 10, 0x11, 50, 0, 0];
    let end = TYPE_END.to_le_bytes();
    let list = attribute(TYPE_ATTRIBUTE_LIST, 0, 24);
    let refused = |attributes: &[&[u8]]| {
        let record = record(&attributes.concat());
        record.whole_data(geometry()).err()
    };

    assert_eq!(refused(&[&data_attribute(100, &RUNS), &end]), None);
    // Overlapping runs with 101 clusters.
    let mut large = RUNS;
    large[1] = 51;
    assert_eq!(
        refused(&[&data_attribute(101, &large), &end]),
        Some("a system file is larger than the volume")
    );
    // The list also counts behind the data attribute.
    for attributes in [
        [&list[..], &data_attribute(100, &RUNS), &end],
        [&data_attribute(100, &RUNS), &list[..], &end],
    ] {
        assert_eq!(
            refused(&attributes),
            Some("a system file has an attribute list")
        );
    }
}
