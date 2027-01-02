//! Backs up images in memory, restores to disks of the harness, and asks Windows about these.

use std::ops::Range;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use skugga_engine::Error;
use skugga_engine::backup::{BackupOptions, Control, backup};
use skugga_engine::progress::{Progress, ProgressSink};
use skugga_engine::report::RestoreReport;
use skugga_engine::restore::{DiskRestore, restore_to_disk};
use skugga_engine::source::MemorySource;
use skugga_engine::target_disk::TargetDisk;
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_windows::WindowsTarget;

use super::vhdx::names::VolumeName;
use super::vhdx::queries::{Partition, Query, is_offline, partitions_of};

/// How much [`fill`] writes at once.
const PIECE: usize = 1 << 20;
/// Windows may need a moment to find the partitions of a disk.
const LIMIT: Duration = Duration::from_secs(15);

pub fn back_up(image: &MemorySource, repository: &Repository) -> ObjectId {
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &CancelToken::default(),
    };
    let report = backup(image, repository, &BackupOptions::default(), &control).unwrap();
    println!("{report:?}");
    report.backup_id
}

/// With overwriting. `disk` is the number that the harness found.
pub fn restore_to(
    repository: &Repository,
    backup: &ObjectId,
    disk: u32,
    progress: &dyn ProgressSink,
) -> Result<RestoreReport, Error> {
    let to = DiskRestore {
        authorise: || WindowsTarget::authorise(disk, repository),
        overwrite: true,
        read_back: false,
        notice: &|description| println!("{description:?}"),
    };
    let control = Control {
        progress,
        cancel: &CancelToken::default(),
    };
    let result = restore_to_disk(repository, backup, to, &control);
    println!("{result:?}");
    result
}

/// Overwrites the whole disk, which is offline then.
pub fn fill(repository: &Repository, disk: u32, byte: u8) {
    let mut target = WindowsTarget::authorise(disk, repository).unwrap();
    target.take_offline().unwrap();
    let len = usize::try_from(target.describe().len).unwrap();
    let piece = vec![byte; PIECE];
    for start in (0..len).step_by(PIECE) {
        let piece = &piece[..PIECE.min(len - start)];
        target.write_at(start as u64, piece).unwrap();
    }
    target.flush().unwrap();
}

/// What Windows says about one disk.
pub struct Asked<'a> {
    pub disk: u32,
    /// For the output of the questions.
    pub folder: &'a Path,
}

impl Asked<'_> {
    pub fn is_offline(&self) -> bool {
        is_offline(&self.ask(Query::Disks), self.disk).unwrap()
    }

    /// The partitions in bytes, sorted. Waits until there are as many as expected, but not for long.
    pub fn partitions(&self, expected: usize) -> Vec<Range<usize>> {
        let found = self.wait_until(|found| found.len() == expected);
        let place = |it: &Partition| it.offset as usize..(it.offset + it.size) as usize;
        let mut places: Vec<_> = found.iter().map(place).collect();
        places.sort_by_key(|it| it.start);
        places
    }

    /// The volumes in which Windows finds NTFS, in their order on the disk. Waits as
    /// [`Self::partitions`] does.
    pub fn ntfs_volumes(&self, expected: usize) -> Vec<VolumeName> {
        let is_ntfs =
            |it: &Partition| it.volume.is_some() && it.file_system.as_deref() == Some("NTFS");
        let count = |found: &[Partition]| found.iter().filter(|it| is_ntfs(it)).count();
        let mut found = self.wait_until(|found| count(found) == expected);
        found.retain(is_ntfs);
        found.sort_by_key(|it| it.offset);
        found.into_iter().filter_map(|it| it.volume).collect()
    }

    /// Returns the last answer if the time is over.
    fn wait_until(&self, is_complete: impl Fn(&[Partition]) -> bool) -> Vec<Partition> {
        let started = Instant::now();
        let mut found = self.listed();
        while !is_complete(&found) && started.elapsed() < LIMIT {
            thread::sleep(Duration::from_millis(500));
            found = self.listed();
        }
        println!("after {:?}: {found:?}", started.elapsed());
        found
    }

    fn listed(&self) -> Vec<Partition> {
        partitions_of(&self.ask(Query::Partitions), self.disk).unwrap()
    }

    fn ask(&self, query: Query) -> String {
        let log = self.folder.join("query.log");
        query.run(&log, |name| std::env::var(name).ok()).unwrap()
    }
}
