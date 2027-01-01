//! Disks with several volumes, of the kinds that the tests of a backup need.

#[cfg(windows)]
use std::fs::{self, File};
#[cfg(windows)]
use std::path::Path;

use super::fake::{Setup, volume_of};
use super::ntfs;
use super::vhdx::disks::{Disk, Kind};
#[cfg(windows)]
use super::vhdx::volumes::{FileSystem, NewVolume};
#[cfg(windows)]
use super::vhdx::{Harness, Vhdx, windows_disks};

/// The volumes that the tests of a backup need. Asks each about itself, for reading only.
#[cfg(windows)]
#[test]
fn harness_makes_the_volumes_of_the_tests() {
    let harness = Harness::start().unwrap();
    let image = harness.create_sized("volumes", 1, 512).unwrap();
    let fat = NewVolume {
        start_mib: None,
        mib: None,
        file_system: FileSystem::Fat32,
    };
    let volumes = [
        ntfs(Some(300), 512),
        ntfs(Some(300), 4096),
        ntfs(Some(200), 65536),
        fat,
    ];
    check_volumes(&image, 512, &volumes);
    let image = harness.create_sized("sectors", 1, 4096).unwrap();
    check_volumes(&image, 4096, &[ntfs(None, 4096)]);
}

#[cfg(windows)]
fn check_volumes(image: &Vhdx, sector_size: u32, volumes: &[NewVolume]) {
    image.attach().unwrap();
    let disk = Disk::of(image).unwrap();
    for new in volumes {
        disk.change(Kind::AddVolume(*new)).unwrap();
    }

    let number = image.disk_number().unwrap();
    let existing = windows_disks::existing_disks().unwrap();
    assert_eq!(skugga_os::disk::numbers().unwrap(), existing);
    let handle = windows_disks::open_disk(number).unwrap();
    let geometry = skugga_os::disk::geometry(&handle).unwrap();
    let physical = skugga_os::disk::physical_sector_size(&handle).unwrap();
    let layout = skugga_os::disk::layout(&handle).unwrap();
    println!("disk {number}: {geometry:?}, physical {physical}, {layout:?}");
    assert_eq!((geometry.sector_size, physical), (sector_size, sector_size));
    assert!(layout.guid.is_some(), "no GPT");

    let roots = disk.roots();
    assert_eq!(roots.len(), volumes.len());
    let mut end = 0;
    for (root, new) in roots.iter().zip(volumes) {
        let extent = check_volume(root, new);
        assert!(extent.disk == number && extent.offset >= end, "{extent:?}");
        end = extent.offset + extent.len;
    }
    assert!(end <= geometry.size);
}

/// Returns where the volume is.
#[cfg(windows)]
fn check_volume(root: &Path, new: &NewVolume) -> skugga_os::VolumeExtent {
    let file = root.join("file");
    fs::write(&file, "content").unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"content");

    // Without the backslash it is the volume, and not its root folder.
    let name = root.to_str().unwrap().trim_end_matches('\\');
    let volume = File::open(name).unwrap();
    let ntfs = skugga_os::ntfs_volume(&volume);
    let file_system = skugga_os::file_system(name).unwrap().unwrap();
    println!("{new:?}: {file_system}, {ntfs:?}");
    match new.file_system {
        FileSystem::Ntfs { cluster_size } => {
            assert_eq!(file_system, "NTFS");
            assert_eq!(ntfs.unwrap().cluster_size, cluster_size);
        }
        FileSystem::Fat32 => {
            assert_eq!(file_system, "FAT32");
            assert!(ntfs.is_err());
        }
    }
    let [extent] = skugga_os::volume_extents(&volume).unwrap()[..] else {
        panic!("{name} is not in one piece");
    };
    assert_eq!(skugga_os::volume_length(&volume).unwrap(), extent.len);
    if let Some(mib) = new.mib {
        assert_eq!(extent.len, u64::from(mib) << 20);
    }
    extent
}

#[test]
fn further_volumes_are_added_to_the_disk() {
    let setup = Setup::new();
    let image = setup.harness.create_sized("image", 2, 4096).unwrap();
    image.attach().unwrap();
    let disk = Disk::of(&image).unwrap();
    assert!(disk.roots().is_empty());
    let expected = [5, 105, 205].map(|number| volume_of(number).root());
    for count in 1..=expected.len() {
        disk.change(Kind::AddVolume(ntfs(Some(64), 512))).unwrap();
        assert_eq!(disk.roots(), expected[..count]);
        assert_eq!(disk.root().unwrap(), expected[0]);
    }
    // The first change is of the first volume, and every volume has to be on the disk alone.
    disk.change(Kind::AssignLetter).unwrap();
    assert_eq!(setup.state.borrow().letters[1].1, volume_of(5));
    setup.state.borrow_mut().volumes[2].1 = vec![5, 0];
    let error = disk.change(Kind::RemoveLetter).unwrap_err();
    assert!(error.contains("is on [5, 0]"), "{error}");
}

#[test]
fn volume_that_a_disk_had_before_is_found() {
    let setup = Setup::new();
    let image = setup.attached_image();
    let disk = Disk::of(&image).unwrap();
    // The first one is partly on another disk.
    let volumes = [(volume_of(105), vec![5, 0]), (volume_of(5), vec![5])];
    setup.state.borrow_mut().volumes.extend(volumes);
    assert_eq!(disk.find_root().unwrap(), volume_of(5).root());
}
