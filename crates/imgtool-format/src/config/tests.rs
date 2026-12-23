use proptest::prelude::*;

use super::*;
use crate::header::{HEADER_LEN, TRAILER_LEN, seal};

const ID: ObjectId = ObjectId::from_bytes([0x5a; 16]);
/// Offset of the config section's body in a file without other sections.
const BODY: usize = HEADER_LEN + 16;

fn config() -> Config {
    Config::new(ID, ChunkSize::DEFAULT, 0x0102_0304, DEFAULT_PACK_SIZE).unwrap()
}

/// Applies `change` to everything before the trailer and seals the result.
fn resealed(file: &[u8], change: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut changed = file[..file.len() - TRAILER_LEN].to_vec();
    change(&mut changed);
    seal(&mut changed);
    changed
}

fn append_section(file: &[u8], critical: bool) -> Vec<u8> {
    let spec = SectionSpec {
        tag: 7000,
        critical,
        repeatable: false,
    };
    resealed(file, |bytes| section::write_section(bytes, &spec, b"new"))
}

#[test]
fn config_has_the_specified_layout() {
    let file = config().encode();
    let mut section = vec![100, 0, 1, 0, 0, 0, 0, 0, 24, 0, 0, 0, 0, 0, 0, 0];
    section.extend_from_slice(&[1, 18, 1, 0, 0, 4, 0, 0]);
    section.extend_from_slice(&[4, 3, 2, 1, 0, 0, 0, 0]);
    section.extend_from_slice(&[0, 0, 0, 4, 0, 0, 0, 0]);

    assert_eq!(file.len(), 144);
    assert_eq!(file[..8], *b"IMGTCONF");
    assert_eq!(file[16..48], [0x5a; 32]);
    assert_eq!(file[HEADER_LEN..104], section);
    assert_eq!(file[136..], *b"IMGTEND1");
}

#[test]
fn chunk_size_limits_are_inclusive() {
    for valid in [64 << 10, 128 << 10, 256 << 10, 4 << 20] {
        assert_eq!(ChunkSize::new(valid).map(ChunkSize::bytes), Ok(valid));
    }
    for invalid in [0, 1, 32 << 10, 65_535, 65_537, 8 << 20, u32::MAX] {
        assert!(
            matches!(
                ChunkSize::new(invalid),
                Err(FormatError::InvalidArgument { .. })
            ),
            "{invalid}"
        );
    }
}

#[test]
fn pack_size_limit_is_inclusive() {
    let with_size = |size| Config::new(ID, ChunkSize::DEFAULT, 0, size);
    assert!(with_size(MAX_PACK_SIZE).is_ok());
    assert!(matches!(
        with_size(MAX_PACK_SIZE + 1),
        Err(FormatError::InvalidArgument { .. })
    ));
}

#[test]
fn invalid_config_fields_are_corrupt() {
    let rows: [(&str, usize, &[u8]); 8] = [
        ("unlisted chunking", 0, &[3]),
        ("chunk size below the limit", 1, &[15]),
        ("chunk size above the limit", 1, &[23]),
        ("unlisted id kind", 2, &[0]),
        ("reserved byte", 3, &[1]),
        ("chunks per region", 4, &[0, 8]),
        ("pack size above the limit", 16, &[1, 0, 0, 0x40]),
        ("reserved field", 20, &[1]),
    ];
    for (name, offset, value) in rows {
        let file = resealed(&config().encode(), |bytes| {
            bytes[BODY + offset..][..value.len()].copy_from_slice(value);
        });
        let result = Config::parse(&file);
        assert!(
            matches!(result, Err(FormatError::Corrupt { .. })),
            "{name}: {result:?}"
        );
    }
}

#[test]
fn config_section_of_another_length_is_corrupt() {
    for len in [0, 16, 32] {
        let file = resealed(&config().encode(), |bytes| {
            bytes[HEADER_LEN + 8] = len;
            bytes.resize(BODY + usize::from(len), 0);
        });
        assert!(
            matches!(Config::parse(&file), Err(FormatError::Corrupt { .. })),
            "{len}"
        );
    }
}

#[test]
fn reserved_choices_are_unsupported() {
    for (field, offset) in [("chunking", 0), ("id kind", 2)] {
        let file = resealed(&config().encode(), |bytes| bytes[BODY + offset] = 2);
        let what = Feature::ReservedValue { field, value: 2 };
        assert_eq!(Config::parse(&file), Err(FormatError::Unsupported { what }));
    }
}

#[test]
fn missing_section_and_differing_ids_are_corrupt() {
    let file = config().encode();
    let no_section = resealed(&file, |bytes| bytes.truncate(HEADER_LEN));
    let other_object = resealed(&file, |bytes| bytes[32] ^= 1);
    for file in [no_section, other_object] {
        assert!(matches!(
            Config::parse(&file),
            Err(FormatError::Corrupt { .. })
        ));
    }
}

#[test]
fn unknown_critical_section_is_rejected_and_optional_one_skipped() {
    let file = config().encode();
    let what = Feature::Section(7000);
    assert_eq!(
        Config::parse(&append_section(&file, true)),
        Err(FormatError::Unsupported { what })
    );
    assert_eq!(Config::parse(&append_section(&file, false)), Ok(config()));
}

#[test]
fn file_size_limit_is_inclusive() {
    let spec = SectionSpec {
        tag: 7000,
        critical: false,
        repeatable: false,
    };
    for (len, accepted) in [(MAX_CONFIG_LEN, true), (MAX_CONFIG_LEN + 8, false)] {
        let file = resealed(&config().encode(), |bytes| {
            let body = vec![0; len - TRAILER_LEN - bytes.len() - 16];
            section::write_section(bytes, &spec, &body);
        });
        assert_eq!(file.len(), len);
        assert_eq!(Config::parse(&file).is_ok(), accepted, "{len}");
    }
}

proptest! {
    #[test]
    fn config_round_trips(
        id: [u8; 16],
        log2 in 16u32..=22,
        created: u64,
        pack_size in 0..=MAX_PACK_SIZE,
        minor: u16,
        flags: u32,
    ) {
        let id = ObjectId::from_bytes(id);
        let chunk_size = ChunkSize::new(1 << log2).unwrap();
        let mut config = Config::new(id, chunk_size, created, pack_size).unwrap();
        config.header.minor_version = minor;
        config.header.compatible_flags = flags;

        let file = config.encode();
        let parsed = Config::parse(&file).unwrap();

        prop_assert_eq!(&parsed, &config);
        prop_assert_eq!(parsed.encode(), file);
    }
}
