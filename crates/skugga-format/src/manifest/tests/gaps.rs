//! Rules that format.md did not have before format-freeze BR-01, and those of its BR-04.

use super::bytes::{file, section, sections};
use super::*;

type Change = fn(&mut ManifestContent);

/// The second stream ends in the middle of an allocation unit.
fn with_short_end() -> ManifestContent {
    let mut content = content();
    content.streams[1].len -= 512;
    with_tables(&mut content, 0);
    content
}

fn omit(content: &mut ManifestContent, ranges: &[(u64, u64)]) {
    let range = |&(offset, len)| OmittedRange {
        offset,
        len,
        reason: OmitReason::PageFile,
    };
    content.omitted[0].ranges = ranges.iter().map(range).collect();
}

fn fail(content: &mut ManifestContent, total: u32, recorded: Vec<FailedWriter>) {
    content.failed_writers = Some(FailedWriters { total, recorded });
}

fn writer(class_id: u8, name: &str, code: u32) -> FailedWriter {
    FailedWriter {
        class_id: [class_id; 16],
        name: name.into(),
        code,
    }
}

const PHYSICAL: &str = "physical sector size is no power of two from the logical one to 1 MiB";
const ENCRYPTION: &str = "encryption of a stream that is not stored does not match its type";
const WHOLE_UNITS: &str = "omitted range does not consist of whole allocation units";
const OMITTED_ORDER: &str = "omitted ranges overlap or are not in ascending order";
const WRITER_COUNT: &str = "number of failed writers does not match their list";

const STREAM_ROWS: [(&str, Change, &str); 11] = [
    (
        "no physical size",
        |c| c.disk.physical_sector_size = 0,
        PHYSICAL,
    ),
    (
        "physical size 6144",
        |c| c.disk.physical_sector_size = 6144,
        PHYSICAL,
    ),
    (
        "physical size 256",
        |c| c.disk.physical_sector_size = 256,
        PHYSICAL,
    ),
    (
        "physical size 2 MiB",
        |c| c.disk.physical_sector_size = 2 << 20,
        PHYSICAL,
    ),
    (
        "stored without consistency",
        |c| c.streams[1].consistency = Consistency::NotApplicable,
        "stored stream of a disk has no consistency",
    ),
    (
        "file system of what is not stored",
        |c| {
            leave_out_first(c);
            c.streams[0].file_system = FileSystem::Ntfs;
        },
        "stream that is not stored has a file system",
    ),
    (
        "allocation unit of what is not stored",
        |c| {
            leave_out_first(c);
            c.streams[0].allocation_unit = AllocationUnit::new(512).unwrap();
        },
        "stream that is not stored has an allocation unit other than 4096",
    ),
    (
        "serial number of what is not stored",
        |c| {
            leave_out_first(c);
            c.streams[0].volume_serial = 1;
        },
        "stream that is not stored has a volume serial number",
    ),
    (
        "map of what is not stored",
        |c| {
            leave_out_first(c);
            c.streams[0].map_ids.push(BlobId::from_bytes([1; 32]));
        },
        "stream has the wrong number of regions",
    ),
    (
        "known encryption",
        |c| leave_out(c, [0x31; 16], Encryption::None),
        ENCRYPTION,
    ),
    (
        "unknown encryption of a reserved one",
        |c| leave_out(c, MICROSOFT_RESERVED, Encryption::Unknown),
        ENCRYPTION,
    ),
];

const OMITTED_ROWS: [(&str, Change, &str); 9] = [
    (
        "empty range",
        |c| omit(c, &[(4096, 0)]),
        "omitted range is empty",
    ),
    (
        "range behind the stream",
        |c| omit(c, &[(257 * MIB - 4096, 8192)]),
        "omitted range is outside its stream",
    ),
    (
        "start inside a unit",
        |c| omit(c, &[(512, 4096 - 512)]),
        WHOLE_UNITS,
    ),
    (
        "end inside a unit",
        |c| omit(c, &[(4096, 512)]),
        WHOLE_UNITS,
    ),
    (
        "descending",
        |c| omit(c, &[(8192, 4096), (0, 4096)]),
        OMITTED_ORDER,
    ),
    (
        "overlap",
        |c| omit(c, &[(0, 8192), (4096, 8192)]),
        OMITTED_ORDER,
    ),
    ("twice", |c| omit(c, &[(0, 4096), (0, 4096)]), OMITTED_ORDER),
    (
        "stream of all sectors",
        |c| c.streams[1].content = StreamContent::AllSectors,
        "omitted ranges belong to a stream that is not stored by used units",
    ),
    (
        "stream that is not stored",
        |c| {
            leave_out_first(c);
            c.omitted[0].stream_index = 0;
        },
        "omitted ranges belong to a stream that is not stored by used units",
    ),
];

const WRITER_ROWS: [(&str, Change, &str); 8] = [
    (
        "writers of an image",
        |c| {
            c.info.source = SourceKind::ImageFile;
            let streams = c.streams.iter_mut();
            streams.for_each(|s| s.consistency = Consistency::UnchangedFile);
            fail(c, 1, vec![writer(1, "", 1)]);
        },
        "failed writers belong to a source that is no disk",
    ),
    (
        "no writers",
        |c| fail(c, 1, vec![]),
        "list of failed writers is empty",
    ),
    (
        "65 writers",
        |c| fail(c, 65, vec![writer(1, "", 1); 65]),
        "more than 64 failed writers are listed",
    ),
    (
        "fewer than listed",
        |c| fail(c, 1, vec![writer(1, "", 1); 2]),
        WRITER_COUNT,
    ),
    (
        "more than the 63 listed",
        |c| fail(c, 64, vec![writer(1, "", 1); 63]),
        WRITER_COUNT,
    ),
    (
        "code 0",
        |c| fail(c, 1, vec![writer(1, "", 0)]),
        "failed writer has no failure code",
    ),
    (
        "long name",
        |c| fail(c, 1, vec![writer(1, &"x".repeat(1025), 1)]),
        "name of a failed writer is longer than 1 KiB",
    ),
    (
        "descending writers",
        |c| fail(c, 2, vec![writer(2, "", 1), writer(1, "", 1)]),
        "failed writers are not in ascending order",
    ),
];

/// The valid sections with another byte at this offset in the body of one of them.
fn changed(index: usize, offset: usize, value: u8) -> Vec<Vec<u8>> {
    let mut sections = sections().to_vec();
    sections[index][16 + offset] = value;
    sections
}

/// The valid sections and, at the end, one for a failed writer with a change in its body.
fn with_writer(critical: bool, change: fn(&mut Vec<u8>)) -> Vec<Vec<u8>> {
    let mut body = encode::failed_writers(&FailedWriters {
        total: 1,
        recorded: vec![writer(1, "ab", 1)],
    });
    change(&mut body);
    let spec = SectionSpec {
        critical,
        ..FAILED_WRITERS
    };
    let mut sections = sections().to_vec();
    sections.push(section(&spec, &body));
    sections
}

type Malformed = (&'static str, Vec<Vec<u8>>, &'static str);

/// What typed content cannot express.
fn malformed() -> [Malformed; 9] {
    let source = "unlisted value for SourceKind";
    let style = "unlisted value for PartitionStyle";
    let reserved = "reserved or padding bytes are not zero";
    let longer = "section is longer than its content";
    let flag = "section has the wrong critical flag";
    let order = "section is repeated or out of order";
    // The first writer starts at 8, with the length of its name at 20, a reserved field at 22
    // and the name at 24.
    let reserved_field = with_writer(false, |body| body[8 + 22] = 1);
    let no_text = with_writer(false, |body| body[8 + 24] = 0xff);
    let long_name = with_writer(false, |body| body[8 + 20] = 3);
    let more_bytes = with_writer(false, |body| body.push(0));
    let mut twice = with_writer(false, |_| ());
    twice.push(twice[8].clone());
    let mut early = with_writer(false, |_| ());
    early.swap(7, 8);
    [
        ("source kind 2", changed(0, 8, 2), source),
        ("partition style 0", changed(1, 16, 0), style),
        ("reserved field", reserved_field, reserved),
        ("name is no text", no_text, "text is not UTF-8"),
        ("name beyond the body", long_name, "data ends too early"),
        ("bytes after the last entry", more_bytes, longer),
        ("critical", with_writer(true, |_| ()), flag),
        ("twice", twice, order),
        ("before the statistics", early, order),
    ]
}

/// format-freeze AC-01. Source kind 2 and partition style 0 have no value that could be written.
#[test]
fn rejects_manifests_with_closed_gaps() {
    new(content()).unwrap();
    for &(name, change, detail) in STREAM_ROWS.iter().chain(&OMITTED_ROWS).chain(&WRITER_ROWS) {
        let mut content = content();
        change(&mut content);
        let refused = Err(FormatError::InvalidArgument { detail });
        assert_eq!(new(content.clone()), refused, "{name}");
        let header = FileHeader::new(REPOSITORY, BACKUP);
        let file = Manifest { header, content }.encode();
        assert_eq!(parse(&file), Err(FormatError::Corrupt { detail }), "{name}");
    }
    for (name, sections, detail) in malformed() {
        let parsed = parse(&file(&sections));
        assert_eq!(parsed, Err(FormatError::Corrupt { detail }), "{name}");
    }
}

#[test]
fn limits_of_the_closed_gaps_are_accepted() {
    let rows: [(&str, Change); 8] = [
        ("physical size 512", |c| c.disk.physical_sector_size = 512),
        ("physical size 1 MiB", |c| {
            c.disk.physical_sector_size = 1 << 20
        }),
        ("not stored", leave_out_first),
        ("reserved, not stored", |c| {
            leave_out(c, MICROSOFT_RESERVED, Encryption::None)
        }),
        ("snapshot", |c| c.streams[1].consistency = Consistency::Vss),
        ("read twice", |c| {
            c.streams[1].consistency = Consistency::StableRead
        }),
        ("adjacent ranges", |c| omit(c, &[(0, 4096), (4096, 4096)])),
        ("range to the end", |c| {
            *c = with_short_end();
            omit(c, &[(0, 257 * MIB - 512)]);
        }),
    ];
    for (name, change) in rows {
        let mut content = content();
        change(&mut content);
        let manifest = new(content).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(parse(&manifest.encode()), Ok(manifest), "{name}");
    }
}
