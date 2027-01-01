//! A second backup of the same volume stores only what changed. The disks are images of the
//! harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use common::compare::{ChangedChunks, changed_chunks};
use common::fixtures::{Fixture, random};
use common::folder::Folder;
use common::reader::Reference;
use common::run::{back_up_with_references, new_repository};
use common::stored::{expect_equal, volumes};
use common::vhdx::disks::Disk;
use common::vhdx::{Harness, Vhdx};
use skugga_engine::report::Report;
use skugga_repo::Repository;

const MIB: usize = 1 << 20;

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
    /// Panics if that stored more than what changed and what has shadow storage, or if one of both has another content than its
    /// snapshot.
    fn run_twice(&self, meanwhile: impl FnOnce(&Path)) -> Report {
        let first = self.back_up("first");
        meanwhile(&self.root);
        let second = self.back_up("second");
        let chunk_size = self.repository.chunk_size();
        let new = second.0.new_chunks;
        let ChangedChunks {
            differing,
            shadow_storage,
        } = changed_chunks(&first.1.copy, &second.1.copy, chunk_size);
        println!("{differing} chunks of {chunk_size} bytes differ, {new} new data blobs");
        println!("{shadow_storage} equal chunks have shadow storage and count as differing");
        assert!(new <= differing + shadow_storage);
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
