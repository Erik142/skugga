//! What a restore to a disk does with partitions that the backup records without content
//! (disk-restore FR-20, BR-02), and what its report says about them.

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "support/excluding_disk.rs"]
mod excluding_disk;
#[path = "support/fake_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fake_disk;
#[path = "support/fake_target_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fake_target_disk;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "support/ntfs_volume.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_volume;
#[path = "support/recorded_disk.rs"]
mod recorded_disk;

use std::cell::RefCell;
use std::io;
use std::ops::Range;
use std::path::Path;

use backup_run::new_repository;
use excluding_disk::Excluding;
use fake_target_disk::{Event, FakeTargetDisk};
use recorded_disk::{Recorded, Step};
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::disk::BitLocker;
use skugga_engine::error::TargetOp;
use skugga_engine::progress::Progress;
use skugga_engine::report::{RestoreReport, UnstoredPartition};
use skugga_engine::restore::{DiskRestore, restore, restore_to_disk};
use skugga_engine::target::{BlockTarget, DiskGeometry};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;
const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
const LEN: u64 = 14 * MIB;

/// The excluded partitions. The first one and the last one reach into the table areas.
fn excluded(sector: u64) -> [Range<u64>; 4] {
    [
        64 * KIB..576 * KIB,
        2 * MIB..6 * MIB,
        6 * MIB..8 * MIB - sector,
        11 * MIB..13 * MIB + 512 * KIB,
    ]
}

/// What FR-20 names of these: both ends of a partition, or all of it.
fn cleared(sector: u64) -> [Range<u64>; 6] {
    [
        64 * KIB..576 * KIB,
        2 * MIB..3 * MIB,
        5 * MIB..6 * MIB,
        6 * MIB..8 * MIB - sector,
        11 * MIB..12 * MIB,
        12 * MIB + 512 * KIB..13 * MIB + 512 * KIB,
    ]
}

/// What lies between the ends of the large partitions.
const MIDDLES: [Range<u64>; 2] = [3 * MIB..5 * MIB, 12 * MIB..12 * MIB + 512 * KIB];

struct Fixture {
    _root: TempDir,
    repository: Repository,
    id: ObjectId,
}

impl Fixture {
    fn new(sector_size: usize, bitlocker: BitLocker) -> Self {
        let (root, repository) = new_repository(CHUNK);
        let source = Excluding {
            sector_size,
            len: LEN,
            excluded: &excluded(sector_size as u64),
            volume_at: 9 * MIB,
            bitlocker,
        };
        let id = source.back_up(&repository);
        Self {
            _root: root,
            repository,
            id,
        }
    }

    fn disk(sector_size: usize) -> FakeTargetDisk {
        FakeTargetDisk::new(LEN as usize, sector_size)
    }

    fn restore(&self, disk: Recorded<'_>, read_back: bool) -> Result<RestoreReport, Error> {
        let control = Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        };
        let to = DiskRestore {
            authorise: || Ok(disk),
            overwrite: true,
            read_back,
            notice: &|_| {},
        };
        restore_to_disk(&self.repository, &self.id, to, &control)
    }
}

fn recorded<'a>(disk: &'a mut FakeTargetDisk, steps: &'a RefCell<Vec<Step>>) -> Recorded<'a> {
    Recorded {
        disk,
        steps,
        spoiled: None,
        cancel_at_read: None,
    }
}

fn overlap(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}

/// Where a write wrote.
fn write_of(event: &Event) -> Option<Range<u64>> {
    match event {
        Event::Write { offset, bytes } => Some(*offset..offset + bytes.len() as u64),
        Event::Offline | Event::Online | Event::Flush => None,
    }
}

#[test]
fn ends_of_partitions_without_content_are_filled_with_zeros() {
    for sector_size in [512, 4096] {
        let case = format!("sectors of {sector_size}");
        let fixture = Fixture::new(sector_size, BitLocker::Off);
        let mut disk = Fixture::disk(sector_size);
        let steps = RefCell::default();

        let report = fixture.restore(recorded(&mut disk, &steps), false).unwrap();

        for end in cleared(sector_size as u64) {
            let found = &disk.bytes[end.start as usize..end.end as usize];
            assert!(found.iter().all(|&byte| byte == 0), "{case}: {end:?}");
        }
        for middle in MIDDLES {
            let found = &disk.bytes[middle.start as usize..middle.end as usize];
            assert!(found.iter().all(|&byte| byte == 0xFF), "{case}: {middle:?}");
            let mut writes = disk.events.iter().filter_map(write_of);
            assert!(
                !writes.any(|it| overlap(&it, &middle)),
                "{case}: {middle:?}"
            );
        }
        expect_cleared_with_the_content(&disk.events, &report, sector_size as u64, &case);
        let numbers = report.unstored.iter().map(|it| it.number);
        assert!(numbers.eq(1..=4), "{case}: {:?}", report.unstored);
        let name = "partition 2".into();
        assert_eq!(report.unstored[1], UnstoredPartition { number: 2, name });
    }
}

/// After the erasure was flushed and before the content is, each end is written once. The report
/// counts all that is written from then on.
#[track_caller]
fn expect_cleared_with_the_content(
    events: &[Event],
    report: &RestoreReport,
    sector: u64,
    case: &str,
) {
    let mut parts = events.split(|event| *event == Event::Flush);
    let (_erasure, content) = (parts.next(), parts.next().unwrap());
    let writes: Vec<_> = content.iter().filter_map(write_of).collect();
    for end in cleared(sector) {
        let covering = writes.iter().filter(|it| overlap(it, &end));
        let len: u64 = covering.map(|it| it.end - it.start).sum();
        assert_eq!(len, end.end - end.start, "{case}: {end:?}");
    }
    let rest = parts.flatten().filter_map(write_of);
    let all = writes.into_iter().chain(rest);
    let written: u64 = all.map(|it| it.end - it.start).sum();
    assert_eq!(report.written_bytes, written, "{case}");
}

#[test]
fn cleared_ends_are_read_back() {
    let fixture = Fixture::new(512, BitLocker::Off);
    let mut disk = Fixture::disk(512);
    let steps = RefCell::default();

    fixture.restore(recorded(&mut disk, &steps), true).unwrap();

    let reads: Vec<_> = steps
        .into_inner()
        .into_iter()
        .skip_while(|step| *step != Step::Offline)
        .filter_map(|step| match step {
            Step::Read(range) => Some(range),
            _ => None,
        })
        .collect();
    for end in cleared(512) {
        let of_end = reads.iter().filter(|read| overlap(read, &end));
        // Each byte once.
        let len: u64 = of_end
            .map(|read| read.end.min(end.end) - read.start.max(end.start))
            .sum();
        assert_eq!(len, end.end - end.start, "{end:?}");
    }
}

#[test]
fn old_content_in_a_cleared_end_is_found_by_reading_back() {
    let fixture = Fixture::new(512, BitLocker::Off);
    for end in [2 * MIB, 5 * MIB] {
        let mut disk = Fixture::disk(512);
        let steps = RefCell::default();
        let spoiled = Recorded {
            spoiled: Some(end + 7),
            ..recorded(&mut disk, &steps)
        };

        let result = fixture.restore(spoiled, true);

        let Err(Error::IncompleteTarget { source }) = result else {
            panic!("{end}: {result:?}");
        };
        assert!(
            matches!(*source, Error::Target { op, .. } if op == TargetOp::ReadBack { offset: end }),
            "{end}: {source:?}"
        );
    }
}

/// Keeps where it is written.
#[derive(Default)]
struct Written(Vec<Range<u64>>);

impl BlockTarget for Written {
    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }

    fn prepare(&mut self, _: DiskGeometry) -> Result<(), Error> {
        Ok(())
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        self.0.push(offset..offset + bytes.len() as u64);
        Ok(())
    }

    fn write_zeros(&mut self, offset: u64, len: u64) -> io::Result<()> {
        self.0.push(offset..offset + len);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A new image file reads as zeros there already.
#[test]
fn image_file_gets_nothing_new() {
    let fixture = Fixture::new(512, BitLocker::Off);
    let mut target = Written::default();
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &CancelToken::default(),
    };

    restore(&fixture.repository, &fixture.id, &mut target, &control).unwrap();

    for partition in excluded(512) {
        // The tables are no part of it.
        let mut writes = target.0.iter();
        assert!(!writes.any(|it| overlap(it, &partition)), "{partition:?}");
    }
}

#[test]
fn report_says_whether_the_backup_holds_a_bitlocker_volume() {
    for (bitlocker, expected) in [(BitLocker::Off, false), (BitLocker::Unlocked, true)] {
        let fixture = Fixture::new(512, bitlocker);
        let mut disk = Fixture::disk(512);
        let steps = RefCell::default();

        let report = fixture.restore(recorded(&mut disk, &steps), false).unwrap();

        assert_eq!(report.bitlocker, expected, "{bitlocker:?}");
    }
}
