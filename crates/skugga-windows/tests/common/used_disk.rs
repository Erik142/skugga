//! A disk of the harness with a volume that Windows uses, which a restore must leave as it is.

use std::fs::{self, File};
use std::io::Write;
use std::mem;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use super::device::Device;
use super::evidence::{likeness, lines};
use super::reference::RawVolume;
use super::restoring::Asked;
use super::vhdx::Vhdx;
use super::vhdx::disks::{Disk, Kind};
use super::vhdx::volumes::{FileSystem, NewVolume};

const SECTOR: usize = 512;
/// FAT marks a volume as clean 5 seconds after the last write to it.
const QUIET: Duration = Duration::from_secs(6);
/// Windows may need a moment to write to a volume that it has found.
const LIMIT: Duration = Duration::from_secs(60);
const FILE: &str = "kept.bin";

/// A disk with a volume that Windows uses, and all that is on it.
pub struct UsedDisk<'a> {
    vhdx: &'a Vhdx<'a>,
    pub number: u32,
    file: Vec<u8>,
    content: Vec<u8>,
}

impl<'a> UsedDisk<'a> {
    /// The volume has FAT32, because NTFS writes to its log each time that it is mounted. So the
    /// whole disk can be compared, also after it was offline.
    pub fn new(vhdx: &'a Vhdx) -> Self {
        Self::holding(vhdx, |_| {})
    }

    /// As [`Self::new`], with what `add` puts on the volume, or changes about it.
    pub fn holding(vhdx: &'a Vhdx, add: impl FnOnce(&Disk)) -> Self {
        vhdx.attach().unwrap();
        let volume = NewVolume {
            start_mib: None,
            mib: None,
            file_system: FileSystem::Fat32,
        };
        let disk = Disk::of(vhdx).unwrap();
        disk.change(Kind::AddVolume(volume)).unwrap();
        let bytes = (0..=250).cycle().take(1 << 20).collect::<Vec<u8>>();
        let mut file = File::create(disk.root().unwrap().join(FILE)).unwrap();
        file.write_all(&bytes).unwrap();
        file.sync_all().unwrap();
        drop(file);
        add(&disk);
        // What Windows writes to a volume that it finds is then there before the content is read.
        disk.change(Kind::Offline).unwrap();
        disk.change(Kind::Online).unwrap();
        assert!(fs::read(disk.find_root().unwrap().join(FILE)).unwrap() == bytes);
        let number = vhdx.disk_number().unwrap();
        Self {
            vhdx,
            number,
            file: bytes,
            content: settled_content(number),
        }
    }

    /// How the whole disk differs now from what was on it.
    pub fn changes(&self) -> String {
        differences(&content(self.number), &self.content)
    }

    /// Compares the whole disk, and expects that Windows still uses the volume.
    pub fn expect_untouched(&self, folder: &Path, case: &str) {
        let found = settled_content(self.number);
        let differences = differences(&found, &self.content);
        assert!(found == self.content, "{case}: {differences}");
        let asked = Asked {
            disk: self.number,
            folder,
        };
        assert!(!asked.is_offline(), "{case}");
        let root = Disk::of(self.vhdx).unwrap().find_root().unwrap();
        assert!(fs::read(root.join(FILE)).unwrap() == self.file, "{case}");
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
        thread::sleep(QUIET);
        let previous = mem::replace(&mut latest, content(disk));
        if previous == latest {
            return latest;
        }
        println!("still changing: {}", differences(&latest, &previous));
    }
    panic!("the disk keeps changing");
}

/// A line for each group of sectors that differ.
fn differences(found: &[u8], expected: &[u8]) -> String {
    let pairs = found.chunks(SECTOR).zip(expected.chunks(SECTOR));
    let different = (0..).zip(pairs).filter(|(_, (found, old))| found != old);
    let text = lines(different.map(|(sector, (found, old))| {
        let (found, old) = (likeness(found, &[]), likeness(old, &[]));
        (sector, format!("{found}, before {old}"))
    }));
    format!("sectors that differ:{text}")
}
