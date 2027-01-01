//! Manifests and region maps through the public API (FR-03, FR-18, FR-19, FR-20).

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use skugga_format::blob::BlobId;
use skugga_format::config::ChunkSize;
use skugga_format::header::{ObjectId, TRAILER_LEN, seal};
use skugga_format::manifest::{
    BackupInfo, Consistency, Disk, Encryption, ExtentRole, FailedWriter, FailedWriters, FileSystem,
    Manifest, ManifestContent, OmitReason, OmittedRange, OmittedRanges, PartitionStyle, RawExtent,
    SourceKind, Statistics, Stream, StreamContent, UnreadableRange, UnreadableRanges,
};
use skugga_format::region_map::{AllocationUnit, Chunk, RegionMap, RegionShape};
use skugga_format::section::{SectionSpec, write_section};
use skugga_format::{Feature, FormatError};

#[path = "support/gpt_builder.rs"]
mod gpt_builder;

gpt_builder::define_with_tables!();

const REPOSITORY: ObjectId = ObjectId::from_bytes([0x11; 16]);
const BACKUP: ObjectId = ObjectId::from_bytes([0x22; 16]);
const SECTOR: u64 = 512;
const CHUNK: u64 = 64 << 10;
const REGION: u64 = 1024 * CHUNK;
const UNKNOWN_TAG: u16 = 7000;

fn chunk_size() -> ChunkSize {
    ChunkSize::new(64 << 10).unwrap()
}

fn unit(bytes: u32) -> AllocationUnit {
    AllocationUnit::new(bytes).unwrap()
}

/// A stream of `sectors` sectors with the number of maps its length requires.
fn stream(index: u32, first_lba: u64, sectors: u64) -> Stream {
    let len = sectors * SECTOR;
    Stream {
        index,
        partition_number: index + 1,
        type_guid: [3; 16],
        partition_guid: [4; 16],
        attributes: 1 << 63,
        first_lba,
        len,
        allocation_unit: unit(4096),
        content: StreamContent::UsedUnits,
        consistency: Consistency::Vss,
        encryption: Encryption::None,
        file_system: FileSystem::Ntfs,
        name: [b'n'; 72],
        volume_serial: 0x0123_4567_89ab_cdef,
        map_ids: (0..len.div_ceil(REGION))
            .map(|_| BlobId::from_bytes([index as u8; 32]))
            .collect(),
    }
}

/// Room behind the last partition for the backup table.
const TABLE_ROOM: u64 = 64;

/// A disk holding `streams`, without optional sections.
fn content(streams: Vec<Stream>) -> ManifestContent {
    let end = streams.iter().map(|s| s.first_lba + s.len / SECTOR).max();
    let mut content = ManifestContent {
        info: BackupInfo {
            created: 1_800_000_000,
            source: SourceKind::Disk,
            tool_version: "0.1.0".into(),
            host: "host".into(),
            label: String::new(),
        },
        disk: Disk {
            logical_sector_size: 512,
            physical_sector_size: 4096,
            total_sectors: end.unwrap_or(0) + TABLE_ROOM,
            partition_style: PartitionStyle::Gpt,
            guid: [5; 16],
            partition_count: streams.len() as u32,
        },
        raw_extents: vec![],
        streams,
        omitted: vec![],
        statistics: None,
        failed_writers: None,
        unreadable: vec![],
    };
    with_tables(&mut content, 0);
    content
}

fn manifest() -> Manifest {
    let content = content(vec![stream(0, 34, 2048), stream(1, 4096, 300_000)]);
    Manifest::new(REPOSITORY, BACKUP, content, chunk_size()).unwrap()
}

fn parse(file: &[u8]) -> Result<Manifest, FormatError> {
    Manifest::parse(file, REPOSITORY, BACKUP, chunk_size())
}

fn with_unknown_section(critical: bool) -> Vec<u8> {
    let mut file = manifest().encode();
    file.truncate(file.len() - TRAILER_LEN);
    let spec = SectionSpec {
        tag: UNKNOWN_TAG,
        critical,
        repeatable: false,
    };
    write_section(&mut file, &spec, b"from a newer version");
    seal(&mut file);
    file
}

fn assert_corrupt<T: std::fmt::Debug>(name: &str, result: Result<T, FormatError>) {
    assert!(
        matches!(result, Err(FormatError::Corrupt { .. })),
        "{name}: {result:?}"
    );
}

#[test]
fn rejects_non_canonical_region_map() {
    // Three chunks of 16 units each; the last unit of the last chunk is missing.
    let shape = RegionShape::new(chunk_size(), unit(4096), 3 * CHUNK - 4096).unwrap();
    let chunks = vec![
        Chunk::Unused,
        Chunk::Data(BlobId::from_bytes([7; 32])),
        Chunk::Zero,
    ];
    let map = RegionMap::new(&shape, chunks, vec![0, 0, 1, 0, 0, 0x40]).unwrap();
    let valid = map.encode();
    assert_eq!(RegionMap::parse(&valid, &shape), Ok(map));

    // Kinds start at 16, ids at 24, the bitmap at 120.
    for (name, position, value) in [
        ("unused chunk with an id", 24, 1),
        ("zero chunk with an id", 24 + 95, 1),
        ("data chunk with no used units", 122, 0),
        ("zero chunk with no used units", 125, 0),
        ("unused chunk with a used unit", 121, 0x80),
        ("bit after the last unit", 125, 0xc0),
        ("padding after the bitmap", 126, 1),
        ("padding after the kinds", 19, 1),
    ] {
        let mut bytes = valid.clone();
        bytes[position] = value;
        assert_corrupt(name, RegionMap::parse(&bytes, &shape));
    }
}

#[test]
fn unknown_critical_section_is_rejected() {
    let what = Feature::Section(UNKNOWN_TAG);
    assert_eq!(
        parse(&with_unknown_section(true)),
        Err(FormatError::Unsupported { what })
    );
}

#[test]
fn unknown_optional_section_is_skipped() {
    assert_eq!(parse(&with_unknown_section(false)), Ok(manifest()));
}

#[test]
fn manifest_header_is_checked() {
    let file = manifest().encode();
    let changed = |position: usize, value: u8| {
        let mut file = file[..file.len() - TRAILER_LEN].to_vec();
        file[position] = value;
        seal(&mut file);
        file
    };
    let what = Feature::MajorVersion(2);
    assert_eq!(
        parse(&changed(8, 2)),
        Err(FormatError::Unsupported { what })
    );
    let what = Feature::IncompatibleFlags(4);
    assert_eq!(
        parse(&changed(52, 4)),
        Err(FormatError::Unsupported { what })
    );
    assert_corrupt("other file kind", parse(&changed(4, b'X')));
    assert_corrupt("other repository", parse(&changed(16, 0)));
    assert_corrupt("other backup", parse(&changed(32, 0)));

    let newer = changed(10, 1);
    assert_eq!(
        parse(&newer).unwrap().encode(),
        newer,
        "newer minor version"
    );
    let flagged = changed(56, 1);
    assert_eq!(
        parse(&flagged).unwrap().encode(),
        flagged,
        "compatible flag"
    );
}

prop_compose! {
    /// Streams in disk order with gaps between them, some not stored. A partition cannot be empty.
    fn streams()(
        sizes in vec((0u64..100, 1u64..400_000, any::<bool>(), any::<[u8; 32]>()), 1..6),
    ) -> Vec<Stream> {
        // Behind the primary table.
        let mut next = 64;
        let place = |(index, (gap, sectors, stored, id)): (usize, (u64, u64, bool, [u8; 32]))| {
            let mut stream = stream(index as u32 * 3, next + gap, sectors);
            next += gap + sectors;
            stream.map_ids.fill(BlobId::from_bytes(id));
            if !stored {
                stream.content = StreamContent::NotStored;
                stream.consistency = Consistency::NotApplicable;
                stream.encryption = Encryption::Unknown;
                stream.file_system = FileSystem::Unknown;
                stream.volume_serial = 0;
                stream.map_ids.clear();
            }
            stream
        };
        sizes.into_iter().enumerate().map(place).collect()
    }
}

prop_compose! {
    fn contents()(
        streams in streams(),
        is_image: bool,
        created: u64,
        strings in ("\\PC{0,20}", "\\PC{0,20}", "\\PC{0,20}"),
        statistics in proptest::option::of(any::<[u64; 4]>()),
        reasons in vec(select(vec![OmitReason::PageFile, OmitReason::ShadowStorage]), 0..4),
        failed in vec((any::<[u8; 16]>(), "\\PC{0,20}", 1u32..), 0..70),
        has_unreadable: bool,
    ) -> ManifestContent {
        let mut content = content(streams);
        if is_image {
            content.info.source = SourceKind::ImageFile;
            let stored = content.streams.iter_mut().filter(|it| it.content != StreamContent::NotStored);
            stored.for_each(|stream| stream.consistency = Consistency::UnchangedFile);
        } else {
            let writer = |(class_id, name, code)| FailedWriter { class_id, name, code };
            content.failed_writers = FailedWriters::new(failed.into_iter().map(writer).collect());
        }
        content.info.created = created;
        (content.info.tool_version, content.info.host, content.info.label) = strings;
        content.statistics = statistics.map(|[used, new_raw, new_stored, duration_ms]| {
            Statistics { used, new_raw, new_stored, duration_ms }
        });
        let last = content.streams.last().unwrap();
        if last.content != StreamContent::NotStored {
            // The first units, one for each reason as far as there are enough.
            let ranges = (0..last.len)
                .step_by(4096)
                .zip(reasons)
                .map(|(offset, reason)| OmittedRange { offset, len: 4096.min(last.len - offset), reason })
                .collect();
            content.omitted = vec![OmittedRanges { stream_index: last.index, ranges }];
        }
        // The first and the last sector of a stream that has room for a gap between them.
        if has_unreadable && last.content != StreamContent::NotStored && last.len > 2 * SECTOR {
            let ranges = [0, last.len - SECTOR].map(|offset| UnreadableRange { offset, len: SECTOR });
            content.unreadable = vec![UnreadableRanges {
                stream_index: last.index,
                ranges: ranges.to_vec(),
            }];
        }
        content
    }
}

prop_compose! {
    /// A region of random size with random used units, and the map a writer would create for it.
    fn maps()(
        chunk_log2 in 16u32..=18,
        unit_log2 in 9u32..=21,
        chunks in 1u64..40,
        missing in 0u64..CHUNK,
        seed in vec(any::<u8>(), 64),
        density in 0u8..=255,
    ) -> (RegionShape, RegionMap) {
        let chunk_size = ChunkSize::new(1 << chunk_log2).unwrap();
        let len = (chunks << chunk_log2) - missing;
        let unit_len = 1u64 << unit_log2;
        let shape = RegionShape::new(chunk_size, unit(1 << unit_log2), len).unwrap();
        // Runs of 64 units share a random byte, so that whole chunks are unused too.
        let is_used = |unit: u64| seed[(unit / 64 % 64) as usize] < density;

        let units = len.div_ceil(unit_len);
        let mut used = vec![0; units.div_ceil(8) as usize];
        for unit in (0..units).filter(|&unit| is_used(unit)) {
            used[(unit / 8) as usize] |= 1 << (unit % 8);
        }
        let chunk = |index: u64| {
            let start = index << chunk_log2;
            let end = ((index + 1) << chunk_log2).min(len);
            if !(start / unit_len..end.div_ceil(unit_len)).any(is_used) {
                Chunk::Unused
            } else if index.is_multiple_of(3) {
                Chunk::Zero
            } else {
                Chunk::Data(BlobId::from_bytes([index as u8; 32]))
            }
        };
        let map = RegionMap::new(&shape, (0..chunks).map(chunk).collect(), used).unwrap();
        (shape, map)
    }
}

proptest! {
    #[test]
    fn manifest_round_trips(content in contents()) {
        let manifest = Manifest::new(REPOSITORY, BACKUP, content, chunk_size()).unwrap();
        let file = manifest.encode();
        let parsed = parse(&file).unwrap();
        prop_assert_eq!(&parsed, &manifest);
        prop_assert_eq!(parsed.encode(), file);
    }

    #[test]
    fn region_map_round_trips((shape, map) in maps()) {
        let bytes = map.encode();
        let parsed = RegionMap::parse(&bytes, &shape).unwrap();
        prop_assert_eq!(&parsed, &map);
        prop_assert_eq!(parsed.encode(), bytes);
    }

    #[test]
    fn changed_manifest_never_panics(
        content in contents(),
        changes in vec((any::<prop::sample::Index>(), any::<u8>()), 1..4),
    ) {
        let manifest = Manifest::new(REPOSITORY, BACKUP, content, chunk_size()).unwrap();
        let mut file = manifest.encode();
        file.truncate(file.len() - TRAILER_LEN);
        for (position, value) in changes {
            let position = position.index(file.len());
            file[position] = value;
        }
        seal(&mut file);
        if let Ok(parsed) = parse(&file) {
            // An optional section may have become an unknown one, which is dropped.
            prop_assert_eq!(parse(&parsed.encode()), Ok(parsed));
        }
    }

    #[test]
    fn changed_region_map_is_refused_or_canonical(
        (shape, map) in maps(),
        position: prop::sample::Index,
        value: u8,
    ) {
        let mut bytes = map.encode();
        let position = position.index(bytes.len());
        bytes[position] = value;
        if let Ok(parsed) = RegionMap::parse(&bytes, &shape) {
            prop_assert_eq!(parsed.encode(), bytes);
        }
    }

    #[test]
    fn arbitrary_map_bytes_never_panic((shape, _) in maps(), bytes in vec(any::<u8>(), 0..300)) {
        assert_corrupt("random bytes", RegionMap::parse(&bytes, &shape));
    }
}
