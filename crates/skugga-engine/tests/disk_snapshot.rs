//! The steps of a snapshot: failures, time limits, failed writers and waiting (vss-backup FR-10
//! to FR-13, BR-02, BR-03, NFR-04).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "support/fake_clock.rs"]
mod fake_clock;
#[path = "support/fake_disk.rs"]
mod fake_disk;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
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
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_volume;

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use backup_run::new_repository;
use fake_clock::FakeClock;
use fake_disk::{Answers, Event, FAILURE, FakeDisk, FakeSnapshots};
use images::{Image, SECTOR};
use ntfs_partition::NtfsPartition;
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::disk::{
    BitLocker, DiskBackup, DiskBackupOptions, DiskDescription, FailedWriter, HResult,
    SnapshotStage, Volume,
};
use skugga_engine::progress::Progress;
use skugga_engine::report::{Report, Warning};
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;

const CHUNK: usize = 64 << 10;
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
const VOLUME: NtfsPartition = NtfsPartition {
    sector_size: SECTOR,
    cluster_size: 4096,
    clusters: 200,
    tail: SECTOR,
    flags: 0,
};
/// All steps of a backup in which nothing goes wrong.
const STEPS: [SnapshotStage; 11] = [
    SnapshotStage::Initialize,
    SnapshotStage::GatherMetadata,
    SnapshotStage::StartSet,
    SnapshotStage::AddVolumes,
    SnapshotStage::Prepare,
    SnapshotStage::WriterStatus,
    SnapshotStage::Create,
    SnapshotStage::WriterStatus,
    SnapshotStage::Open,
    SnapshotStage::StillExists,
    SnapshotStage::Complete,
];
const RELEASED: Event = Event::Released { open_devices: 0 };

const fn seconds(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

struct Fixture {
    disk: FakeDisk,
    snapshots: FakeSnapshots,
    clock: FakeClock,
    cancel: CancelToken,
}

impl Fixture {
    /// A disk with one data volume.
    fn new() -> Self {
        let content = VOLUME.build(vec![0xFF; 25], &[]);
        let image = Image::with_types(SECTOR, &[(BASIC_DATA, content.bytes.clone())]);
        let volume = Volume {
            name: "volume 1".into(),
            offset: image.partitions[0].start as u64,
            len: content.bytes.len() as u64,
            is_ntfs: true,
            bitlocker: BitLocker::Off,
        };
        let answers = Answers::of(&VOLUME, &content);
        let snapshots = FakeSnapshots {
            contents: vec![(volume.name.clone(), Arc::new(content.bytes))],
            answers: vec![(volume.name.clone(), answers)],
            ..FakeSnapshots::default()
        };
        let description = DiskDescription {
            size: image.bytes.len() as u64,
            logical_sector_size: 512,
            physical_sector_size: 512,
            model: "Fake".into(),
            computer_name: "PC".into(),
            is_online: true,
            volumes: vec![volume],
        };
        let disk = FakeDisk {
            bytes: image.bytes,
            description,
            holds_repository: false,
        };
        Self {
            disk,
            snapshots,
            clock: FakeClock::new(),
            cancel: CancelToken::default(),
        }
    }

    fn on_step(
        &mut self,
        on_step: impl Fn(SnapshotStage) -> Result<(), HResult> + Send + Sync + 'static,
    ) {
        self.snapshots.on_step = Some(Arc::new(on_step));
    }

    /// `act` is called in the step with this index in [`STEPS`].
    fn on_step_number(
        &mut self,
        number: usize,
        act: impl Fn() -> Result<(), HResult> + Send + Sync + 'static,
    ) {
        let steps = AtomicUsize::new(0);
        self.on_step(move |_| match steps.fetch_add(1, Ordering::SeqCst) {
            step if step == number => act(),
            _ => Ok(()),
        });
    }

    fn run(&self, repository: &Repository) -> Result<Report, Error> {
        let backup = DiskBackup {
            disk: &self.disk,
            snapshots: &self.snapshots,
            repository,
            options: &DiskBackupOptions::default(),
            control: &Control {
                progress: &|_: Progress| {},
                cancel: &self.cancel,
            },
            notice: &|_| {},
            clock: &self.clock,
        };
        backup.run(NonZeroUsize::MIN)
    }

    /// The step that hung returns now, and then everything must be released.
    fn assert_released_after_hanging(&self) {
        assert_ne!(self.snapshots.events().last(), Some(&RELEASED));
        self.clock.end_hanging();
        let started = Instant::now();
        while self.snapshots.events().last() != Some(&RELEASED) {
            assert!(started.elapsed() < seconds(30), "not released");
            thread::sleep(Duration::from_millis(1));
        }
    }
}

/// So many of [`STEPS`], and the release.
fn first_steps(count: usize) -> Vec<Event> {
    let steps = STEPS[..count].iter().copied().map(Event::Step);
    steps.chain([RELEASED]).collect()
}

fn assert_failed(result: &Result<Report, Error>, stage: SnapshotStage, code: HResult) {
    assert!(
        matches!(result, Err(Error::Snapshot { stage: failed, code: with })
            if *failed == stage && *with == code),
        "{stage:?}, {code}: {result:?}"
    );
}

fn assert_backups(repository: &Repository, count: usize) {
    let list = repository.backups().unwrap();
    assert_eq!((list.valid.len(), list.damaged.len()), (count, 0));
}

/// AC-15.
#[test]
fn each_failed_stage_releases_the_snapshot() {
    let (_directory, repository) = new_repository(CHUNK);
    for (number, stage) in STEPS.into_iter().enumerate() {
        let mut fixture = Fixture::new();
        fixture.on_step_number(number, || Err(FAILURE));
        let result = fixture.run(&repository);
        assert_failed(&result, stage, FAILURE);
        assert_eq!(fixture.snapshots.events(), first_steps(number + 1));
    }

    // The start of the set, the creation, and the last step.
    for number in [2, 6, 10] {
        let mut fixture = Fixture::new();
        let clock = fixture.clock.clone();
        fixture.on_step_number(number, move || {
            clock.hang();
            Ok(())
        });
        let result = fixture.run(&repository);
        let passed = fixture.clock.passed();
        assert_failed(&result, STEPS[number], HResult::TIMED_OUT);
        assert!(
            (seconds(120)..=seconds(125)).contains(&passed),
            "{passed:?}"
        );
        fixture.assert_released_after_hanging();
        assert_eq!(fixture.snapshots.events(), first_steps(number + 1));
    }
    assert_backups(&repository, 0);
}

fn writer(name: &str) -> FailedWriter {
    FailedWriter {
        class_id: [7; 16],
        name: name.into(),
        code: HResult(0x8004_23F4),
    }
}

fn warning(writer: FailedWriter) -> Warning {
    Warning::WriterFailed {
        name: writer.name,
        code: writer.code,
    }
}

/// What the writers answer before and after each snapshot, the writers to report, and the number of
/// steps of the first attempt. One that is given up before its snapshot asks once.
type WriterCase = (Vec<Vec<FailedWriter>>, Vec<FailedWriter>, usize);

fn writer_cases() -> Vec<WriterCase> {
    let one = || writer("SqlServerWriter");
    let two = || writer("WMI Writer");
    vec![
        // Once.
        (vec![vec![one()]], vec![], 6),
        (vec![vec![], vec![one()]], vec![], 8),
        // Always, or again at another moment.
        (vec![vec![one()]; 3], vec![one()], 6),
        (
            vec![vec![], vec![one()], vec![], vec![one()]],
            vec![one()],
            8,
        ),
        (vec![vec![one()], vec![two()], vec![]], vec![two()], 6),
        // Two instances of a writer, and one that is only seen before the snapshot.
        (
            vec![vec![one()], vec![two()], vec![one(), one()]],
            vec![one(), one(), two()],
            6,
        ),
    ]
}

/// AC-17.
#[test]
fn failed_writer_is_retried_and_reported() {
    let (_directory, repository) = new_repository(CHUNK);
    let cases = writer_cases();
    let count = cases.len();
    for (answers, reported, steps_before) in cases {
        let fixture = Fixture::new();
        let case = format!("{answers:?}");
        *fixture.snapshots.failed_writers.lock().unwrap() = answers.into();
        let report = fixture.run(&repository).unwrap();
        let expected: Vec<_> = reported.into_iter().map(warning).collect();
        assert_eq!(report.warnings, expected, "{case}");
        // The first is released before the second is requested.
        let mut events = first_steps(steps_before);
        events.extend(first_steps(STEPS.len()));
        assert_eq!(fixture.snapshots.events(), events, "{case}");
        let left = fixture.snapshots.failed_writers.lock().unwrap().len();
        assert_eq!(left, 0, "{case}");
    }
    assert_backups(&repository, count);
}

/// AC-19.
#[test]
fn waits_for_another_snapshot() {
    let (_directory, repository) = new_repository(CHUNK);
    for (lasts, tries) in [(seconds(20), 5), (Duration::MAX, 25)] {
        let mut fixture = Fixture::new();
        let times = Arc::new(Mutex::new(Vec::new()));
        let (clock, record) = (fixture.clock.clone(), Arc::clone(&times));
        let start_set = move || {
            record.lock().unwrap().push(clock.passed());
            let is_free = clock.passed() >= lasts;
            is_free.then_some(()).ok_or(HResult(0x8004_2316))
        };
        fixture.on_step(move |stage| match stage {
            SnapshotStage::StartSet => start_set(),
            _ => Ok(()),
        });
        let result = fixture.run(&repository);

        let expected: Vec<_> = (0..tries).map(|index| seconds(5 * index)).collect();
        assert_eq!(*times.lock().unwrap(), expected);
        assert_eq!(fixture.snapshots.events().last(), Some(&RELEASED));
        if lasts == Duration::MAX {
            assert_failed(&result, SnapshotStage::StartSet, HResult(0x8004_2316));
            let passed = fixture.clock.passed();
            assert!(
                (seconds(120)..=seconds(130)).contains(&passed),
                "{passed:?}"
            );
        } else {
            assert_eq!(result.unwrap().snapshot_time, Some(lasts));
        }
    }
    assert_backups(&repository, 1);
}

#[test]
fn cancel_during_a_step_releases_the_snapshot() {
    let (_directory, repository) = new_repository(CHUNK);
    // A step that was cancelled may fail because of it.
    let answers = [Ok(()), Err(FAILURE)];
    let cases = (0..STEPS.len()).flat_map(|number| answers.map(|answer| (number, answer)));
    for (number, answer) in cases {
        let mut fixture = Fixture::new();
        let cancel = fixture.cancel.clone();
        fixture.on_step_number(number, move || {
            cancel.cancel();
            answer
        });
        let result = fixture.run(&repository);
        assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
        assert_eq!(fixture.snapshots.events(), first_steps(number + 1));
    }

    let mut fixture = Fixture::new();
    let (cancel, clock) = (fixture.cancel.clone(), fixture.clock.clone());
    fixture.on_step_number(6, move || {
        cancel.cancel();
        clock.hang();
        Ok(())
    });
    let result = fixture.run(&repository);
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    fixture.assert_released_after_hanging();
    assert_backups(&repository, 0);
}

#[test]
fn cancel_while_waiting_releases_the_snapshot() {
    let (_directory, repository) = new_repository(CHUNK);
    let mut fixture = Fixture::new();
    fixture.clock.cancel_at = Some((seconds(12), fixture.cancel.clone()));
    fixture.on_step(|stage| match stage {
        SnapshotStage::StartSet => Err(HResult::SNAPSHOT_IN_PROGRESS),
        _ => Ok(()),
    });
    let result = fixture.run(&repository);
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    let passed = fixture.clock.passed();
    assert!((seconds(12)..seconds(13)).contains(&passed), "{passed:?}");
    assert_eq!(fixture.snapshots.events().last(), Some(&RELEASED));
    assert_backups(&repository, 0);
}

/// NFR-04. The time after the creation does not count, and that of the first attempt does.
#[test]
fn report_has_the_time_until_the_snapshot() {
    let (_directory, repository) = new_repository(CHUNK);
    let mut fixture = Fixture::new();
    let clock = fixture.clock.clone();
    fixture.on_step(move |stage| {
        match stage {
            SnapshotStage::Prepare => clock.advance(seconds(3)),
            SnapshotStage::Create => clock.advance(seconds(40)),
            SnapshotStage::Open | SnapshotStage::Complete => clock.advance(seconds(100)),
            _ => {}
        }
        Ok(())
    });
    let failed = vec![vec![writer("WMI Writer")]];
    *fixture.snapshots.failed_writers.lock().unwrap() = failed.into();
    let report = fixture.run(&repository).unwrap();
    assert_eq!(report.snapshot_time, Some(seconds(46)));
}
