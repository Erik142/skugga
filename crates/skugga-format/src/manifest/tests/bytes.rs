//! The exact bytes of a manifest, and bytes that break the format.

use super::*;
use crate::Feature;
use crate::header::seal;
use crate::section::write_section;

pub(super) fn section(spec: &SectionSpec, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    write_section(&mut out, spec, body);
    out
}

/// A sealed file with the given sections.
pub(super) fn file(sections: &[Vec<u8>]) -> Vec<u8> {
    let mut file = FileHeader::new(REPOSITORY, BACKUP)
        .encode(FileKind::Manifest)
        .to_vec();
    file.extend(sections.concat());
    seal(&mut file);
    file
}

/// The sections of [`content`], one after the other.
pub(super) fn sections() -> [Vec<u8>; 8] {
    let content = content();
    // The offsets in the rows below rely on it.
    assert_eq!(content.raw_extents[0].bytes.len(), 0x600);
    [
        section(&INFO, &encode::info(&content.info)),
        section(&DISK, &encode::disk(&content.disk)),
        section(&RAW_EXTENT, &encode::raw_extent(&content.raw_extents[0])),
        section(&RAW_EXTENT, &encode::raw_extent(&content.raw_extents[1])),
        section(&STREAM, &encode::stream(&content.streams[0])),
        section(&STREAM, &encode::stream(&content.streams[1])),
        section(&OMITTED, &encode::omitted(&content.omitted[0])),
        section(
            &STATISTICS,
            &encode::statistics(&content.statistics.unwrap()),
        ),
    ]
}

#[test]
fn sections_have_the_specified_layout() {
    let content = content();
    let mut info = vec![2, 1, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
    info.extend_from_slice(&[1, 0, 2, 0, 3, 0, 0, 0]);
    info.extend_from_slice(b"1holab");
    assert_eq!(encode::info(&content.info), info);

    let mut disk = vec![0, 2, 0, 0, 0, 0x10, 0, 0, 0, 0, 0x20, 0, 0, 0, 0, 0];
    disk.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0]);
    disk.extend_from_slice(&[0x21; 16]);
    disk.extend_from_slice(&[2, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(encode::disk(&content.disk), disk);

    let extent = [
        0, 2, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 2, 0, 0, 0, 0xee, 0xee, 0xee,
    ];
    let short = RawExtent {
        offset: 512,
        role: ExtentRole::Backup,
        bytes: vec![0xee; 3],
    };
    assert_eq!(encode::raw_extent(&short), extent);

    let mut stream = vec![1, 0, 0, 0, 2, 0, 0, 0];
    stream.extend_from_slice(&[0x31; 16]);
    stream.extend_from_slice(&[0x32; 16]);
    stream.extend_from_slice(&[0x33, 0, 0, 0, 0, 0, 0, 0]);
    stream.extend_from_slice(&[0, 0x10, 0, 0, 0, 0, 0, 0]);
    stream.extend_from_slice(&[0, 0, 0x10, 0x10, 0, 0, 0, 0]);
    stream.extend_from_slice(&[0, 0x10, 0, 0, 2, 2, 255, 2]);
    stream.extend_from_slice(&[0x34; 72]);
    stream.extend_from_slice(&[0x35, 0, 0, 0, 0, 0, 0, 0]);
    stream.extend_from_slice(&[2, 0, 0, 0, 0, 0, 0, 0]);
    stream.extend_from_slice(&[0x36; 64]);
    assert_eq!(encode::stream(&content.streams[1]), stream);

    let mut omitted = vec![1, 0, 0, 0, 1, 0, 0, 0, 0, 0x10, 0, 0, 0, 0, 0, 0];
    omitted.extend_from_slice(&[0, 0x20, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(encode::omitted(&content.omitted[0]), omitted);

    let mut statistics = [0; 32];
    for (index, value) in [1, 2, 3, 4].into_iter().enumerate() {
        statistics[index * 8] = value;
    }
    assert_eq!(encode::statistics(&content.statistics.unwrap()), statistics);

    assert_file_is_its_sections(content);
}

/// Tags and critical flags, in file order.
fn assert_file_is_its_sections(content: ManifestContent) {
    let manifest = new(content).unwrap();
    let tags = [
        [1, 1],
        [2, 1],
        [3, 1],
        [3, 1],
        [4, 1],
        [4, 1],
        [5, 0],
        [6, 0],
    ];
    let sections = sections();
    assert_eq!(sections.each_ref().map(|s| [s[0], s[2]]), tags);
    assert_eq!(manifest.encode(), file(&sections));
    assert_eq!(parse(&manifest.encode()), Ok(manifest));
}

#[test]
fn invalid_section_fields_are_corrupt() {
    // (name, section, offset in its body, value)
    let rows: [(&str, usize, usize, &[u8]); 29] = [
        ("source kind 0", 0, 8, &[0]),
        ("source kind 4", 0, 8, &[4]),
        ("info reserved bytes", 0, 15, &[1]),
        ("info reserved field", 0, 23, &[1]),
        ("strings longer than the section", 0, 20, &[4]),
        ("strings shorter than the section", 0, 20, &[2]),
        ("invalid UTF-8", 0, 24, &[0xff]),
        ("partition style 3", 1, 16, &[3]),
        ("disk reserved bytes", 1, 23, &[1]),
        ("disk reserved field", 1, 47, &[1]),
        ("extent length below", 2, 8, &[0xff, 0x05]),
        ("extent length near 2^32", 2, 8, &[0xff; 4]),
        ("extent role 0", 2, 12, &[0]),
        ("extent role 3", 2, 12, &[3]),
        ("extent role above a byte", 2, 13, &[1]),
        ("allocation unit 3072", 4, 64, &[0, 12]),
        ("allocation unit 256", 4, 64, &[0, 1]),
        ("allocation unit 4 MiB", 4, 64, &[0, 0, 0x40]),
        ("content 0", 4, 68, &[0]),
        ("content 5", 4, 68, &[5]),
        ("consistency 5", 4, 69, &[5]),
        ("encryption 2", 4, 70, &[2]),
        ("file system 3", 4, 71, &[3]),
        ("region count near 2^32", 4, 152, &[0xff; 4]),
        ("stream reserved field", 4, 159, &[1]),
        ("omitted count near 2^32", 6, 4, &[0xff; 4]),
        ("omit reason 0", 6, 24, &[0]),
        ("omit reason 5", 6, 24, &[5]),
        ("omitted reserved field", 6, 31, &[1]),
    ];
    for (name, index, offset, value) in rows {
        let mut sections = sections();
        sections[index][16 + offset..][..value.len()].copy_from_slice(value);
        assert_corrupt(name, parse(&file(&sections)));
    }
}

#[test]
fn reserved_choices_are_unsupported() {
    for (field, index, offset, value) in
        [("partition style", 1, 16, 2), ("stream content", 4, 68, 4)]
    {
        let mut sections = sections();
        sections[index][16 + offset] = value;
        let value = value.into();
        let what = Feature::ReservedValue { field, value };
        assert_eq!(
            parse(&file(&sections)),
            Err(FormatError::Unsupported { what })
        );
    }
}

#[test]
fn sections_of_another_length_are_corrupt() {
    let specs = [
        INFO, DISK, RAW_EXTENT, RAW_EXTENT, STREAM, STREAM, OMITTED, STATISTICS,
    ];
    for (index, spec) in specs.iter().enumerate() {
        let original = sections()[index].clone();
        let len = usize::from(original[8]) + usize::from(original[9]) * 256;
        let mut body = original[16..16 + len].to_vec();
        body.push(0);
        for body in [&body[..], &body[..len - 1], &[]] {
            let mut sections = sections();
            sections[index] = section(spec, body);
            let name = format!("section {index} with {} bytes", body.len());
            assert_corrupt(&name, parse(&file(&sections)));
        }
    }
}

#[test]
fn missing_repeated_and_misplaced_sections_are_corrupt() {
    let all = sections();
    let edited = |edit: fn(&mut Vec<Vec<u8>>)| {
        let mut sections = all.to_vec();
        edit(&mut sections);
        file(&sections)
    };
    for (name, file) in [
        ("no info", edited(|s| drop(s.remove(0)))),
        ("no disk", edited(|s| drop(s.remove(1)))),
        ("info twice", edited(|s| s.insert(1, s[0].clone()))),
        ("disk twice", edited(|s| s.insert(2, s[1].clone()))),
        ("statistics twice", edited(|s| s.push(s[7].clone()))),
        ("disk before info", edited(|s| s.swap(0, 1))),
        ("streams swapped", edited(|s| s.swap(4, 5))),
        ("extent after the streams", edited(|s| s.swap(3, 5))),
        ("critical flag missing", edited(|s| s[4][2] = 0)),
        ("critical flag on statistics", edited(|s| s[7][2] = 1)),
        ("nothing", edited(Vec::clear)),
    ] {
        assert_corrupt(name, parse(&file));
    }
}

#[test]
fn section_count_limit_is_inclusive() {
    let unknown = SectionSpec {
        tag: 7000,
        critical: false,
        repeatable: false,
    };
    let with_total = |total| {
        let mut sections = sections().to_vec();
        sections.resize(total, section(&unknown, b""));
        file(&sections)
    };
    assert_eq!(parse(&with_total(512)), new(content()));
    assert_corrupt("513 sections", parse(&with_total(513)));
}
