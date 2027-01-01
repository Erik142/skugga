//! Reading a restored disk back before its partition tables are written (disk-restore FR-10, FR-11,
//! FR-15).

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
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/layout.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod layout;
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
#[path = "support/recorded_disk.rs"]
mod recorded_disk;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_disk;
#[path = "support/watched.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod watched;

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use fake_target_disk::{FakeTargetDisk, Fault};
use images::SECTOR;
use layout::{Layout, Range64};
use recorded_disk::{Recorded, Step};
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::error::TargetOp;
use skugga_engine::progress::{Phase, Progress};
use skugga_engine::report::RestoreReport;
use skugga_engine::restore::{DiskRestore, restore_to_disk};
use skugga_repo::cancel::CancelToken;
use stored_disk::{CHUNK, MIB, Stored};

/// How one restore with reading back went.
struct Run {
    result: Result<RestoreReport, Error>,
    steps: Vec<Step>,
    progress: Vec<Progress>,
}

#[derive(Default)]
struct Trouble {
    spoiled: Option<u64>,
    cancel_at_read: bool,
}

fn restore(stored: &Stored, disk: &mut FakeTargetDisk, read_back: bool, trouble: Trouble) -> Run {
    let steps = RefCell::new(Vec::new());
    let progress = RefCell::new(Vec::new());
    let cancel = CancelToken::default();
    let control = Control {
        progress: &|event: Progress| progress.borrow_mut().push(event),
        cancel: &cancel,
    };
    let recorded = Recorded {
        disk,
        steps: &steps,
        spoiled: trouble.spoiled,
        cancel_at_read: trouble.cancel_at_read.then(|| cancel.clone()),
    };
    let to = DiskRestore {
        authorise: || Ok(recorded),
        overwrite: true,
        read_back,
        notice: &|_| {},
    };
    let result = restore_to_disk(&stored.repository, &stored.id, to, &control);
    Run {
        result,
        steps: steps.into_inner(),
        progress: progress.into_inner(),
    }
}

/// The steps from taking the disk offline on. What was read before says what is on it.
fn from_offline(steps: &[Step]) -> &[Step] {
    let offline = steps
        .iter()
        .position(|step| *step == Step::Offline)
        .unwrap();
    assert!(
        steps[..offline]
            .iter()
            .all(|step| matches!(step, Step::Read(_))),
        "{steps:?}"
    );
    &steps[offline..]
}

/// Sorted, with adjacent ranges joined. Fails if two overlap.
#[track_caller]
fn joined(mut ranges: Vec<Range<u64>>) -> Vec<Range<u64>> {
    ranges.sort_by_key(|range| range.start);
    let mut joined: Vec<Range<u64>> = Vec::new();
    for range in ranges {
        match joined.last_mut() {
            Some(last) if range.start == last.end => last.end = range.end,
            Some(last) => {
                assert!(range.start > last.end, "{last:?} and {range:?} overlap");
                joined.push(range);
            }
            None => joined.push(range),
        }
    }
    joined
}

/// What is in the first and last MiB and in no partition, as [`images::Image`] lays out a disk:
/// the first partition starts at sector 35, and 3 sectors and the backup table follow the last one.
fn outside_partitions(len: u64, sector: u64) -> [Range<u64>; 2] {
    [0..35 * sector, len - 36 * sector..len]
}

/// The places of the chunks that are written: data and zeros.
fn written_places(layout: &Layout) -> impl Iterator<Item = Range<u64>> {
    let data = layout.data.iter().map(|placed| placed.place);
    let zeros = layout.zeros.iter().map(|(_, place)| *place);
    data.chain(zeros).map(Range64::range)
}

fn zero_write(range: Range<u64>) -> Step {
    Step::Write { range, zeros: true }
}

#[test]
fn operations_have_the_required_order() {
    for sector_size in [SECTOR, 4096] {
        let case = format!("sectors of {sector_size}");
        let stored = Stored::new(sector_size);
        let mut disk = stored.disk(sector_size);
        let (len, sector) = (stored.source.len() as u64, sector_size as u64);
        let mib = MIB as u64;

        let run = restore(&stored, &mut disk, true, Trouble::default());

        assert!(run.result.unwrap().read_back, "{case}");
        let steps = from_offline(&run.steps);
        let start = [
            Step::Offline,
            zero_write(0..2 * sector),
            zero_write(2 * sector..mib),
            zero_write(len - mib..len),
            Step::Flush,
        ];
        assert_eq!(steps[..start.len()], start, "{case}");

        // Content, flush, reading back, backup table, flush, primary table, flush.
        let parts: Vec<_> = steps[start.len()..]
            .split(|step| *step == Step::Flush)
            .collect();
        let [content, read_and_backup, primary, end] = parts[..] else {
            panic!("{case}: {steps:?}");
        };
        let is_write = |step: &Step| matches!(step, Step::Write { .. });
        assert!(content.iter().all(is_write), "{case}");
        let (backup, reads) = read_and_backup.split_last().unwrap();
        let table = sector + 128 * 128;
        assert_eq!(written(backup), len - table..len, "{case}");
        assert_eq!(primary.len(), 1, "{case}");
        assert_eq!(written(&primary[0]), 0..sector + table, "{case}");
        assert_eq!(end, [], "{case}");
        expect_all_read(&stored, sector, reads);
    }
}

/// Where a step wrote something other than zeros.
#[track_caller]
fn written(step: &Step) -> Range<u64> {
    match step {
        Step::Write {
            range,
            zeros: false,
        } => range.clone(),
        other => panic!("{other:?}"),
    }
}

/// Fails unless the steps read the chunks that are written and the rest of the table areas, each
/// byte once.
#[track_caller]
fn expect_all_read(stored: &Stored, sector: u64, reads: &[Step]) {
    let read = reads.iter().map(|step| match step {
        Step::Read(range) => range.clone(),
        other => panic!("{other:?} instead of reading back"),
    });
    let layout = Layout::of(&stored.repository, &stored.id);
    let len = stored.source.len() as u64;
    let expected = outside_partitions(len, sector)
        .into_iter()
        .chain(written_places(&layout));
    assert_eq!(joined(read.collect()), joined(expected.collect()));
}

#[test]
fn disk_is_not_read_back_unless_asked() {
    let stored = Stored::new(SECTOR);
    let mut disk = stored.disk(SECTOR);

    let run = restore(&stored, &mut disk, false, Trouble::default());

    assert!(!run.result.unwrap().read_back);
    let steps = from_offline(&run.steps);
    assert!(!steps.iter().any(|step| matches!(step, Step::Read(_))));
    assert!(run.progress.iter().all(|it| it.phase != Phase::ReadBack));
}

#[test]
fn reading_back_is_a_phase_after_writing() {
    let stored = Stored::new(SECTOR);
    let mut disk = stored.disk(SECTOR);

    let run = restore(&stored, &mut disk, true, Trouble::default());

    run.result.unwrap();
    let mut phases: Vec<_> = run.progress.iter().map(|it| it.phase).collect();
    phases.dedup();
    assert_eq!(phases, [Phase::Check, Phase::Write, Phase::ReadBack]);
    let last = run.progress.last().unwrap();
    assert_eq!((last.done, last.total > 0), (last.total, true));
}

/// No table was written, and the disk is offline.
#[track_caller]
fn expect_read_back_failure(stored: &Stored, disk: &FakeTargetDisk, run: Run, offset: u64) {
    let Err(Error::IncompleteTarget { source }) = run.result else {
        panic!("at {offset}: {:?}", run.result);
    };
    assert!(
        matches!(*source, Error::Target { op, .. } if op == TargetOp::ReadBack { offset }),
        "at {offset}: {source:?}"
    );
    let steps = from_offline(&run.steps);
    let flushes = steps.iter().filter(|step| **step == Step::Flush).count();
    assert_eq!(flushes, 2, "at {offset}");
    assert!(matches!(steps.last(), Some(Step::Read(_))), "at {offset}");
    let len = stored.source.len();
    assert_ne!(disk.bytes[510..512], [0x55, 0xAA], "at {offset}");
    assert!(!disk.bytes[len - SECTOR..].starts_with(b"EFI PART"));
    assert!(!disk.is_online);
}

#[test]
fn read_back_finds_a_difference() {
    let stored = Stored::new(SECTOR);
    let layout = Layout::of(&stored.repository, &stored.id);
    let len = stored.source.len() as u64;
    let [first, last] = outside_partitions(len, SECTOR as u64);
    let data = layout.data.last().unwrap().place.start;
    let zeros = layout.zeros.last().unwrap().1.start;
    // The changed byte, and where the read of it starts.
    let cases = [
        ("data", data + 7, data),
        ("last byte of a data chunk", data + CHUNK as u64 - 1, data),
        ("zeros", zeros + 7, zeros),
        ("table area at the start", 3 * SECTOR as u64, first.start),
        ("table area at the end", len - 1, last.start),
    ];
    for (case, changed, offset) in cases {
        let mut disk = stored.disk(SECTOR);
        let trouble = Trouble {
            spoiled: Some(changed),
            ..Trouble::default()
        };

        let run = restore(&stored, &mut disk, true, trouble);

        println!("{case}");
        expect_read_back_failure(&stored, &disk, run, offset);
    }
}

#[test]
fn failed_read_while_reading_back_is_reported() {
    let stored = Stored::new(SECTOR);
    let mut disk = stored.disk(SECTOR);
    let fault = Rc::clone(&disk.fault);
    // Only once the disk is offline, so that it can be examined.
    disk.before = Box::new(move |events| {
        if events > 0 {
            fault.set(Some(Fault::Unreadable));
        }
    });

    let run = restore(&stored, &mut disk, true, Trouble::default());

    expect_read_back_failure(&stored, &disk, run, 0);
}

#[test]
fn cancel_while_reading_back_leaves_an_incomplete_disk() {
    let stored = Stored::new(SECTOR);
    let mut disk = stored.disk(SECTOR);
    let trouble = Trouble {
        cancel_at_read: true,
        ..Trouble::default()
    };

    let run = restore(&stored, &mut disk, true, trouble);

    assert!(
        matches!(&run.result, Err(Error::IncompleteTarget { source })
            if matches!(**source, Error::Cancelled)),
        "{:?}",
        run.result
    );
    let steps = from_offline(&run.steps);
    let reads = steps.iter().filter(|step| matches!(step, Step::Read(_)));
    assert_eq!(reads.count(), 1);
    assert!(matches!(steps.last(), Some(Step::Read(_))));
}
