//! Real volumes that are backed up through snapshots and restored to another disk.

use std::path::Path;
use std::time::Instant;

use skugga_engine::progress::Progress;
use skugga_format::header::ObjectId;
use skugga_repo::Repository;

use super::files::read_files;
use super::fixtures::{Fixture, V1, V2, V3};
use super::reader::Reference;
use super::restoring::{Asked, fill, restore_to};
use super::run::back_up_with_references;
use super::vhdx::Vhdx;
use super::vhdx::disks::{Disk, Kind};

/// The size of both disks.
pub const GIB: u32 = 10;
/// The volumes of vss-backup, on a smaller disk, because filling it and restoring to it takes most of
/// the time. V2 cannot be much smaller: what is free of it has to hold the snapshot.
const FIXTURES: [Fixture; 3] = [
    V1,
    Fixture {
        mib: Some(8 << 10),
        ..V2
    },
    Fixture { mib: None, ..V3 },
];

/// Makes the volumes on `source`, and restores a backup of it to `target`, which was full of other
/// data. Neither is attached yet. Returns what the snapshots held, in the order of the volumes.
pub fn restore_snapshots(
    source: &Vhdx,
    target: &Vhdx,
    repository: &Repository,
    folder: &Path,
) -> (ObjectId, Vec<Reference>) {
    source.attach().unwrap();
    let disk = Disk::of(source).unwrap();
    for fixture in FIXTURES {
        fixture.make(&disk);
    }
    let number = source.disk_number().unwrap();
    let (report, references) = back_up_with_references(number, repository, folder);
    assert_eq!(references.len(), FIXTURES.len());
    for (reference, fixture) in references.iter().zip(&FIXTURES) {
        let shape = reference.copy.shape();
        assert_eq!(shape.cluster_size, u64::from(fixture.cluster_size));
        assert!(reference.files.len() > 5, "{:?}", reference.files);
    }

    target.attach().unwrap();
    let number = target.disk_number().unwrap();
    let started = Instant::now();
    fill(repository, number, 0xFF);
    println!("filled in {:?}", started.elapsed());
    restore_to(repository, &report.backup_id, number, &|_: Progress| {}).unwrap();
    (report.backup_id, references)
}

/// Brings a restored disk online. Windows has to mount a volume for each reference, with the files
/// of its snapshot, and `chkdsk` has to find nothing. No disk with the same identity may be
/// attached. `folder` is that of the test.
pub fn expect_accepted(target: &Vhdx, folder: &Path, references: &[Reference]) {
    let disk = Disk::of(target).unwrap();
    disk.change(Kind::Online).unwrap();
    let asked = Asked {
        disk: target.disk_number().unwrap(),
        folder,
    };
    let volumes = asked.ntfs_volumes(references.len());
    assert_eq!(volumes.len(), references.len());

    // Every volume is checked before the first assertion, so that one run shows all results.
    let results: Vec<_> = volumes
        .iter()
        .map(|volume| {
            let files = read_files(&volume.root());
            let checked = disk.change(Kind::CheckVolume(volume));
            println!("{volume:?}: {} files, check: {checked:?}", files.len());
            (files, checked)
        })
        .collect();
    for ((files, checked), reference) in results.into_iter().zip(references) {
        assert_eq!(files, reference.files);
        checked.unwrap();
    }
}
