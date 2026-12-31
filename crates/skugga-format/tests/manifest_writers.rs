//! The manifest section for writers that failed during the snapshot (format-freeze FR-02, BR-04).

use skugga_format::FormatError;
use skugga_format::blob::BlobId;
use skugga_format::config::ChunkSize;
use skugga_format::header::{HEADER_LEN, ObjectId, TRAILER_LEN, seal};
use skugga_format::manifest::{
    BackupInfo, Consistency, Disk, Encryption, ExtentRole, FailedWriter, FailedWriters, FileSystem,
    Manifest, ManifestContent, PartitionStyle, RawExtent, SourceKind, Statistics, Stream,
    StreamContent, UnreadableRange, UnreadableRanges,
};
use skugga_format::region_map::AllocationUnit;
use skugga_format::section::{Section, SectionSpec, parse_sections, write_section};

#[path = "support/gpt_builder.rs"]
mod gpt_builder;

gpt_builder::define_with_tables!();

const REPOSITORY: ObjectId = ObjectId::from_bytes([0x11; 16]);
const BACKUP: ObjectId = ObjectId::from_bytes([0x22; 16]);
const CHUNK: ChunkSize = ChunkSize::DEFAULT;
const SPEC: SectionSpec = spec(7, false);

const fn spec(tag: u16, critical: bool) -> SectionSpec {
    SectionSpec {
        tag,
        critical,
        repeatable: true,
    }
}

/// Of 16 sectors.
fn stream(source: SourceKind) -> Stream {
    let consistency = match source {
        SourceKind::Disk | SourceKind::Volume => Consistency::Vss,
        SourceKind::ImageFile => Consistency::UnchangedFile,
    };
    Stream {
        index: 0,
        partition_number: u32::from(source != SourceKind::Volume),
        type_guid: [3; 16],
        partition_guid: [4; 16],
        attributes: 0,
        first_lba: 64,
        len: 16 * 512,
        allocation_unit: AllocationUnit::new(4096).unwrap(),
        content: StreamContent::UsedUnits,
        consistency,
        encryption: Encryption::None,
        file_system: FileSystem::Ntfs,
        name: [0; 72],
        volume_serial: 0,
        map_ids: vec![BlobId::from_bytes([4; 32])],
    }
}

/// One partition on a disk of its own, or a volume.
fn content(source: SourceKind) -> ManifestContent {
    let is_volume = source == SourceKind::Volume;
    let mut content = ManifestContent {
        info: BackupInfo {
            created: 0,
            source,
            tool_version: String::new(),
            host: String::new(),
            label: String::new(),
        },
        disk: Disk {
            logical_sector_size: 512,
            physical_sector_size: 512,
            total_sectors: 256,
            partition_style: match is_volume {
                true => PartitionStyle::None,
                false => PartitionStyle::Gpt,
            },
            guid: [5; 16],
            partition_count: 1,
        },
        raw_extents: vec![],
        streams: vec![stream(source)],
        omitted: vec![],
        statistics: Some(Statistics {
            used: 1,
            new_raw: 2,
            new_stored: 3,
            duration_ms: 4,
        }),
        failed_writers: None,
        unreadable: vec![],
    };
    if !is_volume {
        with_tables(&mut content, 0);
    }
    content
}

fn build(source: SourceKind, writers: Option<FailedWriters>) -> Result<Manifest, FormatError> {
    let content = ManifestContent {
        failed_writers: writers,
        ..content(source)
    };
    Manifest::new(REPOSITORY, BACKUP, content, CHUNK)
}

fn parse(file: &[u8]) -> Result<Manifest, FormatError> {
    Manifest::parse(file, REPOSITORY, BACKUP, CHUNK)
}

/// The file without failed writers, with these sections at its end, whatever they hold.
fn with_sections(source: SourceKind, sections: &[(SectionSpec, &[u8])]) -> Vec<u8> {
    let mut file = build(source, None).unwrap().encode();
    file.truncate(file.len() - TRAILER_LEN);
    for (spec, body) in sections {
        write_section(&mut file, spec, body);
    }
    seal(&mut file);
    file
}

/// The layout as format.md has it, written without the encoder.
fn body(writers: &FailedWriters) -> Vec<u8> {
    let mut body = (writers.recorded.len() as u32).to_le_bytes().to_vec();
    body.extend(writers.total.to_le_bytes());
    for writer in &writers.recorded {
        body.extend(writer.class_id);
        body.extend(writer.code.to_le_bytes());
        body.extend((writer.name.len() as u16).to_le_bytes());
        body.extend([0; 2]);
        body.extend(writer.name.as_bytes());
    }
    body
}

/// The body of a section for one unreadable range of stream 0.
fn unreadable(offset: u64, len: u64) -> Vec<u8> {
    let mut body = vec![0, 0, 0, 0, 1, 0, 0, 0];
    body.extend(offset.to_le_bytes());
    body.extend(len.to_le_bytes());
    body
}

fn writer(class_id: u16, name: &str, code: u32) -> FailedWriter {
    let mut guid = [0; 16];
    guid[..2].copy_from_slice(&class_id.to_be_bytes());
    FailedWriter {
        class_id: guid,
        name: name.into(),
        code,
    }
}

fn list(total: u32, recorded: Vec<FailedWriter>) -> FailedWriters {
    FailedWriters { total, recorded }
}

/// Known tags without the one of failed writers.
fn sections_of_an_older_reader(file: &[u8]) -> Vec<Section<'_>> {
    let specs = [(1, true), (2, true), (3, true), (4, true), (6, false)];
    let specs = specs.map(|(tag, critical)| spec(tag, critical));
    let payload = &file[HEADER_LEN..file.len() - TRAILER_LEN];
    parse_sections(payload, &specs, 512).unwrap()
}

/// format-freeze AC-04.
#[test]
fn failed_writers_round_trip_in_manifest() {
    // 2000 bytes, with a character of two bytes across the limit.
    let long = format!("x{}y", "\u{e4}".repeat(999));
    assert_eq!(long.len(), 2000);
    let cut = format!("x{}", "\u{e4}".repeat(511));
    assert_eq!(cut.len(), 1023);
    let without = build(SourceKind::Disk, None).unwrap().encode();

    for (count, entries) in [(0, 0), (1, 1), (64, 64), (65, 64), (300, 64)] {
        let name = |id| if id == 0 { long.as_str() } else { "writer" };
        let failed = (0..count).rev().map(|id| writer(id, name(id), 0x8004_23f4));
        let writers = FailedWriters::new(failed.collect());
        let manifest = build(SourceKind::Disk, writers.clone()).unwrap();
        let file = manifest.encode();
        assert_eq!(parse(&file).as_ref(), Ok(&manifest), "{count}");
        assert_eq!(
            sections_of_an_older_reader(&file),
            sections_of_an_older_reader(&without),
            "{count}"
        );

        let name = |id| if id == 0 { cut.as_str() } else { "writer" };
        let recorded = (0..entries).map(|id| writer(id, name(id), 0x8004_23f4));
        let expected = (count > 0).then(|| list(count.into(), recorded.collect()));
        assert_eq!(writers, expected, "{count}");
        let body = expected.as_ref().map(body);
        let sections: Vec<_> = body.iter().map(|body| (SPEC, &body[..])).collect();
        assert_eq!(file, with_sections(SourceKind::Disk, &sections), "{count}");
    }
}

/// Two of three failed writers would be invalid, so the example has all of its two.
#[test]
fn failed_writers_have_the_committed_bytes() {
    let failed = vec![
        writer(0x0102, "WMI", 0x8004_23f4),
        writer(0x0102, "S\u{e4}", 0x8004_23f3),
    ];
    #[rustfmt::skip]
    let example = [
        7, 0, 0, 0, 0, 0, 0, 0, 62, 0, 0, 0, 0, 0, 0, 0,
        2, 0, 0, 0, 2, 0, 0, 0,
        1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0xf3, 0x23, 4, 0x80, 3, 0, 0, 0, b'S', 0xc3, 0xa4,
        1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0xf4, 0x23, 4, 0x80, 3, 0, 0, 0, b'W', b'M', b'I',
        0, 0,
    ];
    let writers = FailedWriters::new(failed);
    let file = build(SourceKind::Disk, writers).unwrap().encode();
    // Between the statistics and the trailer.
    let end = file.len() - TRAILER_LEN;
    assert_eq!(file[end - example.len()..end], example);
    let without = build(SourceKind::Disk, None).unwrap().encode();
    assert_eq!(without.len(), file.len() - example.len());
}

/// A cut can make names equal, after which the codes decide.
#[test]
fn failed_writers_are_sorted_by_the_names_as_recorded() {
    let start = "x".repeat(1024);
    let failed = vec![
        writer(1, &format!("{start}a"), 9),
        writer(1, &format!("{start}b"), 3),
        writer(0, "z", 5),
        writer(1, &start, 3),
    ];
    let writers = FailedWriters::new(failed);
    let sorted = vec![
        writer(0, "z", 5),
        writer(1, &start, 3),
        writer(1, &start, 3),
        writer(1, &start, 9),
    ];
    assert_eq!(writers, Some(list(4, sorted)));
    build(SourceKind::Disk, writers).unwrap();
}

#[test]
fn limits_of_failed_writers_are_accepted() {
    let many = |count| (0..count).map(|id| writer(id, "", 1)).collect();
    for (name, writers) in [
        ("equal entries", list(2, vec![writer(1, "a", 1); 2])),
        ("empty name", list(1, vec![writer(1, "", u32::MAX)])),
        (
            "longest name",
            list(1, vec![writer(1, &"x".repeat(1024), 1)]),
        ),
        ("63 of 63", list(63, many(63))),
        ("64 of 64", list(64, many(64))),
        ("64 of 65", list(65, many(64))),
        ("64 of the most", list(u32::MAX, many(64))),
        // The class id comes before the name, and that before the code.
        (
            "order",
            list(
                3,
                vec![writer(1, "b", 9), writer(1, "c", 1), writer(2, "a", 1)],
            ),
        ),
    ] {
        let manifest = build(SourceKind::Disk, Some(writers.clone())).unwrap();
        let file = with_sections(SourceKind::Disk, &[(SPEC, &body(&writers))]);
        assert_eq!(manifest.encode(), file, "{name}");
        assert_eq!(parse(&file), Ok(manifest), "{name}");
    }
}

/// Failed writers that break one rule each, and the error of that rule.
fn invalid_writers() -> Vec<(SourceKind, FailedWriters, &'static str)> {
    let one = || writer(1, "a", 1);
    let many = |count| (0..count).map(|id| writer(id, "", 1)).collect();
    let source = "failed writers belong to a source that is no disk";
    let total = "number of failed writers does not match their list";
    let order = "failed writers are not in ascending order";
    let disk = |writers, detail| (SourceKind::Disk, writers, detail);
    vec![
        (SourceKind::ImageFile, list(1, vec![one()]), source),
        (SourceKind::Volume, list(1, vec![one()]), source),
        disk(list(0, vec![]), "list of failed writers is empty"),
        disk(list(1, vec![]), "list of failed writers is empty"),
        disk(list(65, many(65)), "more than 64 failed writers are listed"),
        disk(list(0, vec![one()]), total),
        disk(list(1, vec![one(), one()]), total),
        disk(list(3, vec![one(), one()]), total),
        disk(list(64, many(63)), total),
        disk(list(63, many(64)), total),
        disk(
            list(1, vec![writer(1, "a", 0)]),
            "failed writer has no failure code",
        ),
        disk(
            list(1, vec![writer(1, &"x".repeat(1025), 1)]),
            "name of a failed writer is longer than 1 KiB",
        ),
        disk(list(2, vec![writer(2, "a", 1), writer(1, "a", 1)]), order),
        disk(list(2, vec![writer(1, "b", 1), writer(1, "a", 1)]), order),
        disk(list(2, vec![writer(1, "a", 2), writer(1, "a", 1)]), order),
    ]
}

/// format-freeze AC-01, for BR-04.
#[test]
fn rejects_invalid_failed_writers() {
    for (source, writers, detail) in invalid_writers() {
        let case = format!("{source:?}, {writers:?}");
        let parsed = parse(&with_sections(source, &[(SPEC, &body(&writers))]));
        assert_eq!(parsed, Err(FormatError::Corrupt { detail }), "{case}");
        let built = build(source, Some(writers));
        assert_eq!(
            built,
            Err(FormatError::InvalidArgument { detail }),
            "{case}"
        );
    }
}

/// What typed content cannot express.
#[test]
fn rejects_malformed_sections_of_failed_writers() {
    let valid = body(&list(2, vec![writer(1, "a", 1), writer(1, "b", 1)]));
    let file = |sections: &[(SectionSpec, &[u8])]| with_sections(SourceKind::Disk, sections);
    assert!(parse(&file(&[(SPEC, &valid)])).is_ok());

    let changed = |position: usize, value: u8| {
        let mut body = valid.clone();
        body[position] = value;
        file(&[(SPEC, &body)])
    };
    let mut longer = valid.clone();
    longer.push(0);
    let range = unreadable(0, 512);
    let after_unreadable = file(&[(spec(8, true), &range), (SPEC, &valid)]);

    assert!(parse(&file(&[(SPEC, &valid), (spec(8, true), &range)])).is_ok());

    for (name, file) in [
        ("count too high", changed(0, 3)),
        ("count too low", changed(0, 1)),
        ("count near 2^32", changed(3, 0xff)),
        ("name length too high", changed(8 + 20, 2)),
        ("name length too low", changed(8 + 20, 0)),
        ("last name length too high", changed(8 + 25 + 20, 2)),
        ("last name length too low", changed(8 + 25 + 20, 0)),
        ("reserved field", changed(8 + 22, 1)),
        ("reserved field, high byte", changed(8 + 23, 1)),
        ("invalid UTF-8", changed(8 + 24, 0xff)),
        ("longer body", file(&[(SPEC, &longer)])),
        ("shorter body", file(&[(SPEC, &valid[..valid.len() - 1])])),
        ("only the counts", file(&[(SPEC, &valid[..8])])),
        ("empty body", file(&[(SPEC, &[])])),
        ("critical", file(&[(spec(7, true), &valid)])),
        ("twice", file(&[(SPEC, &valid), (SPEC, &valid)])),
        ("after the unreadable ranges", after_unreadable),
    ] {
        let parsed = parse(&file);
        let is_corrupt = matches!(parsed, Err(FormatError::Corrupt { .. }));
        assert!(is_corrupt, "{name}: {parsed:?}");
    }
}

/// format-freeze BR-06: tag 7 follows the statistics, and tag 8 follows tag 7.
#[test]
fn failed_writers_come_before_unreadable_ranges() {
    let writers = list(1, vec![writer(1, "a", 1)]);
    let content = ManifestContent {
        failed_writers: Some(writers.clone()),
        unreadable: vec![UnreadableRanges {
            stream_index: 0,
            ranges: vec![UnreadableRange {
                offset: 512,
                len: 1024,
            }],
        }],
        ..content(SourceKind::Disk)
    };
    let manifest = Manifest::new(REPOSITORY, BACKUP, content, CHUNK).unwrap();
    let range = unreadable(512, 1024);
    let sections: [(SectionSpec, &[u8]); 2] = [(SPEC, &body(&writers)), (spec(8, true), &range)];
    let file = with_sections(SourceKind::Disk, &sections);
    assert_eq!(manifest.encode(), file);
    assert_eq!(parse(&file), Ok(manifest));
}
