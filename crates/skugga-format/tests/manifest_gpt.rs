//! Manifests that contradict their partition tables (disk-layout FR-15, BR-04).

use skugga_format::FormatError;
use skugga_format::blob::BlobId;
use skugga_format::config::ChunkSize;
use skugga_format::header::{FileHeader, FileKind, ObjectId, seal};
use skugga_format::manifest::{
    BackupInfo, Consistency, Disk, Encryption, ExtentRole, FileSystem, Manifest, ManifestContent,
    PartitionStyle, RawExtent, SourceKind, Stream, StreamContent,
};
use skugga_format::region_map::AllocationUnit;
use skugga_format::section::{SectionSpec, write_section};

#[path = "support/gpt_builder.rs"]
mod gpt_builder;

use gpt_builder::{
    ALTERNATE_LBA, ENTRIES_LBA, FIRST_USABLE, LAST_USABLE, OWN_LBA, put, seal_header,
};

gpt_builder::define_with_tables!();

const REPOSITORY: ObjectId = ObjectId::from_bytes([0x11; 16]);
const BACKUP: ObjectId = ObjectId::from_bytes([0x22; 16]);
const SECTORS: u64 = 8192;
const UNIT: u32 = 4096;

const NOT_ONE_OF_EACH: &str = "a GPT disk needs one raw extent of each role";
const WRONG_POSITION: &str = "raw extent does not match its header";
const WRONG_COUNT: &str = "partition count differs from the partition table";
const WRONG_NUMBERS: &str = "partition numbers differ from the partition table";
const ON_TABLE: &str = "a partition overlaps the table";
const SMALL_UNIT: &str = "allocation unit is smaller than the logical sector size";

type Change = fn(&mut ManifestContent);
/// What is wrong, the reason that must be given, and how to get there from [`disk`].
type Row = (&'static str, &'static str, Change);

/// A stream of 1024 sectors.
fn stream(index: u32, partition_number: u32, first_lba: u64, sector_size: u32) -> Stream {
    let id = index as u8;
    Stream {
        index,
        partition_number,
        type_guid: [0x30 + id; 16],
        partition_guid: [0x40 + id; 16],
        attributes: 1 << index,
        first_lba,
        len: 1024 * u64::from(sector_size),
        allocation_unit: AllocationUnit::new(UNIT).unwrap(),
        content: StreamContent::UsedUnits,
        consistency: Consistency::Locked,
        encryption: Encryption::None,
        file_system: FileSystem::Ntfs,
        name: [b'a' + id; 72],
        volume_serial: 7,
        map_ids: vec![BlobId::from_bytes([6; 32])],
    }
}

/// A disk whose entry 2 is unused. Entry 3 comes first on the disk and in the manifest.
fn disk_with(sector_size: u32) -> ManifestContent {
    let mut content = ManifestContent {
        info: BackupInfo {
            created: 1_800_000_000,
            source: SourceKind::Disk,
            tool_version: String::new(),
            host: String::new(),
            label: String::new(),
        },
        disk: Disk {
            logical_sector_size: sector_size,
            physical_sector_size: 4096,
            total_sectors: SECTORS,
            partition_style: PartitionStyle::Gpt,
            guid: [5; 16],
            partition_count: 0,
        },
        raw_extents: vec![],
        streams: vec![
            stream(0, 3, 1024, sector_size),
            stream(1, 1, 4096, sector_size),
        ],
        omitted: vec![],
        statistics: None,
        failed_writers: None,
        unreadable: vec![],
    };
    with_tables(&mut content, 0);
    content
}

fn disk() -> ManifestContent {
    disk_with(512)
}

fn volume() -> ManifestContent {
    let mut content = disk();
    content.info.source = SourceKind::Volume;
    content.disk.partition_style = PartitionStyle::None;
    content.raw_extents.clear();
    for stream in &mut content.streams {
        stream.partition_number = 0;
    }
    content
}

/// Writes the file as a faulty or hostile writer would, without any check.
fn encode(content: &ManifestContent) -> Vec<u8> {
    let header = FileHeader::new(REPOSITORY, BACKUP);
    let mut file = header.encode(FileKind::Manifest).to_vec();
    let mut write = |tag, parts: &[&[u8]]| {
        let spec = SectionSpec {
            tag,
            critical: true,
            repeatable: false,
        };
        write_section(&mut file, &spec, &parts.concat());
    };
    let info = &content.info;
    let source = [info.source as u8];
    write(1, &[&info.created.to_le_bytes(), &source, &[0; 15]]);
    let disk = &content.disk;
    let sizes = [disk.logical_sector_size, disk.physical_sector_size].map(u32::to_le_bytes);
    let sectors = disk.total_sectors.to_le_bytes();
    let style = [disk.partition_style as u8, 0, 0, 0, 0, 0, 0, 0];
    let count = u64::from(disk.partition_count).to_le_bytes();
    write(2, &[&sizes.concat(), &sectors, &style, &disk.guid, &count]);
    for extent in &content.raw_extents {
        let sizes = [extent.bytes.len() as u32, extent.role as u32].map(u32::to_le_bytes);
        let offset = extent.offset.to_le_bytes();
        write(3, &[&offset, &sizes.concat(), &extent.bytes]);
    }
    for stream in &content.streams {
        write(4, &[&stream_body(stream)]);
    }
    seal(&mut file);
    file
}

fn stream_body(stream: &Stream) -> Vec<u8> {
    let codes = [
        stream.content as u8,
        stream.consistency as u8,
        stream.encryption as u8,
        stream.file_system as u8,
    ];
    let ids: Vec<_> = stream.map_ids.iter().map(|id| *id.as_bytes()).collect();
    [
        &[stream.index, stream.partition_number]
            .map(u32::to_le_bytes)
            .concat()[..],
        &stream.type_guid,
        &stream.partition_guid,
        &[stream.attributes, stream.first_lba, stream.len]
            .map(u64::to_le_bytes)
            .concat(),
        &stream.allocation_unit.bytes().to_le_bytes(),
        &codes,
        &stream.name,
        &stream.volume_serial.to_le_bytes(),
        &(ids.len() as u64).to_le_bytes(),
        &ids.concat(),
    ]
    .concat()
}

fn build(content: ManifestContent) -> Result<Manifest, FormatError> {
    Manifest::new(REPOSITORY, BACKUP, content, ChunkSize::DEFAULT)
}

fn parse(file: &[u8]) -> Result<Manifest, FormatError> {
    Manifest::parse(file, REPOSITORY, BACKUP, ChunkSize::DEFAULT)
}

fn assert_refused(rows: &[Row]) {
    for &(name, detail, change) in rows {
        let mut content = disk();
        change(&mut content);
        let read = parse(&encode(&content));
        assert_eq!(read, Err(FormatError::Corrupt { detail }), "{name}");
        let built = build(content);
        let expected = Err(FormatError::InvalidArgument { detail });
        assert_eq!(built, expected, "{name}");
    }
}

/// Changes a field in the primary (0) or backup (1) header of [`disk`] and corrects the checksum.
fn set_in_header(content: &mut ManifestContent, extent: usize, field: usize, value: u64) {
    let bytes = &mut content.raw_extents[extent].bytes;
    let start = [512, bytes.len() - 512][extent];
    let header = &mut bytes[start..start + 512];
    put(header, field, &value.to_le_bytes());
    seal_header(header);
}

fn set_in_headers(content: &mut ManifestContent, field: usize, value: u64) {
    for extent in [0, 1] {
        set_in_header(content, extent, field, value);
    }
}

const EXTENT_ROWS: &[Row] = &[
    ("no extent", NOT_ONE_OF_EACH, |c| c.raw_extents.clear()),
    ("no primary", NOT_ONE_OF_EACH, |c| {
        c.raw_extents.remove(0);
    }),
    ("no backup", NOT_ONE_OF_EACH, |c| c.raw_extents.truncate(1)),
    ("primary twice", NOT_ONE_OF_EACH, |c| {
        c.raw_extents[1] = c.raw_extents[0].clone()
    }),
    ("backup twice", NOT_ONE_OF_EACH, |c| {
        c.raw_extents[0] = c.raw_extents[1].clone()
    }),
    (
        "backup points elsewhere",
        "the backup header does not point to the primary",
        |c| set_in_header(c, 1, ALTERNATE_LBA, 0xDEAD_BEEF),
    ),
    ("third extent", NOT_ONE_OF_EACH, |c| {
        c.raw_extents.push(c.raw_extents[1].clone())
    }),
    ("primary not at offset 0", WRONG_POSITION, |c| {
        c.raw_extents[0].offset = 512
    }),
    ("backup at another offset", WRONG_POSITION, |c| {
        c.raw_extents[1].offset -= 512
    }),
    (
        "volume with an extent",
        "a volume has no raw extents",
        |c| {
            let extents = std::mem::take(&mut c.raw_extents);
            *c = volume();
            c.raw_extents = extents[..1].to_vec();
        },
    ),
];

/// That BR-01 is applied at all. The engine tests cover each of its items.
const TABLE_ROWS: &[Row] = &[
    ("no protective MBR", "there is no protective MBR", |c| {
        c.raw_extents[0].bytes[510] = 0
    }),
    ("primary header", "wrong checksum of the header", |c| {
        c.raw_extents[0].bytes[512 + FIRST_USABLE] ^= 1
    }),
    ("primary entries", "wrong checksum of the entries", |c| {
        c.raw_extents[0].bytes[1024] ^= 1
    }),
    ("backup entries", "wrong checksum of the entries", |c| {
        c.raw_extents[1].bytes[0] ^= 1
    }),
    ("other sector size", "header is cut off", |c| {
        c.disk.logical_sector_size = 4096;
        // Everything stays on the disk and in whole sectors.
        for stream in &mut c.streams {
            stream.first_lba /= 8;
        }
    }),
    // The table of three entries takes one sector, so a header is where the primary's should be.
    ("roles exchanged", "header states another position", |c| {
        c.raw_extents[0].role = ExtentRole::Backup;
        c.raw_extents[1].role = ExtentRole::Primary;
    }),
];

const DISK_ROWS: &[Row] = &[
    (
        "disk GUID",
        "disk GUID differs from the partition table",
        |c| c.disk.guid[15] ^= 1,
    ),
    ("count above", WRONG_COUNT, |c| c.disk.partition_count = 3),
    ("count below", WRONG_COUNT, |c| c.disk.partition_count = 1),
    ("entry without a stream", WRONG_NUMBERS, |c| {
        c.streams.truncate(1)
    }),
    ("stream without an entry", WRONG_NUMBERS, |c| {
        c.streams.push(stream(2, 4, 6000, 512))
    }),
    ("number of an unused entry", WRONG_NUMBERS, |c| {
        c.streams[1].partition_number = 2
    }),
    ("two streams with one number", WRONG_NUMBERS, |c| {
        c.streams[1].partition_number = 3
    }),
];

const FIELD_ROWS: &[Row] = &[
    (
        "type",
        "partition type differs from the partition table",
        |c| c.streams[1].type_guid[15] ^= 1,
    ),
    (
        "GUID",
        "partition GUID differs from the partition table",
        |c| c.streams[1].partition_guid[15] ^= 1,
    ),
    (
        "attributes",
        "partition attributes differ from the partition table",
        |c| c.streams[1].attributes ^= 1 << 63,
    ),
    (
        "name",
        "partition name differs from the partition table",
        |c| c.streams[1].name[71] ^= 1,
    ),
    (
        "first LBA",
        "first LBA differs from the partition table",
        |c| c.streams[1].first_lba += 1,
    ),
    (
        "length",
        "stream length differs from the partition table",
        |c| c.streams[1].len -= 512,
    ),
    (
        "numbers exchanged",
        "partition type differs from the partition table",
        |c| {
            c.streams[0].partition_number = 1;
            c.streams[1].partition_number = 3;
        },
    ),
];

/// The tables agree with the streams, so only the overlap is wrong.
const OVERLAP_ROWS: &[Row] = &[
    ("stream on the primary table", ON_TABLE, |c| {
        c.streams[0].first_lba = 2;
        with_tables(c, 0);
        set_in_headers(c, FIRST_USABLE, 2);
    }),
    ("stream on the backup table", ON_TABLE, |c| {
        c.streams[1].first_lba = SECTORS - 1024;
        with_tables(c, 0);
        set_in_headers(c, LAST_USABLE, SECTORS - 1);
    }),
    // Both headers use the entries in sector 2.
    ("one table on the other", "the tables overlap", |c| {
        c.raw_extents[1].offset = 2 * 512;
        set_in_header(c, 0, ALTERNATE_LBA, 3);
        set_in_header(c, 1, OWN_LBA, 3);
        set_in_header(c, 1, ENTRIES_LBA, 2);
    }),
];

const UNIT_ROWS: &[Row] = &[
    ("unit of a partition", SMALL_UNIT, |c| {
        *c = disk_with(4096);
        c.streams[1].allocation_unit = AllocationUnit::new(2048).unwrap();
    }),
    ("unit of a volume", SMALL_UNIT, |c| {
        *c = volume();
        c.disk.logical_sector_size = 4096;
        c.streams[1].allocation_unit = AllocationUnit::new(2048).unwrap();
    }),
];

#[test]
fn rejects_manifest_that_contradicts_its_gpt() {
    assert_refused(EXTENT_ROWS);
    assert_refused(TABLE_ROWS);
    assert_refused(DISK_ROWS);
    assert_refused(FIELD_ROWS);
    assert_refused(OVERLAP_ROWS);
    assert_refused(UNIT_ROWS);
}

/// The content that the refused rows start from, and what looks similar but is allowed.
#[test]
fn accepts_manifest_that_agrees_with_its_gpt() {
    let rows: [(&str, Change); 6] = [
        ("unchanged", |_| ()),
        ("4096-byte sectors", |c| *c = disk_with(4096)),
        ("unit of one sector", |c| {
            c.streams[0].allocation_unit = AllocationUnit::new(512).unwrap()
        }),
        ("backup table before the end", |c| c.disk.total_sectors += 1),
        ("backup extent first", |c| c.raw_extents.reverse()),
        ("volume", |c| *c = volume()),
    ];
    for (name, change) in rows {
        let mut content = disk();
        change(&mut content);
        let file = encode(&content);
        let built = build(content).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(built.encode(), file, "{name}");
        assert_eq!(parse(&file), Ok(built), "{name}");
    }
}
