//! Backs up one disk again and again, to find out when a backup does not equal its snapshots. That
//! happened once on a runner. The content of shadow storage is skipped, as in every comparison. The
//! disk is an image of the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use common::device::print_boot_sectors;
use common::fixtures::{V1, V3, random};
use common::folder::Folder;
use common::run::{back_up_with_references, new_repository};
use common::stored::{find_differences, volumes};
use common::vhdx::Harness;
use common::vhdx::disks::Disk;

/// After this time no other backup starts. One takes about 15 s.
const LIMIT: Duration = Duration::from_secs(210);
/// Of the file that is written to on each volume, and of each write.
const LIVE_LEN: u64 = 4 << 20;
const WRITE_LEN: usize = 64 << 10;
const PAUSE: Duration = Duration::from_millis(50);

/// What happens to the volumes around a backup.
#[derive(Debug, Clone, Copy)]
struct Round {
    number: usize,
    /// They are opened right before it, as in the run that failed.
    is_opened: bool,
    /// Files on them are written to while it runs, so that Windows has to keep old content.
    is_written: bool,
}

impl Round {
    const fn new(number: usize) -> Self {
        Self {
            number,
            is_opened: number.is_multiple_of(2),
            is_written: number % 4 >= 2,
        }
    }
}

#[test]
fn repeated_backups_equal_their_snapshots() {
    let started = Instant::now();
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_sized("repeated", 3, 512).unwrap();
    vhdx.attach().unwrap();
    let disk = Disk::of(&vhdx).unwrap();
    for fixture in [V1, V3] {
        fixture.make(&disk);
    }
    let roots = disk.roots();
    let files: Vec<_> = roots.iter().map(|root| root.join("live")).collect();
    for path in &files {
        let mut file = File::create_new(path).unwrap();
        file.write_all(&random(7, LIVE_LEN as usize)).unwrap();
        file.sync_all().unwrap();
    }
    let number = vhdx.disk_number().unwrap();
    let rounds = (0..).map(Round::new);
    let rounds = rounds.take_while(|_| started.elapsed() < LIMIT);
    let results: Vec<_> = rounds
        .map(|round| (round, run(round, number, &roots, &files)))
        .collect();
    println!("{} backups in {:?}", results.len(), started.elapsed());
    let wrong: Vec<_> = results.iter().filter(|(_, count)| *count > 0).collect();
    assert!(wrong.is_empty(), "differences: {wrong:?}");
}

/// Returns the number of differences.
fn run(round: Round, disk: u32, roots: &[PathBuf], files: &[PathBuf]) -> usize {
    println!("{round:?}");
    let folder = Folder::new(&format!("repeated-{}", round.number));
    let repository = new_repository(folder.path());
    if round.is_opened {
        print_boot_sectors(roots);
    }
    let (report, references) = thread::scope(|scope| {
        // Dropped at the end, also by a panic, which ends the thread.
        let (_running, is_over) = mpsc::channel::<()>();
        if round.is_written {
            scope.spawn(move || write_until(&is_over, files));
        }
        back_up_with_references(disk, &repository, folder.path())
    });
    let manifest = repository.manifest(&report.backup_id).unwrap();
    let volumes = volumes(manifest.content());
    assert_eq!(volumes.len(), references.len());
    let pairs = volumes.iter().zip(&references);
    let counts = pairs.map(|(stream, it)| find_differences(&repository, stream, it).len());
    let count = counts.sum();
    println!("{round:?}: {count} differences");
    count
}

/// Writes something new to each file in turn, until the other side of the channel is gone.
fn write_until(is_over: &Receiver<()>, files: &[PathBuf]) {
    let open = |path| OpenOptions::new().write(true).open(path).unwrap();
    let mut files: Vec<File> = files.iter().map(open).collect();
    // Not in order, so that the places in the shadow storage differ from those in the file.
    let offsets = (0..).map(|step: u64| step * 5 * WRITE_LEN as u64 % LIVE_LEN);
    for (step, offset) in (0..).zip(offsets) {
        for file in &mut files {
            file.seek(SeekFrom::Start(offset)).unwrap();
            file.write_all(&random(step + 1000, WRITE_LEN)).unwrap();
            file.sync_data().unwrap();
        }
        if is_over.recv_timeout(PAUSE) != Err(RecvTimeoutError::Timeout) {
            return;
        }
    }
}
