//! What Windows still holds in memory for a volume, when its disk is restored: it must not land on
//! the restored disk. Windows removes the volumes some time after the disk was taken offline. The disk
//! is an image of the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "../../skugga-engine/tests/support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "../../skugga-engine/tests/support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "../../skugga-engine/tests/support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "../../skugga-engine/tests/support/ntfs_volume.rs"]
mod ntfs_volume;
#[path = "../../skugga-engine/tests/support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "common/synthetic.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod synthetic;

use std::cell::Cell;
use std::fs::File;
use std::io::{Seek, Write};
use std::thread;
use std::time::Duration;

use common::device::Device;
use common::evidence::lines;
use common::folder::Folder;
use common::reference::RawVolume;
use common::restoring::{Asked, back_up, restore_to};
use common::run::new_repository;
use common::vhdx::disks::{Disk, Kind};
use common::vhdx::volumes::{FileSystem, NewVolume};
use common::vhdx::{Harness, Vhdx};
use skugga_engine::progress::{Phase, Progress};
use skugga_engine::source::MemorySource;

const SECTOR: usize = 512;
const MIB: usize = 1 << 20;
/// The size of a disk of `Harness::create`.
const DISK: usize = 64 * MIB;
/// In sectors. A quarter of the disk.
const FILE: usize = 16 * MIB / SECTOR;
/// Windows writes what it holds in memory within a few seconds.
const QUIET: Duration = Duration::from_secs(10);

/// The file with sectors that differ from each other, and from those of other versions.
fn file_content(version: u8) -> Vec<u8> {
    let sector = |index: usize| {
        let mut sector = [version; SECTOR];
        sector[..8].copy_from_slice(&index.to_le_bytes());
        sector
    };
    (0..FILE).flat_map(sector).collect()
}

/// Which sector of which version of the file this is. Zeros are none.
fn in_file(sector: &[u8]) -> Option<(usize, u8)> {
    let (index, rest) = sector.split_first_chunk()?;
    let version = rest[0];
    let is_one = rest.iter().all(|&byte| byte == version);
    let index = usize::from_le_bytes(*index);
    (is_one && version > 0 && index < FILE).then_some((index, version))
}

/// Replaces the content, which needs no new clusters if the file has it already.
fn write(mut file: &File, version: u8) {
    file.rewind().unwrap();
    file.write_all(&file_content(version)).unwrap();
}

/// The sectors of the disk that have this version of the file, in the order of the file. Empty places
/// are not on the disk.
fn places(disk: u32, version: u8) -> Vec<Option<usize>> {
    let mut places = vec![None; FILE];
    for (at, sector) in Device::disk(disk).read(0, DISK).chunks(SECTOR).enumerate() {
        match in_file(sector) {
            Some((index, found)) if found == version => places[index] = Some(at),
            _ => {}
        }
    }
    places
}

/// A line for each group of sectors that are not as in the image.
fn differences(disk: u32, image: &[u8]) -> String {
    let found = Device::disk(disk).read(0, DISK);
    let pairs = (0..).zip(found.chunks(SECTOR).zip(image.chunks(SECTOR)));
    let different = pairs.filter(|(_, (found, expected))| found != expected);
    lines(different.map(|(at, (found, _))| {
        let text = match in_file(found) {
            Some((_, version)) => format!("version {version} of the file"),
            None => "something else".to_owned(),
        };
        (at, text)
    }))
}

/// A file on a new NTFS volume, which stays open. All of it is on the disk, in version 2.
fn open_file(vhdx: &Vhdx) -> File {
    let volume = NewVolume {
        start_mib: None,
        mib: None,
        file_system: FileSystem::Ntfs { cluster_size: 4096 },
    };
    let disk = Disk::of(vhdx).unwrap();
    disk.change(Kind::AddVolume(volume)).unwrap();
    let number = vhdx.disk_number().unwrap();
    let file = File::create_new(disk.root().unwrap().join("open.bin")).unwrap();
    write(&file, 1);
    file.sync_all().unwrap();
    let first = places(number, 1);
    assert!(first.iter().all(Option::is_some), "not all is on the disk");
    // What is written later goes to the same sectors, and is seen there once it is written.
    write(&file, 2);
    file.sync_all().unwrap();
    assert!(places(number, 2) == first, "the file was moved");
    file
}

/// Disk-restore FR-08.
#[test]
fn unwritten_data_of_an_open_file_does_not_land_on_the_restored_disk() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("cached").unwrap();
    vhdx.attach().unwrap();
    let number = vhdx.disk_number().unwrap();
    let folder = Folder::new("cached");
    let repository = new_repository(folder.path());
    // Every sector of the disk is restored, so also all of the file.
    let image = synthetic::filled(DISK).bytes;
    let backup = back_up(&MemorySource::new(image.clone()), &repository);
    // Closed before the image is detached, also if the test fails.
    let file = open_file(&vhdx);

    // The last event before the disk is taken offline.
    let unwritten = Cell::new(None);
    let write_late = |progress: Progress| {
        let is_checked = progress.phase == Phase::Check && progress.done == progress.total;
        if is_checked && unwritten.get().is_none() {
            write(&file, 3);
            unwritten.set(Some(places(number, 2).iter().flatten().count()));
        }
    };
    restore_to(&repository, &backup, number, &write_late).unwrap();
    println!("{unwritten:?} of {FILE} sectors were only in memory");
    assert!(unwritten.get() > Some(0), "Windows had written all of it");

    thread::sleep(QUIET);
    let waited = differences(number, &image);
    println!("writing the rest of the file: {:?}", file.sync_all());
    drop(file);
    thread::sleep(QUIET);
    let closed = differences(number, &image);
    // Both, so that one run shows everything.
    assert!(
        waited.is_empty() && closed.is_empty(),
        "after a while:{waited}\nafter the file was closed:{closed}"
    );
    let asked = Asked {
        disk: number,
        folder: folder.path(),
    };
    // Windows writes to the volumes of a disk that is online.
    assert!(asked.is_offline());
}
