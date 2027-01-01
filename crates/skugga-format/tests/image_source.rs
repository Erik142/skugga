//! Manifests of disk image files (disk-layout FR-14).

use skugga_format::FormatError;
use skugga_format::blob::BlobId;
use skugga_format::config::ChunkSize;
use skugga_format::header::{HEADER_LEN, ObjectId, TRAILER_LEN, seal};
use skugga_format::manifest::{
    BackupInfo, Consistency, Disk, Encryption, ExtentRole, FileSystem, Manifest, ManifestContent,
    PartitionStyle, RawExtent, SourceKind, Stream, StreamContent,
};
use skugga_format::region_map::AllocationUnit;

#[path = "support/gpt_builder.rs"]
mod gpt_builder;

gpt_builder::define_with_tables!();

const REPOSITORY: ObjectId = ObjectId::from_bytes([0x11; 16]);
const BACKUP: ObjectId = ObjectId::from_bytes([0x22; 16]);
const SECTOR_SIZE: u32 = 512;
const SECTORS: u64 = 2048;

/// Where the source kind is in the file: the info section comes first.
const SOURCE_KIND: usize = HEADER_LEN + 16 + 8;
/// Where the consistency is, from the end of the file: the only stream, with one map, comes last.
const CONSISTENCY_FROM_END: usize = TRAILER_LEN + 160 + 32 - 69;

fn stream(partition_number: u32, consistency: Consistency) -> Stream {
    Stream {
        index: 0,
        partition_number,
        type_guid: [3; 16],
        partition_guid: [4; 16],
        attributes: 0,
        first_lba: 64,
        len: SECTORS * u64::from(SECTOR_SIZE),
        allocation_unit: AllocationUnit::new(4096).unwrap(),
        content: StreamContent::UsedUnits,
        consistency,
        encryption: Encryption::None,
        file_system: FileSystem::Ntfs,
        name: [b'n'; 72],
        volume_serial: 7,
        map_ids: vec![BlobId::from_bytes([6; 32])],
    }
}

/// A backup with one stream.
fn content(source: SourceKind, consistency: Consistency) -> ManifestContent {
    let is_volume = source == SourceKind::Volume;
    let mut content = ManifestContent {
        info: BackupInfo {
            created: 1_800_000_000,
            source,
            tool_version: "0.1.0".into(),
            host: "host".into(),
            label: "label".into(),
        },
        disk: Disk {
            logical_sector_size: SECTOR_SIZE,
            physical_sector_size: SECTOR_SIZE,
            total_sectors: 2 * SECTORS,
            partition_style: if is_volume {
                PartitionStyle::None
            } else {
                PartitionStyle::Gpt
            },
            guid: [5; 16],
            partition_count: 1,
        },
        raw_extents: vec![],
        streams: vec![stream(u32::from(!is_volume), consistency)],
        omitted: vec![],
        statistics: None,
        failed_writers: None,
        unreadable: vec![],
    };
    if !is_volume {
        with_tables(&mut content, 0);
    }
    content
}

fn new(content: ManifestContent) -> Result<Manifest, FormatError> {
    Manifest::new(REPOSITORY, BACKUP, content, ChunkSize::DEFAULT)
}

fn parse(file: &[u8]) -> Result<Manifest, FormatError> {
    Manifest::parse(file, REPOSITORY, BACKUP, ChunkSize::DEFAULT)
}

/// Changes the consistency code of an encoded manifest and corrects the trailer.
fn with_consistency(mut file: Vec<u8>, code: u8) -> Vec<u8> {
    let position = file.len() - CONSISTENCY_FROM_END;
    file[position] = code;
    file.truncate(file.len() - TRAILER_LEN);
    seal(&mut file);
    file
}

#[test]
fn image_source_round_trips_in_manifest() {
    let content_of_image = content(SourceKind::ImageFile, Consistency::UnchangedFile);
    let file = new(content_of_image.clone()).unwrap().encode();
    assert_eq!(file[SOURCE_KIND], 3);
    assert_eq!(file[file.len() - CONSISTENCY_FROM_END], 4);
    let parsed = parse(&file).unwrap();
    assert_eq!(parsed.content(), &content_of_image);
    assert_eq!(parsed.encode(), file);

    let detail = "consistency does not match the source kind";
    for source in [SourceKind::Disk, SourceKind::Volume] {
        let built = new(content(source, Consistency::UnchangedFile));
        assert_eq!(
            built,
            Err(FormatError::InvalidArgument { detail }),
            "{source:?}"
        );
        let valid = new(content(source, Consistency::Locked)).unwrap().encode();
        let read = parse(&with_consistency(valid, 4));
        assert_eq!(read, Err(FormatError::Corrupt { detail }), "{source:?}");
    }
}
