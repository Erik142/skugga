//! The disks of this computer. This is the only file of the program that opens one.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;

use skugga_os::{BackingImage, DiskDescription, DiskGeometry, disk};

use crate::collect::Disk;
use crate::ledger::{self, Entry};

/// A disk that was opened without any access. Its handle can neither read nor write.
pub(crate) struct OpenDisk(File);

impl OpenDisk {
    pub(crate) fn new(number: u32) -> io::Result<Self> {
        let path = format!(r"\\.\PhysicalDrive{number}");
        let file = OpenOptions::new().access_mode(0).open(path)?;
        Ok(Self(file))
    }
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
