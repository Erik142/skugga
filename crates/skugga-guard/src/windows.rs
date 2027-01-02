//! The disks and volumes of this computer. This is the only file of the program that opens one.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::Path;

use skugga_os::{
    BackingImage, DiskDescription, DiskGeometry, DiskLayout, VolumeExtent, disk, offline,
};

use crate::aligned;
use crate::authorize::{DiskLocks, WritableDisk};
use crate::collect::Disk;
use crate::facts::BusType;
use crate::ledger::{self, Entry};
use crate::places::{Computer, FolderEntry, VolumeName, Volumes};

pub(crate) struct OpenDisk(File);

impl OpenDisk {
    /// Without any access. The handle can neither read nor write.
    pub(crate) fn new(number: u32) -> io::Result<Self> {
        open(&disk_path(number)).map(Self)
    }

    /// Only for a disk that has passed the decision. Taking it offline needs both kinds of access.
    /// Reads and writes go past the cache of Windows.
    pub(crate) fn for_writing(number: u32) -> io::Result<Self> {
        const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        options.custom_flags(FILE_FLAG_NO_BUFFERING);
        options.open(disk_path(number)).map(Self)
    }
}

fn disk_path(number: u32) -> String {
    format!(r"\\.\PhysicalDrive{number}")
}

fn open_volume(volume: &VolumeName) -> io::Result<File> {
    match volume {
        VolumeName::Device(path) => open(path),
        VolumeName::Below(path) => open(&skugga_os::volume_path(path)?),
    }
}

/// Without any access, so nothing can be read or changed.
fn open(path: &str) -> io::Result<File> {
    OpenOptions::new().access_mode(0).open(path)
}

/// Follows every link. Also without any access.
fn open_folder(path: &Path) -> io::Result<File> {
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let mut options = OpenOptions::new();
    options.access_mode(0);
    options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path)
}

/// `std` has the same kind for these as for a folder that is not there.
fn tell_missing_server(error: io::Error) -> io::Error {
    const ERROR_BAD_NETPATH: i32 = 53;
    const ERROR_BAD_NET_NAME: i32 = 67;
    match error.raw_os_error() {
        Some(ERROR_BAD_NETPATH | ERROR_BAD_NET_NAME) => {
            io::Error::new(ErrorKind::HostUnreachable, error)
        }
        _ => error,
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

    fn layout(&self) -> io::Result<DiskLayout> {
        disk::layout(&self.0)
    }

    fn backing_images(&self) -> io::Result<Vec<BackingImage>> {
        disk::backing_images(&self.0)
    }

    fn ledger(&self) -> Vec<Entry> {
        ledger::read()
    }
}

impl WritableDisk for OpenDisk {
    fn is_online(&self) -> io::Result<bool> {
        offline::is_online(&self.0)
    }

    fn take_offline(&self) -> io::Result<()> {
        offline::take_offline(&self.0)
    }

    fn bring_online(&self) -> io::Result<()> {
        offline::bring_online(&self.0)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        aligned::read(offset, buf, |at, piece| self.0.seek_read(piece, at))
    }

    fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        aligned::write(offset, data, |at, piece| self.0.seek_write(piece, at))
    }

    fn flush(&self) -> io::Result<()> {
        self.0.sync_all()
    }

    fn reread_table(&self) -> io::Result<()> {
        offline::reread_table(&self.0)
    }
}

#[derive(Clone)]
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
        skugga_os::volume_disks(&open_volume(volume)?)
    }

    fn bus_type(&self, disk: u32) -> io::Result<BusType> {
        let description = disk::description(&OpenDisk::new(disk)?.0)?;
        Ok(BusType(description.bus_type))
    }

    fn backing_images(&self, disk: u32) -> io::Result<Vec<BackingImage>> {
        disk::backing_images(&OpenDisk::new(disk)?.0)
    }

    fn final_path(&self, folder: &Path) -> io::Result<String> {
        let folder = open_folder(folder).map_err(tell_missing_server)?;
        skugga_os::final_path(&folder)
    }

    fn entries(&self, folder: &Path) -> io::Result<Vec<FolderEntry>> {
        let entry = |entry: io::Result<fs::DirEntry>| {
            let entry = entry?;
            Ok(FolderEntry {
                // With a replaced character, the name leads nowhere, so that a link is refused.
                name: entry.file_name().to_string_lossy().into_owned(),
                is_link: entry.file_type()?.is_symlink(),
            })
        };
        fs::read_dir(folder)?.map(entry).collect()
    }

    fn shared_folder(&self, name: &str) -> io::Result<Option<String>> {
        skugga_os::shared_folder(name)
    }
}

impl DiskLocks for ThisComputer {
    fn lock(&self, disk: u32) -> io::Result<Option<Box<dyn Send + Sync>>> {
        let lock = skugga_os::lock_disk(disk)?;
        Ok(lock.map(|lock| Box::new(lock) as Box<dyn Send + Sync>))
    }
}

impl Volumes for ThisComputer {
    fn extents_of(&self, volume: &VolumeName) -> io::Result<Vec<VolumeExtent>> {
        skugga_os::volume_extents(&open_volume(volume)?)
    }
}
