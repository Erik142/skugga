//! A disk that was restored from a backup of real volumes, against their snapshots. The disks are
//! images of the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::time::Instant;

use common::compare_disk::compare_restored;
use common::device::Device;
use common::evidence::{likeness, lines};
use common::folder::Folder;
use common::reader::Reference;
use common::reference::RawVolume;
use common::restoring::Asked;
use common::round_trip::{GIB, restore_snapshots};
use common::run::new_repository;
use common::vhdx::Harness;
use skugga_format::manifest::RawExtent;

/// How many wrong clusters of a volume a failed test looks at.
const EXPLAINED: usize = 1000;

/// Disk-restore AC-01.
#[test]
fn restored_disk_equals_the_snapshot() {
    let harness = Harness::start().unwrap();
    let source = harness.create_sized("original", GIB, 512).unwrap();
    let target = harness.create_sized("restored", GIB, 512).unwrap();
    let folder = Folder::new("restored-content");
    let repository = new_repository(folder.path());
    let (backup, references) = restore_snapshots(&source, &target, &repository, folder.path());

    let number = target.disk_number().unwrap();
    let asked = Asked {
        disk: number,
        folder: folder.path(),
    };
    // Windows writes to the volumes of a disk that is online.
    assert!(asked.is_offline());
    let disk = Device::disk(number);
    let manifest = repository.manifest(&backup).unwrap();
    expect_tables(&disk, &manifest.content().raw_extents);
    // All of them, so that one run shows every wrong volume.
    let wrong: Vec<_> = references.iter().map(|it| wrong_units(&disk, it)).collect();
    assert_eq!(wrong, [0; 3], "wrong clusters of each volume");
    assert!(asked.is_offline());
}

fn expect_tables(disk: &Device, extents: &[RawExtent]) {
    assert_eq!(extents.len(), 2);
    for extent in extents {
        let found = disk.read(extent.offset, extent.bytes.len());
        assert!(found == extent.bytes, "{:?}", extent.role);
    }
}

/// Prints what is known about them, and how many clusters of shadow storage were skipped.
fn wrong_units(disk: &Device, reference: &Reference) -> usize {
    let started = Instant::now();
    let (volume, copy) = (&reference.volume, &reference.copy);
    let read = |offset: u64, len: usize| disk.read(volume.offset + offset, len);
    let compared = compare_restored(copy, read);
    println!(
        "{:?}, {} units used: {} wrong, {} clusters of shadow storage have other content, \
         skipped; compared in {:?}",
        copy.shape(),
        copy.used_units(),
        compared.wrong.len(),
        compared.skipped,
        started.elapsed()
    );
    let units = &compared.wrong[..compared.wrong.len().min(EXPLAINED)];
    if !units.is_empty() {
        // Only for the message: nothing is skipped because of who owns it now.
        let owners = Device::volume(&volume.name).owners(units);
        let say = |&unit: &u64| {
            let place = copy.place(unit);
            let found = read(
                place.start,
                usize::try_from(place.end - place.start).unwrap(),
            );
            let expected = copy.first(unit);
            let backed_up = reference.seen.get(&unit).unwrap_or(&expected);
            let found = likeness(&found, &[("what the backup read", backed_up)]);
            let owner = owners.iter().find(|(it, _)| *it == unit);
            let owner = owner.map_or("no file", |(_, owner)| owner);
            let expected = likeness(&expected, &[]);
            (
                unit,
                format!("found {found}; expected {expected}; of {owner}"),
            )
        };
        println!("{volume:?}:{}", lines(units.iter().map(say)));
    }
    compared.wrong.len()
}
