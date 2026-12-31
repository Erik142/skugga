//! How the devices of a disk are read, and what is checked at the end of a run (vss-backup FR-07,
//! FR-14, "read error on the snapshot").

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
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

use std::io;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use backup_run::new_repository;
use fake_disk::{Answers, Event, FAILURE, FakeDisk, FakeSnapshots, OnStep, Read};
use images::Image;
use ntfs_partition::NtfsPartition;
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::disk::{
    BitLocker, DiskBackup, DiskBackupOptions, DiskDescription, HResult, SnapshotStage, SourceDisk,
    SystemClock, Volume,
};
use skugga_engine::progress::Progress;
use skugga_engine::report::Report;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;

const CHUNK: usize = 64 << 10;
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";

type VolumeChange = fn(&mut Vec<Volume>);

/// What happens to the disk while it is backed up.
#[derive(Debug, Clone, Copy, Default)]
enum Change {
    #[default]
    None,
    /// A byte at this position of the disk is another one.
    Byte(usize),
    /// Reading this position fails.
    Unreadable(u64),
    Volume(VolumeChange),
}

/// A [`FakeDisk`] that changes once there is a snapshot, and records how it is read.
struct LiveDisk {
    disk: FakeDisk,
    change: Change,
    has_snapshot: Arc<AtomicBool>,
    reads: Mutex<Vec<Read>>,
}

impl LiveDisk {
    fn change(&self) -> Change {
        match self.has_snapshot.load(Ordering::SeqCst) {
            true => self.change,
            false => Change::None,
        }
    }
}

impl SourceDisk for LiveDisk {
    fn describe(&self) -> Result<DiskDescription, Error> {
        let mut description = self.disk.describe()?;
        if let Change::Volume(change) = self.change() {
            change(&mut description.volumes);
        }
        Ok(description)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.reads.lock().unwrap().push(Read {
            offset,
            len: buf.len(),
            address: buf.as_ptr().addr(),
        });
        self.disk.read_at(offset, buf)?;
        let range = offset..offset + buf.len() as u64;
        match self.change() {
            Change::Byte(position) if range.contains(&(position as u64)) => {
                buf[position - offset as usize] ^= 1;
            }
            Change::Unreadable(position) if range.contains(&position) => {
                return Err(io::ErrorKind::TimedOut.into());
            }
            _ => {}
        }
        Ok(())
    }

    fn expect_outside(&self, volumes: &[Volume], repository: &Path) -> Result<(), Error> {
        self.disk.expect_outside(volumes, repository)
    }
}

fn fake_disk(image: Image, sector_size: usize, volume: Volume) -> FakeDisk {
    let description = DiskDescription {
        size: image.bytes.len() as u64,
        logical_sector_size: sector_size as u32,
        physical_sector_size: 4096,
        model: "Fake".into(),
        computer_name: "PC".into(),
        is_online: true,
        volumes: vec![volume],
    };
    FakeDisk {
        bytes: image.bytes,
        description,
        holds_repository: false,
    }
}

/// Sets the flag when the snapshot is opened.
fn note_snapshot(has_snapshot: &Arc<AtomicBool>) -> OnStep {
    let created = Arc::clone(has_snapshot);
    Arc::new(move |stage| {
        created.fetch_or(stage == SnapshotStage::Open, Ordering::SeqCst);
        Ok(())
    })
}

struct Fixture {
    disk: LiveDisk,
    snapshots: FakeSnapshots,
}

impl Fixture {
    /// A disk with one data volume of which all clusters are used.
    fn new(sector_size: usize) -> Self {
        let partition = NtfsPartition {
            sector_size,
            cluster_size: 4096,
            clusters: 200,
            tail: sector_size,
            flags: 0,
        };
        let content = partition.build(vec![0xFF; 25], &[]);
        let image = Image::with_types(sector_size, &[(BASIC_DATA, content.bytes.clone())]);
        let volume = Volume {
            name: "volume 1".into(),
            offset: image.partitions[0].start as u64,
            len: content.bytes.len() as u64,
            is_ntfs: true,
            bitlocker: BitLocker::Off,
        };
        let answers = Answers::of(&partition, &content);
        let mut snapshots = FakeSnapshots {
            contents: vec![(volume.name.clone(), Arc::new(content.bytes))],
            answers: vec![(volume.name.clone(), answers)],
            ..FakeSnapshots::default()
        };
        let has_snapshot = Arc::new(AtomicBool::new(false));
        snapshots.on_step = Some(note_snapshot(&has_snapshot));
        let disk = LiveDisk {
            disk: fake_disk(image, sector_size, volume),
            change: Change::None,
            has_snapshot,
            reads: Mutex::default(),
        };
        Self { disk, snapshots }
    }

    fn volume(&self) -> &Volume {
        &self.disk.disk.description.volumes[0]
    }

    fn run(&self, repository: &Repository) -> Result<Report, Error> {
        let backup = DiskBackup {
            disk: &self.disk,
            snapshots: &self.snapshots,
            repository,
            options: &DiskBackupOptions::default(),
            control: &Control {
                progress: &|_: Progress| {},
                cancel: &CancelToken::default(),
            },
            notice: &|_| {},
            clock: &SystemClock,
        };
        backup.run(NonZeroUsize::new(2).unwrap())
    }

    /// Fails with `Source` at `offset`, without a backup and with the snapshot released.
    fn assert_source_error(&self, repository: &Repository, offset: u64, case: &str) {
        let result = self.run(repository);
        assert!(
            matches!(&result, Err(Error::Source { offset: at, .. }) if *at == offset),
            "{case}: {result:?}"
        );
        let released = Event::Released { open_devices: 0 };
        assert_eq!(self.snapshots.events().last(), Some(&released), "{case}");
        let list = repository.backups().unwrap();
        assert!(list.valid.is_empty() && list.damaged.is_empty(), "{case}");
    }
}

fn assert_aligned(reads: &[Read], sector_size: usize) {
    assert!(!reads.is_empty());
    for read in reads {
        let values = [read.offset as usize, read.len, read.address];
        assert!(
            values.iter().all(|it| it.is_multiple_of(sector_size)),
            "{sector_size}: {read:?}"
        );
    }
}

#[test]
fn whole_backup_reads_devices_only_in_whole_sectors() {
    for sector_size in [512, 4096] {
        let fixture = Fixture::new(sector_size);
        let (_directory, repository) = new_repository(CHUNK);
        fixture.run(&repository).unwrap();
        assert_aligned(&fixture.disk.reads.lock().unwrap(), sector_size);
        assert_aligned(&fixture.snapshots.reads.lock().unwrap(), sector_size);
    }
}

/// FR-07.
#[test]
fn changed_table_or_volume_place_creates_no_backup() {
    let (_directory, repository) = new_repository(CHUNK);
    let size = Fixture::new(512).disk.disk.bytes.len();
    // A byte of an entry of the primary table, and one of the header of the backup table.
    for position in [1024 + 60, size - 512 + 60] {
        let mut fixture = Fixture::new(512);
        fixture.disk.change = Change::Byte(position);
        let start = if position < size / 2 {
            0
        } else {
            // The entries of the backup table come before its header.
            (size - 33 * 512) as u64
        };
        fixture.assert_source_error(&repository, start, &format!("byte {position}"));
    }

    let changes: [(&str, VolumeChange); 4] = [
        ("moved", |volumes| volumes[0].offset += 512),
        ("resized", |volumes| volumes[0].len -= 512),
        ("replaced", |volumes| volumes[0].name = "volume 2".into()),
        ("gone", Vec::clear),
    ];
    for (case, change) in changes {
        let mut fixture = Fixture::new(512);
        fixture.disk.change = Change::Volume(change);
        fixture.assert_source_error(&repository, fixture.volume().offset, case);
    }

    let mut fixture = Fixture::new(512);
    fixture.disk.change = Change::Unreadable(0);
    fixture.assert_source_error(&repository, 0, "unreadable table");
}

/// FR-14. The fake device fails the test if it is read after the question.
#[test]
fn lost_snapshot_creates_no_backup() {
    let (_directory, repository) = new_repository(CHUNK);
    let answer = |fixture: &mut Fixture, code: HResult| {
        fixture.snapshots.on_step = Some(Arc::new(move |stage| match stage {
            SnapshotStage::StillExists => Err(code),
            _ => Ok(()),
        }));
    };
    let mut fixture = Fixture::new(512);
    answer(&mut fixture, HResult(0x8004_2308));
    fixture.assert_source_error(&repository, fixture.volume().offset, "gone");
    let events = fixture.snapshots.events();
    assert!(!events.contains(&Event::Step(SnapshotStage::Complete)));

    // Not being able to ask is a failed step.
    let mut fixture = Fixture::new(512);
    answer(&mut fixture, FAILURE);
    let result = fixture.run(&repository);
    assert!(
        matches!(
            result,
            Err(Error::Snapshot {
                stage: SnapshotStage::StillExists,
                code: FAILURE
            })
        ),
        "{result:?}"
    );
    assert!(repository.backups().unwrap().valid.is_empty());
}

#[test]
fn read_error_on_the_snapshot_is_a_source_error_at_its_offset() {
    let (_directory, repository) = new_repository(CHUNK);
    let mut fixture = Fixture::new(512);
    let volume = fixture.volume().clone();
    fixture.snapshots.unreadable_from = Some(volume.len - 1);
    let last_chunk = (volume.len - 1) / CHUNK as u64 * CHUNK as u64;
    fixture.assert_source_error(&repository, volume.offset + last_chunk, "last chunk");
}
