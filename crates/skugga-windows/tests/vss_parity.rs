//! A backup of a disk ends, fails and reports like one of an image: the assertions of image-backup
//! AC-14 to AC-17 with a disk as the source (vss-backup AC-30). AC-19 is a test of the program.
//! The disks are images of the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[path = "../../skugga-engine/tests/support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[allow(dead_code, reason = "shared with other tests")]
mod common;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;

use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use backup_content::read_streams;
use common::attempt::{Act, Attempt, CHUNK, Outcome, READERS, published_packs};
use common::fault_storage::{FaultStorage, Faults, Op};
use common::fixtures::Fixture;
use common::folder::Folder;
use common::vhdx::disks::{Disk, Kind};
use common::vhdx::volumes::{FileSystem, NewVolume};
use common::vhdx::{Harness, Vhdx};
use images::{Image, noise};
use skugga_engine::Error;
use skugga_engine::backup::{BackupOptions, Control, backup};
use skugga_engine::disk::{SourceDisk, partitions};
use skugga_engine::progress::{Phase, Progress};
use skugga_engine::source::MemorySource;
use skugga_format::header::ObjectId;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::{LocalStorage, ObjectKind, ObjectName};
use skugga_repo::{CreateOptions, Repository};
use skugga_windows::{Devices, WindowsDisk};

const MIB: usize = 1 << 20;
/// The volume that is stored.
const VOLUME: Fixture = Fixture::new(4096);
/// Of the one large file on it that does not compress. Windows has more on the volume, but most of
/// that repeats itself.
const CONTENT: usize = 32 * MIB;
/// So that there are many packs.
const PACK: usize = 4 * MIB;
/// Between the two volumes, and in no partition.
const GAP_MIB: u32 = 3;
const CANCELS: usize = 20;

/// The image of a disk with two volumes. Partition 1 is the reserved one of Windows, and a backup of
/// this test excludes partition 3.
fn prepared<'a>(harness: &'a Harness, name: &str) -> Vhdx<'a> {
    let vhdx = harness.create_sized(name, 2, 512).unwrap();
    vhdx.attach().unwrap();
    let disk = Disk::of(&vhdx).unwrap();
    VOLUME.make(&disk);
    let name = disk.root().unwrap();
    // Without the backslash it is the volume, and not its root folder.
    let volume = File::open(name.to_str().unwrap().trim_end_matches('\\')).unwrap();
    let [extent] = skugga_os::volume_extents(&volume).unwrap()[..] else {
        panic!("the volume is not in one piece");
    };
    let end = u32::try_from((extent.offset + extent.len) >> 20).unwrap();
    let other = NewVolume {
        start_mib: Some(end + GAP_MIB),
        mib: Some(64),
        file_system: FileSystem::Ntfs { cluster_size: 4096 },
    };
    disk.change(Kind::AddVolume(other)).unwrap();
    vhdx
}

/// A repository with the backup of an image, which has nothing in common with the disk.
struct Scenario {
    folder: Folder,
    earlier: ObjectId,
    content: Vec<u8>,
}

impl Scenario {
    fn new(name: &str) -> Self {
        let folder = Folder::new(name);
        let options = CreateOptions {
            chunk_size: CHUNK as u32,
            target_pack_size: PACK as u32,
            ..CreateOptions::default()
        };
        let repository = Repository::create(&folder.path().join("repository"), &options).unwrap();
        let content = noise(1000, 5 * CHUNK);
        let image = Image::new(std::slice::from_ref(&content));
        let control = Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        };
        let source = MemorySource::new(image.bytes);
        let report = backup(&source, &repository, &BackupOptions::default(), &control).unwrap();
        Self {
            folder,
            earlier: report.backup_id,
            content,
        }
    }

    fn root(&self) -> PathBuf {
        self.folder.path().join("repository")
    }

    /// Checks that the earlier backup is the only one.
    fn expect_unchanged_list(&self, case: &str) -> Repository {
        let repository = Repository::open(&self.root()).unwrap();
        let list = repository.backups().unwrap();
        assert!(list.damaged.is_empty(), "{case}: {:?}", list.damaged);
        let ids: Vec<_> = list.valid.iter().map(|backup| backup.id).collect();
        assert_eq!(ids, [self.earlier], "{case}");
        repository
    }
}

/// The disk `number`, into the repository in `root`.
fn attempt(number: u32, root: &Path, act: Act) -> Attempt {
    Attempt {
        disk: number,
        exclude: vec![3],
        storage: Box::new(LocalStorage::new(root)),
        workers: 4,
        act,
    }
}

/// AC-15 to AC-17 of image-backup.
#[test]
fn disk_backup_reports_like_an_image_backup() {
    let harness = Harness::start().unwrap();
    let vhdx = prepared(&harness, "parity");
    let number = vhdx.disk_number().unwrap();

    check_progress_and_report(number);
    for workers in [1, 4] {
        for failure in [
            Failure::SourceReadError,
            Failure::FullRepository,
            Failure::VanishedRepository,
        ] {
            check_failure(number, workers, failure);
        }
    }
}

fn check_progress_and_report(number: u32) {
    // Four of about 110 requests at once take the time of one.
    const DELAY: Duration = Duration::from_millis(100);
    let folder = Folder::new("progress");
    let root = folder.path().join("repository");
    let options = CreateOptions {
        chunk_size: CHUNK as u32,
        ..CreateOptions::default()
    };
    drop(Repository::create(&root, &options).unwrap());
    let events = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&events);

    let slow = attempt(number, &root, Act::Delay(DELAY));
    let outcome = slow.run(move |repository, progress| {
        record.lock().unwrap().push((Instant::now(), progress));
        // None comes after the commit.
        assert!(repository.backups().unwrap().valid.is_empty());
    });

    let report = outcome.result.unwrap();
    let lens = expect_gap(number);
    // The primary table takes 34 sectors, the backup table 33.
    let tables = (34 + 33) * 512;
    let outside = (2 << 30) - tables - lens.iter().sum::<u64>();
    assert_eq!(report.bytes_outside_partitions, outside);
    let events = events.lock().unwrap();
    expect_events(&events, lens[1], report.new_raw_bytes);
}

/// Checks that the image has the gap, and returns the lengths of its partitions.
fn expect_gap(number: u32) -> Vec<u64> {
    let disk = WindowsDisk::open(&Devices::default(), number).unwrap();
    let description = disk.describe().unwrap();
    let partitions = partitions(&disk, &description).unwrap();
    let volumes: Vec<_> = partitions.iter().map(|it| it.volume.as_ref()).collect();
    let [None, Some(stored), Some(other)] = volumes[..] else {
        panic!("{partitions:?}");
    };
    let gap = other.offset - (stored.offset + stored.len);
    assert_eq!(gap, u64::from(GAP_MIB) << 20);
    partitions.iter().map(|it| it.len).collect()
}

/// `total` is the size of the only partition that is stored.
fn expect_events(events: &[(Instant, Progress)], total: u64, new_bytes: u64) {
    for (_, event) in events {
        assert_eq!((event.phase, event.total), (Phase::Store, total));
    }
    let is_rising = events.is_sorted_by(|(_, first), (_, second)| {
        first.done <= second.done && first.new_bytes <= second.new_bytes
    });
    assert!(is_rising, "{events:?}");
    let ((_, last), limited) = events.split_last().unwrap();
    assert_eq!((last.done, last.new_bytes), (total, new_bytes));

    let duration = limited.last().unwrap().0 - limited[0].0;
    assert!(duration >= Duration::from_secs(1), "{duration:?}");
    // The first and the eleventh event are never in the same second.
    for window in limited.windows(11) {
        let elapsed = window[10].0 - window[0].0;
        assert!(elapsed >= Duration::from_secs(1), "{elapsed:?}");
    }
    // The limit does not hold back more than it has to: the source alone takes more than 2 s.
    assert!(limited.len() > 5, "{events:?}");
    let is_between = |event: &Progress| (1..total).contains(&event.done) && event.new_bytes > 0;
    assert!(limited.iter().any(|(_, event)| is_between(event)));
}

#[derive(Debug, Clone, Copy)]
enum Failure {
    SourceReadError,
    FullRepository,
    VanishedRepository,
}

fn check_failure(number: u32, workers: usize, failure: Failure) {
    let case = format!("{failure:?}, {workers} workers");
    let scenario = Scenario::new("failure");
    let storage = FaultStorage::new(scenario.root());
    let faults = storage.faults();
    let mut act = Act::None;
    match failure {
        Failure::SourceReadError => act = Act::FailAfterPacks(2, faults.clone()),
        Failure::FullRepository => faults.full_at(ObjectKind::Pack, (CONTENT / 2) as u64),
        // After some packs, which are checked below. Every new chunk is an operation.
        Failure::VanishedRepository => faults.stop_after(400),
    }

    let failing = Attempt {
        storage: Box::new(storage),
        workers,
        ..attempt(number, &scenario.root(), act)
    };
    let outcome = failing.run(|_, _| {});

    outcome.expect_in_time(&case);
    let error = outcome.result.as_ref().expect_err(&case);
    let is_expected = match failure {
        Failure::SourceReadError => {
            matches!(error, Error::Source { offset, .. } if Some(*offset) == outcome.bad_chunk())
        }
        Failure::FullRepository => matches!(error, Error::StorageFull),
        Failure::VanishedRepository => matches!(error, Error::Storage { .. }),
    };
    assert!(is_expected, "{case}: {error:?}, {:?}", outcome.bad_chunk());
    expect_mid_run(&faults, &case);
    let repository = scenario.expect_unchanged_list(&case);
    let streams = read_streams(&repository, &scenario.earlier);
    assert!(streams[0].bytes == scenario.content, "{case}");

    // The repository can be used again.
    let next = attempt(number, &scenario.root(), Act::None).run(|_, _| {});
    assert!(next.result.is_ok(), "{case}: {:?}", next.result);
}

/// Fails unless the faults hit while chunks were being stored.
fn expect_mid_run(faults: &Faults, case: &str) {
    let log = faults.log();
    let packs = published_packs(faults);
    println!("{case}: {packs} packs, {} operations", log.len());
    assert!(
        (1..CONTENT / PACK).contains(&packs),
        "{case}: {packs} packs"
    );
    let is_index = |op: &Op| matches!(op, Op::Publish(_, ObjectName::Index(_)));
    assert!(!log.iter().any(is_index), "{case}");
}

fn expect_cancelled(outcome: &Outcome, scenario: &Scenario, case: &str) {
    outcome.expect_in_time(case);
    let result = &outcome.result;
    assert!(
        matches!(result, Err(Error::Cancelled)),
        "{case}: {result:?}"
    );
    scenario.expect_unchanged_list(case);
}

/// AC-14 of image-backup. A test of its own, because each of the backups takes a snapshot.
#[test]
fn cancelled_disk_backup_leaves_no_trace_in_list() {
    let harness = Harness::start().unwrap();
    let vhdx = prepared(&harness, "cancel");
    let number = vhdx.disk_number().unwrap();
    // `noise` uses the lower half of a seed.
    let seed = RandomState::new().hash_one(0) >> 32;
    println!("seed {seed}");
    let whole = attempt(number, &Scenario::new("whole").root(), Act::None).run(|_, _| {});
    // Windows can need a little less for the next one.
    let limit = (whole.bytes_read() - 4 * MIB) as u64;
    let scenario = Scenario::new("cancel");
    let root = scenario.root();

    for (index, word) in noise(seed, CANCELS * 8).as_chunks().0.iter().enumerate() {
        // The run reads more than that, so it always gets there.
        let after = (u64::from_le_bytes(*word) % limit) as usize;
        let outcome = attempt(number, &root, Act::CancelAfter(after)).run(|_, _| {});

        let case = format!("seed {seed}, cancel {index}: after {after} bytes");
        expect_cancelled(&outcome, &scenario, &case);
        // Each reader can have looked for a cancel just before.
        let late = outcome.late_reads();
        assert!(late <= READERS, "{case}: {late} more reads");
    }

    let last = attempt(number, &root, Act::CancelAtTheEnd).run(|_, _| {});
    expect_cancelled(&last, &scenario, "on the last event");

    let next = attempt(number, &root, Act::None).run(|_, _| {});
    assert!(next.result.is_ok(), "{:?}", next.result);
}
