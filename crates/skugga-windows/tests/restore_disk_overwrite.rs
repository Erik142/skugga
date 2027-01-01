//! No disk of Windows is overwritten without being asked to, whatever is on it. Every disk here is
//! an image of the harness, which refuses every computer other than a hosted runner.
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

use std::mem;
use std::thread;
use std::time::{Duration, Instant};

use common::device::Device;
use common::folder::Folder;
use common::reference::RawVolume;
use common::restoring::{Asked, back_up, restore_to};
use common::run::new_repository;
use common::vhdx::disks::{Disk, Kind};
use common::vhdx::{Harness, Vhdx};
use gpt_builder::{Entry, GptImage, name};
use images::SECTOR;
use restored_image::assert_same_image;
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::progress::Progress;
use skugga_engine::restore::{DiskRestore, restore_to_disk};
use skugga_engine::source::MemorySource;
use skugga_engine::target_disk::TargetDisk;
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_windows::WindowsTarget;

const MIB: usize = 1 << 20;
/// In the part of the first partition of [`synthetic::small`] that is stored as zeros, so that
/// what was there before is overwritten.
const INSIDE: usize = 12 * MIB;
/// Windows may still write to a disk for a moment after it was brought online.
const LIMIT: Duration = Duration::from_secs(15);

/// What is on a disk, and what a refusal says about it.
struct Case {
    name: &'static str,
    content: Vec<u8>,
    text: &'static str,
}

/// A GPT with one partition of a type that Windows does not know.
fn old_gpt(len: usize) -> Vec<u8> {
    let entry = Entry {
        type_guid: [3; 16],
        guid: [4; 16],
        first_lba: 2048,
        last_lba: 65_535,
        attributes: 0,
        name: name("old"),
    };
    let mut gpt = GptImage::new(SECTOR, (len / SECTOR) as u64, vec![Some(entry)]);
    gpt.disk_guid = [5; 16];
    gpt.build()
}

/// An MBR with a partition of 32 MiB without a file system. Windows would write a signature if
/// there was none.
fn old_mbr(len: usize) -> Vec<u8> {
    let mut disk = vec![0; len];
    disk[440..444].copy_from_slice(b"old!");
    disk[446 + 4] = 7;
    disk[446 + 8..446 + 12].copy_from_slice(&2048_u32.to_le_bytes());
    disk[446 + 12..446 + 16].copy_from_slice(&65_536_u32.to_le_bytes());
    disk[510..512].copy_from_slice(&[0x55, 0xAA]);
    disk
}

/// `boot_sector` is that of an NTFS volume.
fn cases(len: usize, boot_sector: &[u8]) -> [Case; 6] {
    let zeros = vec![0; len];
    let changed = |mut content: Vec<u8>, at: usize, bytes: &[u8]| {
        content[at..at + bytes.len()].copy_from_slice(bytes);
        content
    };
    let no_table = "no partition table";
    [
        Case {
            name: "GPT",
            content: old_gpt(len),
            text: "a GPT with 1 partition",
        },
        Case {
            name: "MBR",
            content: old_mbr(len),
            text: "an MBR with partitions",
        },
        // The first entry of the primary table, which no longer has the checksum of the header.
        Case {
            name: "damaged GPT",
            content: changed(old_gpt(len), 2 * SECTOR, &[6]),
            text: "a damaged GPT",
        },
        Case {
            name: "file system in sector 0",
            content: changed(zeros.clone(), 0, boot_sector),
            text: "a file system",
        },
        Case {
            name: "one sector that is not zero",
            content: changed(zeros.clone(), INSIDE, &[7; SECTOR]),
            text: no_table,
        },
        Case {
            name: "only zeros",
            content: zeros,
            text: no_table,
        },
    ]
}

struct Target<'a> {
    vhdx: &'a Vhdx<'a>,
    number: u32,
    repository: &'a Repository,
    backup: ObjectId,
}

impl Target<'_> {
    /// Overwrites the whole disk, which is offline then.
    fn overwrite(&self, content: &[u8]) {
        let mut target = WindowsTarget::authorise(self.number, self.repository).unwrap();
        target.take_offline().unwrap();
        for (start, piece) in (0_u64..).step_by(MIB).zip(content.chunks(MIB)) {
            target.write_at(start, piece).unwrap();
        }
        target.flush().unwrap();
    }

    /// Restores without overwriting, and returns why that was refused.
    fn refusal(&self) -> String {
        let to = DiskRestore {
            authorise: || WindowsTarget::authorise(self.number, self.repository),
            overwrite: false,
            read_back: false,
            notice: &|notice| panic!("about to overwrite: {notice:?}"),
        };
        let control = Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        };
        let result = restore_to_disk(self.repository, &self.backup, to, &control);
        let Err(Error::InvalidArgument { detail }) = result else {
            panic!("{result:?}");
        };
        detail.into_owned()
    }

    fn bring_online(&self) {
        let disk = Disk::of(self.vhdx).unwrap();
        disk.change(Kind::Online).unwrap();
    }
}

fn content(disk: u32) -> Vec<u8> {
    let disk = Device::disk(disk);
    disk.read(0, usize::try_from(disk.size()).unwrap())
}

/// Waits until Windows no longer writes to the disk.
fn settled_content(disk: u32) -> Vec<u8> {
    let started = Instant::now();
    let mut latest = content(disk);
    while started.elapsed() < LIMIT {
        thread::sleep(Duration::from_millis(500));
        let previous = mem::replace(&mut latest, content(disk));
        if previous == latest {
            return latest;
        }
    }
    panic!("the disk keeps changing");
}

/// Disk-restore AC-08.
#[test]
fn every_disk_needs_overwrite() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("overwrite").unwrap();
    vhdx.attach().unwrap();
    let folder = Folder::new("overwrite");
    let repository = new_repository(folder.path());
    let (image, expected) = synthetic::small();
    let boot_sector = image.bytes[image.partitions[1].clone()][..SECTOR].to_vec();
    let backup = back_up(&MemorySource::new(image.bytes), &repository);
    let number = vhdx.disk_number().unwrap();
    let target = Target {
        vhdx: &vhdx,
        number,
        repository: &repository,
        backup,
    };
    let asked = Asked {
        disk: number,
        folder: folder.path(),
    };

    for case in cases(expected.len(), &boot_sector) {
        let (started, name) = (Instant::now(), case.name);
        target.overwrite(&case.content);
        // Windows cannot have changed anything yet, so it is known what is found.
        let refusal = target.refusal();
        assert!(refusal.contains(case.text), "{name}: {refusal}");
        assert_same_image(&content(number), &case.content, name);
        assert!(asked.is_offline(), "{name}");

        target.bring_online();
        let online = settled_content(number);
        println!("{name}, online: {}", target.refusal());
        assert_same_image(&settled_content(number), &online, name);
        assert!(!asked.is_offline(), "{name}");

        restore_to(&repository, &backup, number, &|_: Progress| {}).unwrap();
        assert_same_image(&content(number), &expected, name);
        assert!(asked.is_offline(), "{name}");
        println!("{name}: {:?}", started.elapsed());
    }
}
