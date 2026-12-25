//! What the report says beyond the counts (image-backup FR-12, FR-13, BR-01).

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

use std::fs;

use backup_run::{back_up, new_repository, run};
use gpt_builder::{Entry, GptImage, name};
use images::{Image, SECTOR, noise};
use imgtool_engine::probe::Allocation;
use imgtool_engine::report::Warning;
use imgtool_engine::source::MemorySource;
use imgtool_format::gpt::SectorSize;
use imgtool_format::manifest::{Encryption, FileSystem, StreamContent};
use imgtool_repo::storage::{LocalStorage, ObjectKind, Storage};

const CHUNK: usize = 64 << 10;
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
const RESERVED: [u8; 16] = *b"\x16\xE3\xC9\xE3\x5C\x0B\xB8\x4D\x81\x7D\xF9\x2D\xF0\x02\x15\xAE";

/// Two partitions with 3 MiB between them, and nothing else between the tables.
#[test]
fn reports_bytes_outside_partitions() {
    const GAP: u64 = (3 << 20) / SECTOR as u64;
    // The primary table takes 34 sectors, the backup table 33.
    let first = 34..34 + 128;
    let second = first.end + GAP..first.end + GAP + 64;
    let entries = [(RESERVED, &first), ([1; 16], &second)].map(|(type_guid, sectors)| {
        Some(Entry {
            type_guid,
            guid: [sectors.start as u8; 16],
            first_lba: sectors.start,
            last_lba: sectors.end - 1,
            attributes: 0,
            name: name("partition"),
        })
    });
    let image = GptImage::new(SECTOR, second.end + 33, entries.to_vec()).build();

    let (report, _) = back_up(&MemorySource::new(image), CHUNK);

    assert_eq!(report.bytes_outside_partitions, 3 << 20);
}

#[test]
fn ntfs_with_impossible_sizes_is_stored_in_full_with_a_warning() {
    let boot = ntfs_builder::Boot {
        sectors_per_cluster: 3,
        ..ntfs_builder::Boot::DEFAULT
    };
    let mut broken = noise(2, 2 * CHUNK);
    broken[..512].copy_from_slice(&boot.build());
    let parts = [([1; 16], noise(1, CHUNK)), (BASIC_DATA, broken.clone())];
    let image = Image::with_types(SECTOR, &parts);
    let range = image.partitions[1].start as u64..image.partitions[1].end as u64;
    let source = MemorySource::new(image.bytes);
    let allocation = Allocation::read(&source, range, SectorSize::B512).unwrap();
    let Allocation::AllUsed { reason } = allocation else {
        panic!("{allocation:?}");
    };

    let (report, streams) = back_up(&source, CHUNK);

    let stream = &streams[1].stream;
    assert_eq!(stream.content, StreamContent::AllSectors);
    assert_eq!(stream.file_system, FileSystem::Ntfs);
    assert_eq!(stream.encryption, Encryption::None);
    assert_eq!(stream.allocation_unit.bytes(), 4096);
    assert!(streams[1].bytes == broken);
    assert_eq!(streams[0].stream.file_system, FileSystem::Unknown);
    let warning = Warning::AllSectorsStored {
        partition: 2,
        reason,
    };
    assert_eq!(report.warnings, [warning]);
}

#[test]
fn damaged_index_file_is_a_warning() {
    let source = MemorySource::new(Image::new(&[noise(1, CHUNK)]).bytes);
    let (directory, repository) = new_repository(CHUNK);
    run(&source, &repository).unwrap();
    let storage = LocalStorage::new(directory.path());
    let index = storage.list(ObjectKind::Index).unwrap()[0].name;
    let path = directory.path().join(index.to_string());
    let mut bytes = fs::read(&path).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    fs::write(&path, bytes).unwrap();

    let report = run(&source, &repository).unwrap();

    assert_eq!(report.warnings, [Warning::DamagedIndex { file: index }]);
    assert_eq!(repository.backups().unwrap().valid.len(), 2);
}
