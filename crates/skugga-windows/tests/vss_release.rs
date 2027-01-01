//! No snapshot stays after a backup, whatever ends it, and a snapshot that is lost ends the backup.
//! The disks are images of the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::fs::{self, File};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::child::{Child, run_as_child};
use common::deletion;
use common::fault_storage::FaultStorage;
use common::fixtures::{Fixture, random};
use common::folder::Folder;
use common::listing::Listing;
use common::run::{Run, back_up_during, expect_no_backup, new_repository, watched};
use common::seam::Watcher;
use common::vhdx::disks::{Disk, Kind};
use common::vhdx::names::SnapshotId;
use common::vhdx::volumes::{FileSystem, NewVolume};
use common::vhdx::{Harness, Vhdx};
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::disk::Volume;
use skugga_engine::progress::Progress;
use skugga_engine::report::Report;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::ObjectKind;
use skugga_windows::{Devices, VssSnapshots};

/// Of 1 GiB, with more than 32 MiB that do not compress.
const VOLUME: Fixture = Fixture::new(4096);

fn attached<'a>(harness: &'a Harness, name: &str) -> Vhdx<'a> {
    let vhdx = harness.create_sized(name, 2, 512).unwrap();
    vhdx.attach().unwrap();
    vhdx
}

/// What ends a backup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Success,
    CancelAfter(Duration),
    /// As soon as the snapshot exists.
    CancelAtCreation,
    ReadError,
    FullRepository,
}

/// Looks for the snapshot while it exists, and ends the backup.
struct Witness {
    listing: Listing,
    end: End,
    cancel: CancelToken,
    /// The snapshots of the volume when the backup had opened its own.
    seen: Mutex<Vec<String>>,
    /// Large reads so far.
    reads: AtomicUsize,
}

impl Witness {
    fn new(listing: &Listing, end: End) -> Self {
        Self {
            listing: listing.clone(),
            end,
            cancel: CancelToken::default(),
            seen: Mutex::default(),
            reads: AtomicUsize::new(0),
        }
    }

    /// Waits for the moment, if there is one.
    fn cancel_later(&self) {
        if let End::CancelAfter(time) = self.end {
            thread::sleep(time);
            self.cancel.cancel();
        }
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

impl Watcher for Witness {
    fn created(&self, _: &Volume) {
        *self.seen.lock().unwrap() = self.listing.ids();
        if self.end == End::CancelAtCreation {
            self.cancel.cancel();
        }
    }

    /// Fails in the middle of the content, and from then on.
    fn before_read(&self, _: u64, len: usize) -> io::Result<()> {
        const LARGE: usize = 256 << 10;
        const BEFORE: usize = 4;
        if self.end != End::ReadError || len < LARGE {
            return Ok(());
        }
        match self.reads.fetch_add(1, Ordering::SeqCst) {
            0..BEFORE => Ok(()),
            _ => Err(io::Error::other("bad sector")),
        }
    }
}

/// A disk with one volume, for backups into a new repository each.
struct Source {
    disk: u32,
    listing: Listing,
}

impl Source {
    /// Returns the result, and the snapshots that the volume had when the backup had one. Panics if
    /// the volume has one right after the backup.
    fn back_up(&self, end: End) -> (Result<Report, Error>, Vec<String>) {
        println!("{end:?}");
        let folder = Folder::new("release");
        let repository = repository_for(end, folder.path());
        let devices = Devices::default();
        let witness = Arc::new(Witness::new(&self.listing, end));
        let run = Run {
            devices: &devices,
            disk: self.disk,
            snapshots: &watched(&devices, witness.clone()),
            repository: &repository,
        };
        let control = Control {
            progress: &|_: Progress| {},
            cancel: &witness.cancel,
        };
        let result = thread::scope(|scope| {
            scope.spawn(|| witness.cancel_later());
            let result = run.start_with(&[], &control);
            assert_eq!(self.listing.ids(), [""; 0], "{end:?}: {result:?}");
            result
        });
        let backups = repository.backups().unwrap().valid.len();
        assert_eq!(backups, usize::from(result.is_ok()), "{end:?}");
        (result, witness.seen())
    }
}

fn repository_for(end: End, folder: &Path) -> Repository {
    /// For less than the files of the volume need.
    const ROOM: u64 = 16 << 20;
    let repository = new_repository(folder);
    if end != End::FullRepository {
        return repository;
    }
    let storage = FaultStorage::new(repository.directory().unwrap());
    storage.faults().full_at(ObjectKind::Pack, ROOM);
    Repository::open_in(Box::new(storage)).unwrap()
}

const CANCELS: u32 = 10;

/// A random moment in each tenth of the time.
fn moments(whole: Duration) -> Vec<Duration> {
    let seed = RandomState::new().hash_one(0);
    println!("seed {seed} for {CANCELS} moments in {whole:?}");
    let words = random(seed, CANCELS as usize * 4);
    let part = whole / CANCELS;
    let moment = |(index, word): (u32, &[u8; 4])| {
        // Less than 1.
        let fraction = f64::from(u32::from_le_bytes(*word)) / 2_f64.powi(32);
        part * index + part.mul_f64(fraction)
    };
    (0..CANCELS).zip(words.as_chunks().0).map(moment).collect()
}

/// AC-16. That the list names a snapshot while it exists is shown each time there is one.
#[test]
fn no_snapshot_is_left() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness, "release");
    let disk = Disk::of(&vhdx).unwrap();
    VOLUME.make(&disk);
    let folder = Folder::new("list");
    let source = Source {
        disk: vhdx.disk_number().unwrap(),
        listing: Listing::new(&disk.root().unwrap(), folder.path()),
    };

    let started = Instant::now();
    let (result, seen) = source.back_up(End::Success);
    let whole = started.elapsed();
    result.unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");

    type Expected = fn(&Error) -> bool;
    let ends: [(End, Expected); 3] = [
        (End::CancelAtCreation, |it| matches!(it, Error::Cancelled)),
        (
            End::ReadError,
            |it| matches!(it, Error::Source { source, .. } if source.to_string() == "bad sector"),
        ),
        (End::FullRepository, |it| matches!(it, Error::StorageFull)),
    ];
    for (end, is_expected) in ends {
        let (result, seen) = source.back_up(end);
        assert!(
            result.as_ref().is_err_and(is_expected),
            "{end:?}: {result:?}"
        );
        assert_eq!(seen.len(), 1, "{end:?}: {seen:?}");
    }

    let cancelled = cancel_at_random_moments(&source, whole);
    println!("{cancelled} of {CANCELS} were cancelled before the end");
    assert!(cancelled >= CANCELS / 2);
}

/// Returns how many backups did not end before that.
fn cancel_at_random_moments(source: &Source, whole: Duration) -> u32 {
    let mut cancelled = 0;
    for moment in moments(whole) {
        let (result, seen) = source.back_up(End::CancelAfter(moment));
        println!("had {} snapshots", seen.len());
        match result {
            Err(Error::Cancelled) => cancelled += 1,
            // It can be faster than the first one.
            Ok(_) => {}
            Err(error) => panic!("{moment:?}: {error:?}"),
        }
    }
    cancelled
}

/// What the other process says as soon as its snapshot exists.
const CREATED: &str = "created";
/// A file with the number of the disk, beside the repository.
const DISK: &str = "disk";

/// Keeps its snapshot until the process is killed, or the test ends.
struct Endless;

impl Watcher for Endless {
    fn created(&self, _: &Volume) {
        eprintln!("{CREATED}");
        io::stdin().read_to_end(&mut Vec::new()).unwrap();
    }
}

/// The other process of AC-18.
fn back_up_until_killed(folder: &Path) {
    let disk = fs::read_to_string(folder.join(DISK)).unwrap();
    let devices = Devices::default();
    let run = Run {
        devices: &devices,
        disk: disk.parse().unwrap(),
        snapshots: &watched(&devices, Arc::new(Endless)),
        repository: &Repository::open(&folder.join("repository")).unwrap(),
    };
    eprintln!("ended: {:?}", run.start(&[]));
}

/// AC-18. The snapshot of the killed process is there before, while and after the next run has its
/// own.
#[test]
fn rerun_after_a_kill_succeeds_at_once() {
    /// Windows was never seen to remove the snapshot of a dead process earlier than this (BR-06).
    const KEPT: Duration = Duration::from_secs(60);
    run_as_child(back_up_until_killed);
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness, "killed");
    let disk = Disk::of(&vhdx).unwrap();
    VOLUME.make(&disk);
    let number = vhdx.disk_number().unwrap();
    let folder = Folder::new("killed");
    let listing = Listing::new(&disk.root().unwrap(), folder.path());
    let repository = new_repository(folder.path());
    fs::write(folder.path().join(DISK), number.to_string()).unwrap();

    let child = Child::start("rerun_after_a_kill_succeeds_at_once", folder.path());
    assert_eq!(child.line(), CREATED);
    let older = listing.ids();
    assert_eq!(older.len(), 1, "{older:?}");
    child.kill();
    let killed = Instant::now();
    let devices = Devices::default();
    let witness = Arc::new(Witness::new(&listing, End::Success));
    let run = Run {
        devices: &devices,
        disk: number,
        snapshots: &watched(&devices, witness.clone()),
        repository: &repository,
    };
    let report = run.start(&[]).unwrap();

    let left = listing.ids();
    let elapsed = killed.elapsed();
    let seen = witness.seen();
    println!("killed with {older:?}, then {seen:?}, {left:?} after {elapsed:?}");
    assert!(seen.len() == 2 && seen.contains(&older[0]), "{seen:?}");
    assert!(
        left == older || (left.is_empty() && elapsed > KEPT),
        "{left:?}"
    );
    let backups = repository.backups().unwrap();
    let ids: Vec<_> = backups.valid.iter().map(|backup| backup.id).collect();
    assert_eq!(ids, [report.backup_id]);
}

const MIB: usize = 1 << 20;

/// Writes all of the file again, in the same place. Windows then has to keep what a snapshot holds
/// of it.
fn write_all(file: &mut File, byte: u8) {
    /// Almost twice what the shadow storage may take.
    const PIECES: usize = 600;
    file.rewind().unwrap();
    for _ in 0..PIECES {
        file.write_all(&vec![byte; MIB]).unwrap();
    }
    file.sync_all().unwrap();
}

/// AC-20, on a volume of its own for each way to lose the snapshot.
#[test]
fn lost_snapshot_creates_no_backup() {
    let harness = deletion::start_harness().unwrap();
    expect_source_error(&harness, "overflow", |_, file, _| {
        let started = Instant::now();
        write_all(file, 2);
        println!("overwritten in {:?}", started.elapsed());
    });
    expect_source_error(&harness, "deleted", |disk, _, snapshots| {
        // If a writer failed, the backup has released an earlier one.
        let id = *snapshots.ids().last().unwrap();
        let id = SnapshotId::from(id.bytes);
        disk.change(Kind::DeleteSnapshot(id)).unwrap();
        println!("deleted {id}");
    });
}

/// Backs up a volume whose snapshot `lose` ends, before anything is read. `lose` gets a file that
/// fills most of the volume.
fn expect_source_error(
    harness: &Harness,
    name: &str,
    lose: impl FnOnce(&Disk, &mut File, &VssSnapshots),
) {
    const GONE_LIMIT: Duration = Duration::from_secs(60);
    let vhdx = attached(harness, name);
    let disk = Disk::of(&vhdx).unwrap();
    let new = NewVolume {
        start_mib: None,
        mib: None,
        file_system: FileSystem::Ntfs { cluster_size: 4096 },
    };
    disk.change(Kind::AddVolume(new)).unwrap();
    disk.change(Kind::LimitShadowStorage).unwrap();
    let root = disk.root().unwrap();
    let mut file = File::create_new(root.join("file")).unwrap();
    write_all(&mut file, 1);
    let folder = Folder::new(name);
    let listing = Listing::new(&root, folder.path());
    let repository = new_repository(folder.path());

    let number = vhdx.disk_number().unwrap();
    let result = back_up_during(&Devices::default(), number, &repository, |snapshots| {
        assert_eq!(listing.ids().len(), 1, "{name}");
        let started = Instant::now();
        lose(&disk, &mut file, snapshots);
        while !listing.ids().is_empty() {
            assert!(
                started.elapsed() < GONE_LIMIT,
                "{name}: the snapshot is still there"
            );
            thread::sleep(Duration::from_secs(1));
        }
        println!("{name}: gone after {:?}", started.elapsed());
    });

    assert!(
        matches!(result, Err(Error::Source { .. })),
        "{name}: {result:?}"
    );
    expect_no_backup(&repository);
}
