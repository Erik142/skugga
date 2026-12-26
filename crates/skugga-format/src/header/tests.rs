use super::*;

const REPOSITORY: ObjectId = ObjectId::from_bytes([0x11; 16]);
const OBJECT: ObjectId = ObjectId::from_bytes([0x22; 16]);
const MAX_LEN: usize = 256;

fn sealed_file() -> Vec<u8> {
    let mut file = FileHeader::new(REPOSITORY, OBJECT)
        .encode(FileKind::Index)
        .to_vec();
    file.extend_from_slice(b"payload");
    seal(&mut file);
    file
}

fn parse(file: &[u8]) -> Result<(FileHeader, &[u8]), FormatError> {
    parse_sealed(file, FileKind::Index, MAX_LEN)
}

#[test]
fn header_has_the_specified_layout() {
    let header = FileHeader {
        minor_version: 0x0201,
        compatible_flags: 0x0403_0201,
        repository_id: REPOSITORY,
        object_id: OBJECT,
    };
    let mut expected = b"SKUGPACK\x01\x00\x01\x02\x40\x00\x00\x00".to_vec();
    expected.extend_from_slice(&[0x11; 16]);
    expected.extend_from_slice(&[0x22; 16]);
    expected.extend_from_slice(&[0; 8]);
    expected.extend_from_slice(&[1, 2, 3, 4, 0, 0, 0, 0]);

    let bytes = header.encode(FileKind::Pack);

    assert_eq!(bytes.as_slice(), expected);
    assert_eq!(FileHeader::parse(&bytes, FileKind::Pack), Ok(header));
}

#[test]
fn sealed_file_returns_its_payload() {
    let file = sealed_file();
    let (header, payload) = parse(&file).unwrap();
    assert_eq!(header, FileHeader::new(REPOSITORY, OBJECT));
    assert_eq!(payload, b"payload");
}

#[test]
fn any_changed_byte_is_refused() {
    let file = sealed_file();
    for position in 0..file.len() {
        let mut changed = file.clone();
        changed[position] ^= 1;
        assert!(parse(&changed).is_err(), "byte {position}");
    }
}

#[test]
fn every_truncation_is_refused() {
    let file = sealed_file();
    for len in 0..file.len() {
        assert!(
            matches!(parse(&file[..len]), Err(FormatError::Corrupt { .. })),
            "length {len}"
        );
    }
}

#[test]
fn size_limit_is_inclusive() {
    let file = sealed_file();
    let at_limit = parse_sealed(&file, FileKind::Index, file.len());
    let above_limit = parse_sealed(&file, FileKind::Index, file.len() - 1);
    assert!(at_limit.is_ok());
    assert!(matches!(above_limit, Err(FormatError::Corrupt { .. })));
}

/// Headers of a newer format, as a position and the feature that a 2 there stands for.
fn unsupported_headers() -> [(usize, Feature); 4] {
    [
        (8, Feature::MajorVersion(3)),
        (9, Feature::MajorVersion(0x0201)),
        (52, Feature::IncompatibleFlags(2)),
        (
            48,
            Feature::ReservedValue {
                field: "crypto suite",
                value: 2,
            },
        ),
    ]
}

#[test]
fn unsupported_features_are_reported_for_intact_files() {
    for (position, what) in unsupported_headers() {
        let mut file = sealed_file();
        file.truncate(file.len() - TRAILER_LEN);
        file[position] ^= 2;
        let without_trailer = file.clone();
        seal(&mut file);
        let expected = Err(FormatError::Unsupported { what });
        assert_eq!(parse(&file), expected, "byte {position}");
        // A newer format may end its files differently.
        assert_eq!(parse(&without_trailer), expected, "byte {position}");
    }
}

/// The end marker says that the hash before it covers the header, so a mismatch is damage.
#[test]
fn flipped_header_bit_is_corrupt_and_not_a_newer_format() {
    for (position, _) in unsupported_headers() {
        let mut file = sealed_file();
        file[position] ^= 2;
        let result = parse(&file);
        let is_corrupt = matches!(result, Err(FormatError::Corrupt { .. }));
        assert!(is_corrupt, "byte {position}: {result:?}");
    }
}

#[test]
fn invalid_header_fields_are_corrupt_despite_a_valid_trailer() {
    for (name, position) in [
        ("magic", 0),
        ("header length", 12),
        ("reserved at 50", 50),
        ("reserved at 60", 63),
    ] {
        let mut file = sealed_file();
        file[position] ^= 1;
        file.truncate(file.len() - TRAILER_LEN);
        seal(&mut file);
        assert!(
            matches!(parse(&file), Err(FormatError::Corrupt { .. })),
            "{name}"
        );
    }
}

#[test]
fn ids_of_another_repository_or_object_are_refused() {
    let header = FileHeader::new(REPOSITORY, OBJECT);
    assert_eq!(header.expect_ids(REPOSITORY, OBJECT), Ok(()));
    assert!(header.expect_ids(OBJECT, OBJECT).is_err());
    assert!(header.expect_ids(REPOSITORY, REPOSITORY).is_err());
}

#[test]
fn object_id_text_is_exactly_32_lowercase_hex_digits() {
    let text = "00112233445566778899aabbccddeeff";
    let id = ObjectId::from_hex(text).unwrap();
    assert_eq!(id.as_bytes()[..3], [0x00, 0x11, 0x22]);
    assert_eq!(id.to_string(), text);
    for invalid in [
        "",
        "00112233445566778899aabbccddeef",
        "00112233445566778899aabbccddeeff0",
        "00112233445566778899aabbccddeeff00",
        "00112233445566778899AABBCCDDEEFF",
        "00112233445566778899aabbccddeefg",
        "+0112233445566778899aabbccddeeff",
    ] {
        assert_eq!(ObjectId::from_hex(invalid), None, "{invalid:?}");
    }
}
