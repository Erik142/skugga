//! Which NTFS volumes are believed about their free space (disk-layout BR-02, image-backup BR-01).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;

use backup_run::back_up;
use images::{Image, SECTOR, noise};
use imgtool_engine::report::Warning;
use imgtool_engine::source::MemorySource;
use imgtool_format::manifest::{FileSystem, StreamContent};
use ntfs_partition::NtfsPartition;

const CHUNK: usize = 64 << 10;
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
const RECOVERY: [u8; 16] = *b"\xA4\xBB\x94\xDE\xD1\x06\x40\x4D\xA1\x6A\xBF\xD5\x01\x79\xD6\xAC";
const LINUX_RAID: [u8; 16] = *b"\x0F\x88\x9D\xA1\xFC\x05\x3B\x4D\xA0\x06\x74\x3F\x0F\x84\x91\x1E";
const LDM_DATA: [u8; 16] = *b"\xA0\x60\x9B\xAF\x31\x14\x62\x4F\xBC\x68\x33\x11\x71\x4A\x69\xAD";
const RESERVED: [u8; 16] = *b"\x16\xE3\xC9\xE3\x5C\x0B\xB8\x4D\x81\x7D\xF9\x2D\xF0\x02\x15\xAE";

const VOLUME: NtfsPartition = NtfsPartition {
    sector_size: SECTOR,
    cluster_size: 4096,
    clusters: 1000,
    tail: 0,
    flags: 0,
};

/// Backs up one partition and returns how it was stored, with all warnings.
fn stored(type_guid: [u8; 16], content: Vec<u8>) -> (StreamContent, Vec<u8>, Vec<Warning>) {
    let image = Image::with_types(SECTOR, &[(type_guid, content)]);
    let (report, mut streams) = back_up(&MemorySource::new(image.bytes), CHUNK);
    let stream = streams.remove(0);
    (stream.stream.content, stream.bytes, report.warnings)
}

fn expect_all_sectors(type_guid: [u8; 16], content: &[u8], what: &str) {
    let (kind, bytes, warnings) = stored(type_guid, content.to_vec());
    assert_eq!(kind, StreamContent::AllSectors, "{what}");
    assert!(bytes == content, "{what}");
    assert!(
        matches!(
            warnings[..],
            [Warning::AllSectorsStored { partition: 1, .. }]
        ),
        "{what}: {warnings:?}"
    );
}

#[test]
fn only_windows_partition_types_are_believed() {
    let volume = VOLUME.build(Vec::new(), &[]).bytes;
    for (what, type_guid) in [("raid", LINUX_RAID), ("dynamic disk", LDM_DATA)] {
        expect_all_sectors(type_guid, &volume, what);
    }
    for type_guid in [BASIC_DATA, RECOVERY] {
        let (kind, _, warnings) = stored(type_guid, volume.clone());
        assert_eq!(kind, StreamContent::UsedUnits);
        assert_eq!(warnings, []);
    }
}

#[test]
fn a_member_of_a_volume_set_is_stored_in_full() {
    for (what, at, magic) in [
        ("md", 4096, &b"\xFC\x4E\x2B\xA9"[..]),
        ("lvm, second sector", 512, b"LABELONE"),
        ("lvm, fourth sector", 1536, b"LABELONE"),
    ] {
        let mut volume = VOLUME.build(Vec::new(), &[]).bytes;
        volume[at..at + magic.len()].copy_from_slice(magic);
        expect_all_sectors(BASIC_DATA, &volume, what);
    }
}

#[test]
fn skipped_reserved_partition_with_content_is_a_warning() {
    let mut fat = noise(1, CHUNK);
    fat[82..90].copy_from_slice(b"FAT32   ");
    let volume = VOLUME.build(Vec::new(), &[]).bytes;
    let large = vec![0; (128 << 20) + SECTOR];
    for (what, content) in [("fat", fat), ("ntfs", volume), ("large", large)] {
        let len = content.len() as u64;
        let (kind, _, warnings) = stored(RESERVED, content);
        assert_eq!(kind, StreamContent::NotStored, "{what}");
        let expected = Warning::ReservedSkipped { partition: 1, len };
        assert_eq!(warnings, [expected], "{what}");
    }
}

#[test]
fn usual_reserved_partition_is_skipped_silently() {
    let (kind, _, warnings) = stored(RESERVED, noise(1, CHUNK));
    assert_eq!(kind, StreamContent::NotStored);
    assert_eq!(warnings, []);
}

#[test]
fn unknown_content_of_another_type_has_no_warning() {
    let image = Image::new(&[noise(1, CHUNK)]);
    let (report, streams) = back_up(&MemorySource::new(image.bytes), CHUNK);
    assert_eq!(streams[0].stream.file_system, FileSystem::Unknown);
    assert_eq!(report.warnings, []);
}
