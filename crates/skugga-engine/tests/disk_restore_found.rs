//! What a restore says about a disk before it changes it, and that no disk is overwritten without
//! being asked to (disk-restore FR-07, FR-16).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "support/fake_target_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fake_target_disk;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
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
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_disk;

use std::cell::RefCell;
use std::ops::Range;

use backup_run::{new_repository, run};
use fake_target_disk::{FakeTargetDisk, Fault};
use gpt_builder::{DISK_GUID, ENTRIES_CRC, Entry, GptImage, crc32, name, put, seal_header};
use images::{Image, SECTOR, noise};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use proptest::test_runner::TestRunner;
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::error::TargetOp;
use skugga_engine::progress::Progress;
use skugga_engine::report::RestoreReport;
use skugga_engine::restore::{
    DiskRestore, Found, FoundPartition, MbrPartition, TargetNotice, restore_to_disk,
};
use skugga_engine::source::MemorySource;
use skugga_format::gpt::TableCopy;
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use stored_disk::{CHUNK, MIB, Stored};

/// Of the entries of a partition table.
const ARRAY_LEN: usize = 128 * 128;

/// A disk and what has to be found on it.
struct Case {
    name: &'static str,
    bytes: Vec<u8>,
    found: Found,
    /// What the refusal says after "disk 7 has".
    text: &'static str,
}

const fn damaged(table: TableCopy, detail: &'static str) -> Found {
    Found::DamagedGpt { table, detail }
}

fn changed(bytes: &[u8], change: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    change(&mut bytes);
    bytes
}

/// A disk with a GPT of another GUID. The name of its partition is not safe to print.
fn other_gpt(len: usize, sector_size: usize, has_partition: bool) -> Vec<u8> {
    let entry = Entry {
        type_guid: [1; 16],
        guid: [2; 16],
        first_lba: 64,
        last_lba: 127,
        attributes: 0,
        name: name("old\u{1b}"),
    };
    // The second entry, so that the number is not the position in the list.
    let entries = if has_partition {
        vec![None, Some(entry)]
    } else {
        Vec::new()
    };
    let mut gpt = GptImage::new(sector_size, (len / sector_size) as u64, entries);
    gpt.disk_guid = [9; 16];
    gpt.build()
}

fn valid_gpts(source: &[u8], sector_size: usize) -> [Case; 3] {
    let len = source.len();
    let partition = |number, len: usize, name: &str| FoundPartition {
        number,
        len: len as u64,
        name: name.into(),
    };
    let of_backup = vec![
        partition(1, MIB + 3 * CHUNK + sector_size, "partition 1"),
        partition(2, 768 * 4096 + sector_size, "partition 2"),
    ];
    [
        Case {
            name: "the disk of the backup",
            bytes: source.to_vec(),
            found: Found::Gpt {
                has_guid_of_backup: true,
                partitions: of_backup,
            },
            text: "a GPT with 2 partitions",
        },
        Case {
            name: "another GPT",
            bytes: other_gpt(len, sector_size, true),
            found: Found::Gpt {
                has_guid_of_backup: false,
                partitions: vec![partition(2, 64 * sector_size, "old\u{1b}")],
            },
            text: "a GPT with 1 partition",
        },
        Case {
            name: "a GPT without partitions",
            bytes: other_gpt(len, sector_size, false),
            found: Found::UnsupportedGpt {
                what: "a disk without partitions",
            },
            text: "a GPT that this version does not support (a disk without partitions)",
        },
    ]
}

fn damaged_gpts(len: usize, sector_size: usize) -> [Case; 4] {
    let gpt = other_gpt(len, sector_size, true);
    let header_missing = |name, bytes| Case {
        name,
        bytes,
        found: damaged(TableCopy::Primary, "header is missing"),
        text: "a damaged GPT (primary: header is missing)",
    };
    [
        Case {
            name: "a changed entry",
            bytes: changed(&gpt, |it| it[2 * sector_size] ^= 1),
            found: damaged(TableCopy::Primary, "wrong checksum of the entries"),
            text: "a damaged GPT (primary: wrong checksum of the entries)",
        },
        Case {
            name: "no backup header",
            bytes: changed(&gpt, |it| it[len - sector_size..].fill(0)),
            found: damaged(TableCopy::Backup, "header has no signature"),
            text: "a damaged GPT (backup: header has no signature)",
        },
        header_missing(
            "a protective MBR alone",
            changed(&gpt, |it| it[sector_size..].fill(0)),
        ),
        // As an interrupted restore can leave it.
        header_missing(
            "a backup table alone",
            changed(&gpt, |it| it[..MIB].fill(0)),
        ),
    ]
}

/// The first and the last entry are used, and the size of the last is larger than the disk.
fn mbr_case(len: usize, sector_size: usize) -> Case {
    let mut bytes = vec![0; len];
    put(&mut bytes, 510, &[0x55, 0xAA]);
    let partitions = [(1, 7, 64), (4, 0x0F, u32::MAX)].map(|(number, kind, sectors)| {
        let entry = 446 + 16 * (number as usize - 1);
        bytes[entry + 4] = kind;
        put(&mut bytes, entry + 12, &sectors.to_le_bytes());
        let len = u64::from(sectors) * sector_size as u64;
        MbrPartition { number, kind, len }
    });
    Case {
        name: "an MBR",
        bytes,
        found: Found::Mbr {
            partitions: partitions.into(),
        },
        text: "an MBR with partitions",
    }
}

fn other_cases(len: usize) -> [Case; 5] {
    let no_table = |name, bytes| Case {
        name,
        bytes,
        found: Found::NoTable,
        text: "no partition table, but may still hold data",
    };
    let zeros = vec![0; len];
    let file_system = |name, at: usize, mark: &[u8]| Case {
        name,
        bytes: changed(&zeros, |it| put(it, at, mark)),
        found: Found::FileSystem,
        text: "a file system without a partition table",
    };
    [
        file_system("NTFS in sector 0", 3, b"NTFS    "),
        file_system("ext in sector 2", 1080, b"\x53\xEF"),
        no_table(
            "one sector in the middle",
            changed(&zeros, |it| it[len / 2] = 1),
        ),
        no_table("unknown content", vec![0xFF; len]),
        no_table("only zeros", zeros),
    ]
}

/// Returns the notices too.
fn restore_noticed(
    (repository, backup): (&Repository, &ObjectId),
    disk: &mut FakeTargetDisk,
    overwrite: bool,
    cancel_at_notice: bool,
) -> (Result<RestoreReport, Error>, Vec<TargetNotice>) {
    let cancel = CancelToken::default();
    let notices = RefCell::new(Vec::new());
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &cancel,
    };
    let to = DiskRestore {
        authorise: || Ok(disk),
        overwrite,
        read_back: false,
        notice: &|notice| {
            notices.borrow_mut().push(notice.clone());
            if cancel_at_notice {
                cancel.cancel();
            }
        },
    };
    let result = restore_to_disk(repository, backup, to, &control);
    (result, notices.into_inner())
}

/// Refused without overwriting, described with it, and then overwritten.
fn expect_described(stored: &Stored, sector_size: usize, case: Case) {
    let backup = (&stored.repository, &stored.id);
    let name = format!("{}, sectors of {sector_size}", case.name);
    let mut disk = stored.disk(sector_size);
    disk.bytes.clone_from(&case.bytes);

    let (refused, notices) = restore_noticed(backup, &mut disk, false, false);

    let Err(Error::InvalidArgument { detail }) = &refused else {
        panic!("{name}: {refused:?}");
    };
    let text = case.text;
    let expected = format!("disk 7 has {text}; it is overwritten only if that is requested");
    assert_eq!(*detail, expected, "{name}");
    assert_eq!(notices, [], "{name}");

    let (cancelled, notices) = restore_noticed(backup, &mut disk, true, true);

    assert!(
        matches!(cancelled, Err(Error::Cancelled)),
        "{name}: {cancelled:?}"
    );
    let notice = TargetNotice {
        disk: disk.description.clone(),
        found: case.found,
    };
    assert_eq!(notices, [notice], "{name}");
    // It would be recorded as offline if the notice came later.
    assert_eq!(disk.events, [], "{name}");
    assert!(disk.is_online && disk.bytes == case.bytes, "{name}");

    stored.restore(&mut disk).unwrap();
}

#[test]
fn target_is_described_before_it_is_taken_offline() {
    for sector_size in [SECTOR, 4096] {
        let stored = Stored::new(sector_size);
        let len = stored.source.len();
        let cases = valid_gpts(&stored.source, sector_size)
            .into_iter()
            .chain(damaged_gpts(len, sector_size))
            .chain([mbr_case(len, sector_size)])
            .chain(other_cases(len));
        for case in cases {
            expect_described(&stored, sector_size, case);
        }
    }
}

/// Otherwise the user would not learn what is overwritten.
#[test]
fn disk_that_cannot_be_examined_is_not_changed() {
    let stored = Stored::new(SECTOR);
    for overwrite in [false, true] {
        let mut disk = stored.disk(SECTOR);
        disk.fault.set(Some(Fault::Unreadable));

        let result = stored.restore_with(&mut disk, overwrite, false);

        let op = TargetOp::Examine;
        assert!(
            matches!(&result, Err(Error::Target { op: failed, .. }) if *failed == op),
            "{result:?}"
        );
        assert_eq!(disk.events, []);
        assert!(disk.is_online && disk.is_unchanged());
    }
}

/// The places of both headers and arrays of entries.
fn tables(len: usize) -> [(Range<usize>, Range<usize>); 2] {
    let header = |start: usize| start..start + SECTOR;
    let array = |start: usize| start..start + ARRAY_LEN;
    let last = len - SECTOR;
    [
        (header(SECTOR), array(2 * SECTOR)),
        (header(last), array(last - ARRAY_LEN)),
    ]
}

/// Without this, hardly anything but the checksums would be tried.
fn correct_checksums(disk: &mut [u8]) {
    for (header, array) in tables(disk.len()) {
        let crc = crc32(&disk[array]);
        put(&mut disk[header.clone()], ENTRIES_CRC, &crc.to_le_bytes());
        seal_header(&mut disk[header]);
    }
}

/// What is written over the start or the end of a disk, and where.
type Change = (Index, Vec<u8>);

fn changes() -> impl Strategy<Value = Vec<Change>> {
    let edge = select(vec![0, 1, 2, 128, 0xFFFF, 1 << 31, 1 << 63, u64::MAX]);
    let marks = select(vec![&b"EFI PART"[..], b"NTFS    ", b"\x55\xAA", b"\xEE"]);
    let bytes = prop_oneof![
        vec(any::<u8>(), 1..600),
        edge.prop_map(|value| value.to_le_bytes().to_vec()),
        marks.prop_map(<[u8]>::to_vec),
    ];
    vec((any::<Index>(), bytes), 0..8)
}

#[test]
fn any_content_gives_a_description() {
    let image = Image::new(&[noise(1, CHUNK)]);
    let (_root, repository) = new_repository(CHUNK);
    let source = image.bytes.clone();
    let id = run(&MemorySource::new(image.bytes), &repository)
        .unwrap()
        .backup_id;
    let len = source.len();
    let other = changed(&source, |it| it[SECTOR + DISK_GUID] ^= 1);
    let bases = select(vec![source, other, vec![0; len]]);
    // Both tables, and a bit more.
    let places: Vec<_> = (0..9000).chain(len - 9000..len).collect();

    let strategy = (bases, changes(), any::<bool>());
    let property = |(mut bytes, changes, is_sealed): (Vec<u8>, Vec<Change>, bool)| {
        for (at, change) in changes {
            let start = *at.get(&places);
            let end = len.min(start + change.len());
            bytes[start..end].copy_from_slice(&change[..end - start]);
        }
        if is_sealed {
            correct_checksums(&mut bytes);
        }
        let mut disk = FakeTargetDisk::new(len, SECTOR);
        disk.bytes.clone_from(&bytes);

        let (result, notices) = restore_noticed((&repository, &id), &mut disk, true, true);

        prop_assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
        prop_assert_eq!(notices.len(), 1);
        prop_assert!(!notices[0].found.to_string().is_empty());
        prop_assert!(disk.events.is_empty() && disk.bytes == bytes);
        Ok(())
    };
    TestRunner::default().run(&strategy, property).unwrap();
}
