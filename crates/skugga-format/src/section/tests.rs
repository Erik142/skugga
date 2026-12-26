use super::*;

const FIRST: SectionSpec = spec(1, true, false);
const MANY: SectionSpec = spec(2, true, true);
const LAST: SectionSpec = spec(3, false, false);
const KNOWN: [SectionSpec; 3] = [FIRST, MANY, LAST];
const UNKNOWN_OPTIONAL: SectionSpec = spec(900, false, false);
const UNKNOWN_CRITICAL: SectionSpec = spec(901, true, false);

const fn spec(tag: u16, critical: bool, repeatable: bool) -> SectionSpec {
    SectionSpec {
        tag,
        critical,
        repeatable,
    }
}

fn payload(sections: &[(SectionSpec, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (spec, body) in sections {
        write_section(&mut out, spec, body);
    }
    out
}

fn parse(payload: &[u8]) -> Result<Vec<Section<'_>>, FormatError> {
    parse_sections(payload, &KNOWN, 4)
}

#[test]
fn section_has_the_specified_layout() {
    let bytes = payload(&[(FIRST, b"abc")]);
    let mut expected = vec![1, 0, 1, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0];
    expected.extend_from_slice(b"abc\0\0\0\0\0");
    assert_eq!(bytes, expected);
}

#[test]
fn known_sections_are_returned_and_unknown_optional_ones_skipped() {
    let bytes = payload(&[
        (UNKNOWN_OPTIONAL, b"skipped"),
        (FIRST, b"12345678"),
        (MANY, b""),
        (MANY, b"x"),
    ]);
    let sections = parse(&bytes).unwrap();
    let found: Vec<_> = sections.iter().map(|s| (s.tag, s.body)).collect();
    assert_eq!(found, [(1, &b"12345678"[..]), (2, b""), (2, b"x")]);
}

#[test]
fn unknown_critical_section_is_unsupported() {
    let bytes = payload(&[(FIRST, b""), (UNKNOWN_CRITICAL, b"")]);
    let expected = FormatError::Unsupported {
        what: Feature::Section(901),
    };
    assert_eq!(parse(&bytes), Err(expected));
}

#[test]
fn malformed_payloads_are_corrupt() {
    let valid = payload(&[(FIRST, b"abc")]);
    let with_byte = |position: usize, value: u8| {
        let mut bytes = valid.clone();
        bytes[position] = value;
        bytes
    };
    let not_critical = SectionSpec {
        critical: false,
        ..FIRST
    };
    let rows = [
        ("repeated", payload(&[(FIRST, b""), (FIRST, b"")])),
        ("wrong order", payload(&[(MANY, b""), (FIRST, b"")])),
        ("wrong critical flag", payload(&[(not_critical, b"")])),
        ("too many", payload(&[(UNKNOWN_OPTIONAL, &b""[..]); 5])),
        ("reserved flag", with_byte(2, 3)),
        ("reserved field", with_byte(4, 1)),
        ("padding", with_byte(19, 1)),
        ("body longer than the payload", with_byte(8, 9)),
        ("body length near 2^64", with_byte(15, 0xff)),
        ("truncated header", valid[..15].to_vec()),
        ("truncated padding", valid[..23].to_vec()),
    ];
    for (name, bytes) in rows {
        let result = parse(&bytes);
        assert!(
            matches!(result, Err(FormatError::Corrupt { .. })),
            "{name}: {result:?}"
        );
    }
}

/// With an unknown tag, so that no later check refuses the flags.
#[test]
fn reserved_flags_of_an_unknown_section_are_corrupt() {
    for flags in [2, 3] {
        let mut bytes = payload(&[(UNKNOWN_OPTIONAL, b"")]);
        bytes[2] = flags;
        let expected = FormatError::Corrupt {
            detail: "reserved section flag is set",
        };
        assert_eq!(parse(&bytes), Err(expected), "flags {flags}");
    }
}

#[test]
fn section_count_limit_is_inclusive() {
    assert_eq!(
        parse(&payload(&[(UNKNOWN_OPTIONAL, &b""[..]); 4])),
        Ok(vec![])
    );
}
