//! A backup of a running disk against what the reference reader found in its snapshots. The disks
//! are images of the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::path::Path;
use std::time::Instant;

use common::device::Device;
use common::files::read_files;
use common::fixtures::{Fixture, V1, V2, V3};
use common::folder::Folder;
use common::reader::Reference;
use common::reference::RawVolume;
use common::run::{back_up, back_up_with_references, new_repository};
use common::stored::expect_equal;
use common::vhdx::disks::Disk;
use common::vhdx::{Harness, Vhdx};
use skugga_format::manifest::{
    Consistency, ExtentRole, ManifestContent, RawExtent, SourceKind, Stream, StreamContent,
};
use skugga_windows::{Devices, VssSnapshots};

/// AC-01. The volumes are on one disk, which is backed up once.
#[test]
fn snapshot_backup_holds_all_used_clusters() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_sized("content", 13, 512).unwrap();
    check_backup(&vhdx, 512, &[V1, V2, V3]);
}

/// AC-04. NTFS has no clusters that are smaller than a sector.
#[test]
fn disk_with_4k_sectors_is_backed_up() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_sized("sectors", 3, 4096).unwrap();
    check_backup(&vhdx, 4096, &[Fixture::new(4096), V3]);
}

/// Makes the volumes, backs up the disk, and compares the tables and every volume.
fn check_backup(vhdx: &Vhdx, sector_size: u32, fixtures: &[Fixture]) {
    vhdx.attach().unwrap();
    let disk = Disk::of(vhdx).unwrap();
    for fixture in fixtures {
        fixture.make(&disk);
    }
    print_boot_sectors(&disk);
    let folder = Folder::new(&format!("content-{sector_size}"));
    let repository = new_repository(folder.path());
    let number = vhdx.disk_number().unwrap();
    let (report, references) = back_up_with_references(number, &repository, folder.path());

    let disk = Device::disk(number);
    let manifest = repository.manifest(&report.backup_id).unwrap();
    let content = manifest.content();
    assert_eq!(content.disk.logical_sector_size, sector_size);
    check_tables(&disk, sector_size.into(), &content.raw_extents);
    let volumes = volumes(content);
    assert_eq!(volumes.len(), fixtures.len());
    assert_eq!(references.len(), fixtures.len());
    for ((stream, reference), fixture) in volumes.iter().zip(&references).zip(fixtures) {
        let started = Instant::now();
        let shape = reference.copy.shape();
        assert_eq!(shape.cluster_size, u64::from(fixture.cluster_size));
        check_reference(&disk, sector_size, stream, reference);
        // Nothing in doubt, or the free space would be stored too.
        assert_eq!(stream.content, StreamContent::UsedUnits);
        expect_equal(&repository, stream, &reference.copy);
        println!("{shape:?} compared in {:?}", started.elapsed());
    }
}

/// The fields of each boot sector that the parser of NTFS reads.
fn print_boot_sectors(disk: &Disk) {
    for root in disk.roots() {
        let volume = Device::volume(root.to_str().unwrap());
        let boot = volume.read(0, 4096);
        println!(
            "boot sector: {:?}, per record {:#04x}",
            &boot[11..14],
            boot[64]
        );
    }
}

/// The streams with content.
fn volumes(content: &ManifestContent) -> Vec<&Stream> {
    let streams = content.streams.iter();
    streams
        .filter(|stream| stream.content != StreamContent::NotStored)
        .collect()
}

/// Windows makes tables of 128 entries of 128 bytes, right after the first header and right before
/// the second one.
fn check_tables(disk: &Device, sector_size: u64, extents: &[RawExtent]) {
    const ENTRIES: u64 = 128 * 128;
    let [first, second] = extents else {
        panic!("{} tables", extents.len());
    };
    let len = |extent: &RawExtent| extent.bytes.len() as u64;
    assert_eq!(first.role, ExtentRole::Primary);
    assert_eq!((first.offset, len(first)), (0, 2 * sector_size + ENTRIES));
    assert_eq!(second.role, ExtentRole::Backup);
    assert_eq!(len(second), ENTRIES + sector_size);
    assert_eq!(second.offset + len(second), disk.size());
    for extent in extents {
        let on_disk = disk.read(extent.offset, extent.bytes.len());
        assert!(on_disk == extent.bytes, "{:?}", extent.role);
    }
}

/// Whether the reference is of the right snapshot, and of more than free space.
fn check_reference(disk: &Device, sector_size: u32, stream: &Stream, reference: &Reference) {
    let copy = &reference.copy;
    let shape = copy.shape();
    let sector = sector_size as usize;
    // It has the serial number of the volume, and the place of the partition.
    let boot = copy.read(0, sector);
    assert_eq!(&boot[3..11], b"NTFS    ");
    let start = stream.first_lba * u64::from(sector_size);
    assert!(boot == disk.read(start, sector), "another volume");
    // The second boot sector, which is not in a cluster.
    assert!(shape.clusters * shape.cluster_size < shape.len);
    let end = copy.read(shape.len - sector as u64, sector);
    assert_eq!(&end[3..11], b"NTFS    ");
    // Nobody has changed a file since the snapshot.
    assert!(reference.files.len() > 5, "{:?}", reference.files);
    let now = read_files(Path::new(&reference.volume.name));
    assert_eq!(reference.files, now);
}

/// AC-08. The image is made by `create_large`, which leaves the size of the physical sectors to
/// Windows.
#[test]
fn backup_records_its_source() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_large("source").unwrap();
    vhdx.attach().unwrap();
    let all = Fixture {
        mib: None,
        ..Fixture::new(4096)
    };
    all.make(&Disk::of(&vhdx).unwrap());
    let folder = Folder::new("source");
    let repository = new_repository(folder.path());
    let number = vhdx.disk_number().unwrap();
    let devices = Devices::default();
    let snapshots = VssSnapshots::new(&devices);
    let report = back_up(&devices, number, &snapshots, &repository);

    let manifest = repository.manifest(&report.backup_id).unwrap();
    let content = manifest.content();
    assert_eq!(content.info.source, SourceKind::Disk);
    assert_eq!(content.info.source as u8, 1);
    let volumes = volumes(content);
    assert_eq!(volumes.len(), 1);
    assert_eq!(volumes[0].consistency, Consistency::Vss);
    assert_eq!(volumes[0].consistency as u8, 1);
    let physical = Device::disk(number).physical_sector_size();
    let computer = std::env::var("COMPUTERNAME").unwrap();
    println!("physical sectors of {physical} bytes, on {computer}");
    assert_eq!(content.disk.physical_sector_size, physical);

    // The variable has the name in upper case, and only the first 15 characters.
    let is_computer = |host: &str| host.to_uppercase().starts_with(&computer.to_uppercase());
    assert!(is_computer(&content.info.host), "{}", content.info.host);
    let list = repository.backups().unwrap();
    let listed: Vec<_> = list.valid.iter().map(|it| (it.id, &it.info)).collect();
    assert_eq!(listed, [(report.backup_id, &content.info)]);
}
