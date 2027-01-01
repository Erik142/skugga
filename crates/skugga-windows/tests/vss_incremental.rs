//! A second backup of the same volume stores only what changed. The disks are images of the
//! harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use common::fixtures::{Fixture, random};
use common::folder::Folder;
use common::reader::Reference;
use common::reference::ReferenceCopy;
use common::run::{back_up_with_references, new_repository};
use common::stored::{expect_equal, volumes};
use common::vhdx::disks::Disk;
use common::vhdx::{Harness, Vhdx};
use skugga_engine::report::Report;
use skugga_repo::Repository;

const MIB: usize = 1 << 20;

/// The chunks of two reference copies.
struct Changed {
    /// Those that differ. A second backup may store these.
    differing: u64,
    /// Those that are equal, but have a unit of shadow storage that Windows wrote to while a
    /// snapshot existed. They are only printed, because they could explain a further blob: what the
    /// backup read there is not known.
    unsteady: u64,
}

fn compare(first: &ReferenceCopy, second: &ReferenceCopy, chunk_size: u32) -> Changed {
    assert_eq!(first.shape(), second.shape());
    let len = first.shape().len;
    let starts = (0..len).step_by(chunk_size as usize);
    let chunks = starts.map(|start| start..len.min(start + u64::from(chunk_size)));
    let differs = |chunk: &Range<u64>| {
        let bytes = usize::try_from(chunk.end - chunk.start).unwrap();
        first.read(chunk.start, bytes) != second.read(chunk.start, bytes)
    };
    let (differing, equal): (Vec<_>, Vec<_>) = chunks.partition(differs);
    let is_unsteady = |chunk: &&Range<u64>| {
        let mut units = first.units_of(chunk);
        units.any(|unit| first.is_unsteady(unit) || second.is_unsteady(unit))
    };
    Changed {
        differing: differing.len() as u64,
        unsteady: equal.iter().filter(is_unsteady).count() as u64,
    }
}

/// A disk with one volume, and its backups.
struct Backups<'a> {
    disk: u32,
    root: PathBuf,
    repository: &'a Repository,
    folder: &'a Path,
}

impl<'a> Backups<'a> {
    fn new(vhdx: &Vhdx, repository: &'a Repository, folder: &'a Path) -> Self {
        vhdx.attach().unwrap();
        let disk = Disk::of(vhdx).unwrap();
        let fixture = Fixture {
            mib: None,
            ..Fixture::new(4096)
        };
        fixture.make(&disk);
        Self {
            disk: vhdx.disk_number().unwrap(),
            root: disk.root().unwrap(),
            repository,
            folder,
        }
    }

    /// `name` is another one for each backup.
    fn back_up(&self, name: &str) -> (Report, Reference) {
        let folder = self.folder.join(name);
        fs::create_dir(&folder).unwrap();
        let (report, mut references) = back_up_with_references(self.disk, self.repository, &folder);
        assert_eq!(references.len(), 1);
        (report, references.remove(0))
    }

    /// Whether a backup holds what was in its snapshot.
    fn expect_content(&self, (report, reference): &(Report, Reference)) {
        let manifest = self.repository.manifest(&report.backup_id).unwrap();
        let [volume] = volumes(manifest.content())[..] else {
            panic!("one volume was expected");
        };
        expect_equal(self.repository, volume, reference);
    }

    /// Backs up, lets `meanwhile` run, and backs up again. Returns the report of the second backup.
    /// Panics if that stored more than what changed, or if one of both has another content than its
    /// snapshot.
    fn run_twice(&self, meanwhile: impl FnOnce(&Path)) -> Report {
        let first = self.back_up("first");
        meanwhile(&self.root);
        let second = self.back_up("second");
        let chunk_size = self.repository.chunk_size();
        let new = second.0.new_chunks;
        let Changed {
            differing,
            unsteady,
        } = compare(&first.1.copy, &second.1.copy, chunk_size);
        println!("{differing} chunks of {chunk_size} bytes differ, {new} new data blobs");
        println!("{unsteady} equal chunks have shadow storage that changed");
        assert!(new <= differing);
        assert!(second.0.reused_chunks > 0);
        self.expect_content(&first);
        self.expect_content(&second);
        second.0
    }
}

/// How much [`change`] adds, in a file of its own.
const ADDED: usize = 8 * MIB;

fn change(root: &Path) {
    let mut file = File::options()
        .write(true)
        .open(root.join("random"))
        .unwrap();
    file.seek(SeekFrom::Start(5 * MIB as u64 + 1)).unwrap();
    file.write_all(&random(7, MIB)).unwrap();
    file.sync_all().unwrap();
    let mut added = File::create_new(root.join("added")).unwrap();
    added.write_all(&random(8, ADDED)).unwrap();
    added.sync_all().unwrap();
    fs::remove_dir_all(root.join("folder")).unwrap();
}

/// AC-09.
#[test]
fn second_run_stores_only_changed_chunks() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_sized("changed", 1, 512).unwrap();
    let folder = Folder::new("changed");
    let repository = new_repository(folder.path());
    let report = Backups::new(&vhdx, &repository, folder.path()).run_twice(change);
    // No two chunks of the new file are equal.
    let added = ADDED as u64 / u64::from(repository.chunk_size());
    assert!(report.new_chunks >= added, "{} new", report.new_chunks);
}

/// AC-10. What a run stores although nobody wrote is what Windows itself changed, also for the
/// snapshots. The numbers are in the log of CI, which shows the output of these tests also if they
/// pass.
#[test]
fn run_without_changes_is_measured() {
    const IDLE: Duration = Duration::from_secs(60);
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_sized("idle", 1, 512).unwrap();
    let folder = Folder::new("idle");
    let repository = new_repository(folder.path());
    let backups = Backups::new(&vhdx, &repository, folder.path());
    let report = backups.run_twice(|_| thread::sleep(IDLE));
    let (new, stored) = (report.new_chunks, report.new_stored_bytes);
    println!("nothing was written for {IDLE:?}: {new} new data blobs, {stored} bytes stored");
}
