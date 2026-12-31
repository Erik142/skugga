//! The disks and volumes of this computer. This is the only file of the program that opens one.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;

use skugga_os::{BackingImage, DiskDescription, DiskGeometry, disk};

use crate::collect::Disk;
use crate::ledger::{self, Entry};
use crate::places::{Computer, VolumeName};

/// A disk that was opened without any access. Its handle can neither read nor write.
pub(crate) struct OpenDisk(File);

impl OpenDisk {
    pub(crate) fn new(number: u32) -> io::Result<Self> {
        open(&format!(r"\\.\PhysicalDrive{number}")).map(Self)
    }
}

/// Without any access, so nothing can be read or changed.
fn open(path: &str) -> io::Result<File> {
    OpenOptions::new().access_mode(0).open(path)
}

impl Disk for OpenDisk {
    fn number(&self) -> io::Result<u32> {
        disk::number(&self.0)
    }

    fn description(&self) -> io::Result<DiskDescription> {
        disk::description(&self.0)
    }

    fn geometry(&self) -> io::Result<DiskGeometry> {
        disk::geometry(&self.0)
    }

    fn size(&self) -> io::Result<u64> {
        disk::size(&self.0)
    }

    fn sector_size(&self) -> io::Result<u32> {
        disk::sector_size(&self.0)
    }

    fn guid(&self) -> io::Result<Option<[u8; 16]>> {
        disk::guid(&self.0)
    }

    fn backing_images(&self) -> io::Result<Vec<BackingImage>> {
        disk::backing_images(&self.0)
    }

    fn ledger(&self) -> Vec<Entry> {
        ledger::read()
    }
}

pub(crate) struct ThisComputer;

impl Computer for ThisComputer {
    fn windows_folder(&self) -> io::Result<String> {
        skugga_os::windows_folder()
    }

    fn system_partition(&self) -> io::Result<String> {
        skugga_os::system_partition()
    }

    fn page_files(&self) -> io::Result<Vec<String>> {
        skugga_os::page_files()
    }

    fn disks_of(&self, volume: &VolumeName) -> io::Result<Vec<u32>> {
        let volume = match volume {
            VolumeName::Device(path) => open(path),
            VolumeName::Below(path) => open(&skugga_os::volume_path(path)?),
        };
        skugga_os::volume_disks(&volume?)
    }

    fn backing_images(&self, disk: u32) -> io::Result<Vec<BackingImage>> {
        disk::backing_images(&OpenDisk::new(disk)?.0)
    }
}
