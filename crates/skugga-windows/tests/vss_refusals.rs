//! What a disk backup refuses, leaves out, or stores in full. The disks are images of the harness,
//! which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::fs::{self, File};
use std::sync::Arc;

use common::fixtures::Fixture;
use common::folder::Folder;
use common::reader::ReferenceReader;
use common::run::{
    Run, back_up, back_up_during, expect_no_backup, new_repository, other_warnings, watched,
};
use common::stored::expect_equal;
use common::vhdx::disks::{Disk, Kind};
use common::vhdx::volumes::{FileSystem, NewVolume};
use common::vhdx::{Harness, Vhdx};
use skugga_engine::Error;
use skugga_engine::disk::{BitLocker, SourceDisk};
use skugga_engine::report::{Report, Warning};
use skugga_format::header::ObjectId;
use skugga_format::manifest::{Encryption, Stream, StreamContent};
use skugga_os::VolumeExtent;
use skugga_repo::Repository;
use skugga_windows::{Devices, VssSnapshots, WindowsDisk};

/// Of 1 GiB, with files.
const VOLUME: Fixture = Fixture::new(4096);

fn attached<'a>(harness: &'a Harness, name: &str) -> Vhdx<'a> {
    let vhdx = harness.create_sized(name, 2, 512).unwrap();
    vhdx.attach().unwrap();
    vhdx
}

fn streams(repository: &Repository, backup: &ObjectId) -> Vec<Stream> {
    let manifest = repository.manifest(backup).unwrap();
    manifest.content().streams.clone()
}

/// The only stream with content.
fn stored(repository: &Repository, report: &Report) -> Stream {
    let mut streams = streams(repository, &report.backup_id);
    streams.retain(|stream| stream.content != StreamContent::NotStored);
    assert_eq!(streams.len(), 1);
    streams.remove(0)
}

/// Makes a volume with FAT32, and returns where it is.
fn add_fat(disk: &Disk) -> VolumeExtent {
    let fat = NewVolume {
        start_mib: None,
        mib: Some(200),
        file_system: FileSystem::Fat32,
    };
    disk.change(Kind::AddVolume(fat)).unwrap();
    let root = disk.root().unwrap();
    fs::write(root.join("file"), "content").unwrap();
    let name = root.to_str().unwrap().trim_end_matches('\\');
    let volume = File::open(name).unwrap();
    skugga_os::volume_extents(&volume).unwrap().remove(0)
}

/// AC-12.
#[test]
fn excluded_partition_is_recorded_without_content() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness, "excluded");
    let disk = Disk::of(&vhdx).unwrap();
    let place = add_fat(&disk);
    VOLUME.make(&disk);
    let folder = Folder::new("excluded");
    let repository = new_repository(folder.path());
    let devices = Devices::default();
    let run = Run {
        devices: &devices,
        disk: vhdx.disk_number().unwrap(),
        snapshots: &VssSnapshots::new(&devices),
        repository: &repository,
    };

    let refused = run.start(&[]).unwrap_err();
    println!("{refused}");
    let Error::UnsupportedPartition { partition, what } = refused else {
        panic!("{refused:?}");
    };
    assert!(what.contains("--exclude"), "{what}");
    expect_no_backup(&repository);

    let report = run.start(&[partition]).unwrap();
    let expected = Warning::PartitionExcluded { partition };
    assert_eq!(other_warnings(&report), [&expected]);
    let streams = streams(&repository, &report.backup_id);
    let excluded = streams.iter().find(|it| it.partition_number == partition);
    let excluded = excluded.unwrap();
    assert_eq!(excluded.first_lba * 512, place.offset);
    assert_eq!(excluded.len, place.len);
    assert_eq!(excluded.content, StreamContent::NotStored);
    assert!(excluded.map_ids.is_empty());
    assert_eq!(
        stored(&repository, &report).content,
        StreamContent::UsedUnits
    );
}

/// AC-14.
#[test]
fn changed_partition_table_creates_no_backup() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness, "table");
    let disk = Disk::of(&vhdx).unwrap();
    VOLUME.make(&disk);
    let number = vhdx.disk_number().unwrap();
    let folder = Folder::new("table");
    let repository = new_repository(folder.path());
    let devices = Devices::default();

    let result = back_up_during(&devices, number, &repository, |_| {
        let added = NewVolume {
            start_mib: None,
            mib: Some(300),
            file_system: FileSystem::Ntfs { cluster_size: 4096 },
        };
        disk.change(Kind::AddVolume(added)).unwrap();
    });

    assert_eq!(disk.roots().len(), 2, "nothing was added");
    let Err(Error::Source { source, .. }) = result else {
        panic!("{result:?}");
    };
    // Not a read that failed.
    let reason = source.to_string();
    assert_eq!(reason, "the partition table changed during the run");
    expect_no_backup(&repository);
}

/// AC-24. The free space is compared too, which the other tests do not look at.
#[test]
fn dirty_volume_is_stored_in_full() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness, "dirty");
    let disk = Disk::of(&vhdx).unwrap();
    VOLUME.make(&disk);
    disk.change(Kind::SetDirty).unwrap();
    let folder = Folder::new("dirty");
    let repository = new_repository(folder.path());
    let devices = Devices::default();
    let reader = Arc::new(ReferenceReader::of_all_sectors(&devices, folder.path()));
    let run = Run {
        devices: &devices,
        disk: vhdx.disk_number().unwrap(),
        snapshots: &watched(&devices, reader.clone()),
        repository: &repository,
    };

    let report = run.start(&[]).unwrap();

    let volume = stored(&repository, &report);
    let expected = Warning::AllSectorsStored {
        partition: volume.partition_number,
        reason: "the volume is marked as dirty",
    };
    assert_eq!(other_warnings(&report), [&expected]);
    assert_eq!(volume.content, StreamContent::AllSectors);
    assert_eq!(report.used_bytes, volume.len);
    let references = reader.take_references();
    assert_eq!(references.len(), 1);
    expect_equal(&repository, &volume, &references[0]);
}

/// The only part of the questions about BitLocker that a hosted runner can show: no volume there is
/// encrypted.
#[test]
fn volume_without_bitlocker_is_not_refused() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness, "bitlocker");
    VOLUME.make(&Disk::of(&vhdx).unwrap());
    let number = vhdx.disk_number().unwrap();
    let devices = Devices::default();
    let description = WindowsDisk::open(&devices, number).unwrap().describe();
    let [volume] = &description.unwrap().volumes[..] else {
        panic!("one volume was expected");
    };
    assert_eq!(volume.bitlocker, BitLocker::Off);

    let folder = Folder::new("bitlocker");
    let repository = new_repository(folder.path());
    let report = back_up(&devices, number, &VssSnapshots::new(&devices), &repository);
    let volume = stored(&repository, &report);
    assert_eq!(volume.encryption, Encryption::None);
    assert_eq!(volume.content, StreamContent::UsedUnits);
}
