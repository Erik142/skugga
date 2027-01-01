//! Restoring a backup to a disk: what is refused, and the order of the steps (disk-restore FR-01
//! to FR-08, FR-10, FR-11, BR-05).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-repo/tests/common/mod.rs"]
mod common;
#[path = "support/fake_target_disk.rs"]
mod fake_target_disk;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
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
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_disk.rs"]
mod stored_disk;
#[path = "support/watched.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod watched;

use std::cell::RefCell;
use std::fs;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

use backup_run::{new_repository, run};
use common::verified::open_logged;
use fake_target_disk::{Event, FakeTargetDisk, Fault, REPLACED};
use images::{Image, SECTOR, noise};
use layout::{Layout, Range64};
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::error::TargetOp;
use skugga_engine::progress::Progress;
use skugga_engine::restore::{DiskRestore, restore_to_disk};
use skugga_engine::source::MemorySource;
use skugga_engine::target_disk::TargetDescription;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_repo::error::StorageOp;
use skugga_repo::storage::{LockName, ObjectName};
use stored_disk::{CHUNK, MIB, Stored, restore_from};

fn zeros(range: Range<usize>) -> Event {
    Event::Write {
        offset: range.start as u64,
        bytes: vec![0; range.len()],
    }
}

#[test]
fn disk_restore_writes_the_disk_of_the_backup() {
    for sector_size in [SECTOR, 4096] {
        let stored = Stored::new(sector_size);
        let len = stored.source.len();
        let mut disk = stored.disk(sector_size);

        let report = stored.restore(&mut disk).unwrap();

        // The headers and the entries of a partition table.
        let table = sector_size + 128 * 128;
        let of_source = |range: Range<usize>| Event::Write {
            offset: range.start as u64,
            bytes: stored.source[range].to_vec(),
        };
        let start = [
            Event::Offline,
            zeros(0..2 * sector_size),
            zeros(2 * sector_size..MIB),
            zeros(len - MIB..len),
            Event::Flush,
        ];
        let end = [
            Event::Flush,
            of_source(len - table..len),
            Event::Flush,
            of_source(0..sector_size + table),
            Event::Flush,
        ];
        let case = format!("sectors of {sector_size}");
        assert!(disk.events.starts_with(&start), "{case}");
        assert!(disk.events.ends_with(&end), "{case}");
        let content = &disk.events[start.len()..disk.events.len() - end.len()];
        let written = expect_content(content, &stored, &case);
        assert_eq!(
            report.written_bytes,
            (written + 2 * table + sector_size) as u64
        );

        let bytes = disk.bytes.iter().zip(&stored.source).zip(&stored.used);
        let differing = bytes
            .enumerate()
            .find(|(_, ((found, source), used))| **used == 1 && found != source);
        assert_eq!(differing, None, "{case}");
        assert!(!disk.is_online);
    }
}

/// Fails unless these are the data and zero chunks of the backup. Returns their length.
#[track_caller]
fn expect_content(events: &[Event], stored: &Stored, case: &str) -> usize {
    let layout = Layout::of(&stored.repository, &stored.id);
    assert!(!layout.zeros.is_empty() && !layout.unused.is_empty());
    let mut zeros: Vec<_> = layout.zeros.iter().map(|(_, place)| *place).collect();
    let mut data: Vec<_> = layout.data.iter().map(|placed| placed.place).collect();
    let (mut found_zeros, mut found_data) = (Vec::new(), Vec::new());
    for event in events {
        let Event::Write { offset, bytes } = event else {
            panic!("{case}: {event:?} between the chunks");
        };
        let place = Range64 {
            start: *offset,
            end: offset + bytes.len() as u64,
        };
        match bytes.iter().all(|&byte| byte == 0) {
            true => found_zeros.push(place),
            false => found_data.push(place),
        }
    }
    for places in [&mut zeros, &mut data, &mut found_zeros, &mut found_data] {
        places.sort();
    }
    assert_eq!(found_zeros, zeros, "{case}");
    assert_eq!(found_data, data, "{case}");
    let all = zeros.iter().chain(&data);
    all.map(|place| place.len() as usize).sum()
}

/// A disk that is too small for both table areas is erased as a whole.
#[test]
fn small_disk_is_erased_without_a_write_outside() {
    let image = Image::new(&[noise(1, CHUNK)]);
    let (_root, repository) = new_repository(CHUNK);
    let (len, source) = (image.bytes.len(), image.bytes.clone());
    let report = run(&MemorySource::new(image.bytes), &repository).unwrap();
    let mut disk = FakeTargetDisk::new(len, SECTOR);

    let cancel = CancelToken::default();
    restore_from(&repository, &report.backup_id, &mut disk, &cancel).unwrap();

    let erased = [zeros(0..2 * SECTOR), zeros(2 * SECTOR..len), Event::Flush];
    assert_eq!(disk.events[1..4], erased);
    let partition = image.partitions[0].clone();
    assert!(disk.bytes[partition.clone()] == source[partition]);
}

#[test]
fn unsuitable_disk_is_never_changed() {
    let stored = Stored::new(SECTOR);
    let len = stored.source.len();
    for (found_len, found_sector, values) in [
        (len + SECTOR, SECTOR, [len + SECTOR, len]),
        (len - SECTOR, SECTOR, [len - SECTOR, len]),
        (len, 4096, [4096, SECTOR]),
    ] {
        let mut disk = FakeTargetDisk::new(found_len, found_sector);

        let result = stored.restore(&mut disk);

        let Err(Error::InvalidArgument { detail }) = &result else {
            panic!("{values:?}: {result:?}");
        };
        for value in values {
            let mut words = detail.split(|it: char| !it.is_ascii_digit());
            assert!(words.any(|word| word == value.to_string()), "{detail}");
        }
        assert_eq!(disk.events, [], "{values:?}");
        assert!(disk.is_online && disk.is_unchanged());
    }
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &CancelToken::default(),
    };
    let to = DiskRestore {
        authorise: || -> Result<&mut FakeTargetDisk, Error> {
            Err(Error::GuardRefused {
                disk: 7,
                reason: "it holds the running Windows".into(),
            })
        },
        overwrite: true,
        read_back: false,
        notice: &|_| panic!("there is no disk to describe"),
    };
    let result = restore_to_disk(&stored.repository, &stored.id, to, &control);
    assert!(
        matches!(result, Err(Error::GuardRefused { disk: 7, .. })),
        "{result:?}"
    );
}

/// What is not built yet or not asked for is refused instead of ignored.
#[test]
fn missing_consent_and_reading_back_are_refused() {
    let stored = Stored::new(SECTOR);
    for (overwrite, read_back) in [(false, false), (true, true)] {
        let mut disk = stored.disk(SECTOR);

        let result = stored.restore_with(&mut disk, overwrite, read_back);

        let is_expected = match &result {
            Err(Error::InvalidArgument { .. }) => !overwrite,
            Err(Error::Unsupported { .. }) => read_back,
            _ => false,
        };
        assert!(is_expected, "{result:?}");
        assert_eq!(disk.events, []);
    }
}

#[test]
fn caller_learns_of_the_disk_before_it_is_taken_offline() {
    let stored = Stored::new(SECTOR);
    let cancel = CancelToken::default();
    let noticed = RefCell::new(Vec::<TargetDescription>::new());
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &cancel,
    };
    let mut disk = stored.disk(SECTOR);
    let to = DiskRestore {
        authorise: {
            let disk = &mut disk;
            move || Ok(disk)
        },
        overwrite: true,
        read_back: false,
        // The disk would be recorded as offline if this came later.
        notice: &|description| {
            noticed.borrow_mut().push(description.clone());
            cancel.cancel();
        },
    };

    let result = restore_to_disk(&stored.repository, &stored.id, to, &control);

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(disk.events, []);
    assert_eq!(noticed.into_inner(), [disk.description.clone()]);
}

/// Restores while `after_offline` is called once the disk is offline.
fn interrupted(
    stored: &Stored,
    repository: &Repository,
    cancel: &CancelToken,
    (was_online, after_offline): (bool, Box<dyn FnMut()>),
) -> Error {
    let mut disk = stored.disk(SECTOR);
    disk.description.was_online = was_online;
    disk.is_online = was_online;
    disk.after_offline = after_offline;

    let result = restore_from(repository, &stored.id, &mut disk, cancel);

    let expected: &[_] = match was_online {
        true => &[Event::Offline, Event::Online],
        false => &[Event::Offline],
    };
    assert_eq!(disk.events, expected);
    assert!(disk.is_unchanged());
    assert_eq!(disk.is_online, was_online);
    result.unwrap_err()
}

#[test]
fn lock_and_cancel_are_checked_between_offline_and_the_first_write() {
    let stored = Stored::new(SECTOR);
    for was_online in [true, false] {
        let cancel = CancelToken::default();
        let other = cancel.clone();
        let cancelling = Box::new(move || other.cancel());
        let error = interrupted(
            &stored,
            &stored.repository,
            &cancel,
            (was_online, cancelling),
        );
        assert!(matches!(error, Error::Cancelled), "{error:?}");

        let (repository, faults) = open_logged(stored.root.path());
        let losing = Box::new(move || faults.lose_lock(LockName::Readers));
        let cancel = CancelToken::default();
        let error = interrupted(&stored, &repository, &cancel, (was_online, losing));
        let op = StorageOp::ConfirmLock;
        assert!(
            matches!(&error, Error::Storage { op: failed, .. } if *failed == op),
            "{error:?}"
        );
    }
}

/// The guard asks again at the first write. Then nothing was written, and the error says so.
#[test]
fn refusal_of_the_first_write_counts_as_before_it() {
    let stored = Stored::new(SECTOR);
    for was_online in [true, false] {
        let mut disk = stored.disk(SECTOR);
        disk.description.was_online = was_online;
        disk.is_online = was_online;
        let fault = Rc::clone(&disk.fault);
        disk.after_offline = Box::new(move || fault.set(Some(Fault::Replaced)));

        let result = stored.restore(&mut disk);

        assert_eq!(disk.events, [Event::Offline]);
        assert!(disk.is_unchanged());
        let refused = match (was_online, result.unwrap_err()) {
            // It may be another disk, so it is not brought online either.
            (true, Error::LeftOffline { source }) => *source,
            (false, error) => error,
            (true, error) => panic!("{error:?}"),
        };
        assert!(
            matches!(&refused, Error::GuardRefused { disk: 7, reason } if reason == REPLACED),
            "{refused:?}"
        );
    }
}

/// A part of it can be on the disk, so the disk stays offline.
#[test]
fn failed_first_write_leaves_an_incomplete_disk() {
    let stored = Stored::new(SECTOR);
    let mut disk = stored.disk(SECTOR);
    let fault = Rc::clone(&disk.fault);
    disk.after_offline = Box::new(move || fault.set(Some(Fault::Unwritable)));

    let result = stored.restore(&mut disk);

    let Err(Error::IncompleteTarget { source }) = result else {
        panic!("{result:?}");
    };
    let Error::Target { op, .. } = *source else {
        panic!("{source:?}");
    };
    assert_eq!(op, TargetOp::Erase { offset: 0 });
    assert_eq!(disk.events, [Event::Offline]);
}

fn change_byte(path: &Path, at: usize) {
    let mut bytes = fs::read(path).unwrap();
    bytes[at] ^= 1;
    fs::write(path, bytes).unwrap();
}

#[test]
fn corrupt_chunk_is_not_written_to_disk() {
    let stored = Stored::new(SECTOR);
    let layout = Layout::of(&stored.repository, &stored.id);
    for placed in [&layout.data[0], layout.data.last().unwrap()] {
        let pack = ObjectName::Pack(placed.pack);
        let path = stored.root.path().join(pack.to_string());
        let at = placed.record.bytes().start + 1000;
        change_byte(&path, at);
        let mut disk = stored.disk(SECTOR);

        let result = stored.restore(&mut disk);

        let Err(Error::IncompleteTarget { source }) = result else {
            panic!("{result:?}");
        };
        assert!(
            matches!(*source, Error::Corrupt { object, .. } if object == pack),
            "{source:?}"
        );
        // The table areas are erased, whatever was to be written there.
        let has_chunk = |event: &Event| match event {
            Event::Write { offset, bytes } => {
                let end = offset + bytes.len() as u64;
                let overlaps = *offset < placed.place.end && placed.place.start < end;
                overlaps && bytes.iter().any(|&byte| byte != 0)
            }
            Event::Offline | Event::Online | Event::Flush => false,
        };
        assert!(!disk.events.iter().any(has_chunk));
        assert!(!disk.is_online);
        change_byte(&path, at);
    }
}
