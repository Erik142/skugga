//! Each incremental backup of a volume restores its own moment. The disks are images of the
//! harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::slice;

use common::fixtures::{Fixture, random};
use common::folder::Folder;
use common::reader::Reference;
use common::restoring::restore_to;
use common::round_trip::expect_accepted;
use common::run::{back_up_with_references, new_repository};
use common::vhdx::disks::Disk;
use common::vhdx::{Harness, Vhdx};
use skugga_engine::progress::Progress;
use skugga_engine::report::Report;
use skugga_repo::Repository;

const MIB: usize = 1 << 20;

fn write_new(path: &Path, content: &[u8]) {
    let mut file = File::create_new(path).unwrap();
    file.write_all(content).unwrap();
    file.sync_all().unwrap();
}

fn overwrite(path: &Path, at: usize, content: &[u8]) {
    let mut file = File::options().write(true).open(path).unwrap();
    file.seek(SeekFrom::Start(at as u64)).unwrap();
    file.write_all(content).unwrap();
    file.sync_all().unwrap();
}

fn second_changes(root: &Path) {
    overwrite(&root.join("random"), 5 * MIB + 1, &random(7, MIB));
    write_new(&root.join("added"), &random(8, 8 * MIB));
    fs::remove_dir_all(root.join("folder")).unwrap();
}

fn third_changes(root: &Path) {
    overwrite(&root.join("random"), 20 * MIB + 1, &random(9, MIB));
    fs::rename(root.join("added"), root.join("renamed")).unwrap();
    fs::remove_file(root.join("compressed")).unwrap();
    write_new(&root.join("last"), &random(10, MIB));
}

/// Backs up a disk with one volume three times, with changes in between. The disk has 1 GiB, so
/// that the volume has room for a snapshot, and little has to be restored.
fn back_up_moments(
    source: &Vhdx,
    repository: &Repository,
    folder: &Path,
) -> Vec<(Report, Reference)> {
    source.attach().unwrap();
    let disk = Disk::of(source).unwrap();
    let fixture = Fixture {
        mib: None,
        ..Fixture::new(4096)
    };
    fixture.make(&disk);
    let root = disk.root().unwrap();
    let number = source.disk_number().unwrap();
    let changes: [fn(&Path); 3] = [|_| {}, second_changes, third_changes];
    let back_up = |(moment, change): (usize, fn(&Path))| {
        change(&root);
        // For the copy of this snapshot.
        let folder = folder.join(moment.to_string());
        fs::create_dir(&folder).unwrap();
        let (report, mut references) = back_up_with_references(number, repository, &folder);
        assert_eq!(references.len(), 1);
        (report, references.remove(0))
    };
    changes.into_iter().enumerate().map(back_up).collect()
}

/// Every backup but the first builds on what is stored. The files differ between any two moments,
/// because a restore of the wrong one would not be noticed otherwise.
fn expect_incrementals(moments: &[(Report, Reference)]) {
    for (at, (report, reference)) in moments.iter().enumerate().skip(1) {
        assert!(report.reused_chunks > 0, "{report:?}");
        for (_, earlier) in &moments[..at] {
            assert_ne!(reference.files, earlier.files);
        }
    }
}

/// Disk-restore AC-03.
#[test]
fn each_incremental_backup_restores_its_own_moment() {
    let harness = Harness::start().unwrap();
    let source = harness.create_sized("original", 1, 512).unwrap();
    let target = harness.create_sized("restored", 1, 512).unwrap();
    let folder = Folder::new("restored-moments");
    let repository = new_repository(folder.path());
    let moments = back_up_moments(&source, &repository, folder.path());
    expect_incrementals(&moments);

    // Windows would change the identity of the second of two equal disks.
    source.detach().unwrap();
    target.attach().unwrap();
    let number = target.disk_number().unwrap();
    // The same target each time, which is online again after the first one.
    for (report, reference) in &moments {
        restore_to(&repository, &report.backup_id, number, &|_: Progress| {}).unwrap();
        expect_accepted(&target, folder.path(), slice::from_ref(reference));
    }
}
