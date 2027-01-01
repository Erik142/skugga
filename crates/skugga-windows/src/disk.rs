//! A disk of the running Windows, as the source of a backup.

use std::io;
use std::path::Path;

use skugga_engine::Error;
use skugga_engine::disk::{BitLocker, DiskDescription, SourceDisk, Volume};
use skugga_guard::{RepositoryPlace, repository_volumes};
use skugga_os::{VolumeExtent, disk};
use skugga_repo::Repository;

use crate::device::{Device, Devices};
use crate::{answers, bitlocker};

/// A disk that is open for reading. Whatever it is asked, nothing on it changes.
pub struct WindowsDisk {
    number: u32,
    device: Device,
    devices: Devices,
}

impl WindowsDisk {
    /// `number` is the one that Windows gives the disk. Without the rights of an administrator,
    /// this fails with [`Error::Snapshot`] and the stage "privileges".
    pub fn open(devices: &Devices, number: u32) -> Result<Self, Error> {
        Ok(Self {
            number,
            device: devices.disk(number).map_err(answers::open_failed)?,
            devices: devices.clone(),
        })
    }

    /// As the disk states it. `None` if it does not.
    pub fn serial_number(&self) -> Option<String> {
        let description = disk::description(&self.device.handle()).ok()?;
        Some(answers::short_text(&description.serial_number?))
    }

    fn without_volumes(&self) -> io::Result<DiskDescription> {
        const DISK_ATTRIBUTE_OFFLINE: u64 = 1;
        let disk = self.device.handle();
        let geometry = disk::geometry(&disk)?;
        let model = disk::description(&disk)?.model.unwrap_or_default();
        Ok(DiskDescription {
            size: geometry.size,
            logical_sector_size: geometry.sector_size,
            // Some drivers do not answer. 0 is replaced like every impossible size.
            physical_sector_size: disk::physical_sector_size(&disk).unwrap_or(0),
            model: answers::short_text(&model),
            computer_name: answers::short_text(&skugga_os::computer_name()?),
            is_online: disk::attributes(&disk)? & DISK_ATTRIBUTE_OFFLINE == 0,
            volumes: Vec::new(),
        })
    }

    /// Where a volume is. `None` unless it lies in one piece on this disk. Windows does not
    /// answer for some that are on no disk, such as an empty drive for CDs. If it does not for one
    /// that is on this disk, its partition has no volume, and is refused.
    fn place(&self, name: &str) -> Option<VolumeExtent> {
        let volume = self.devices.volume_without_access(name).ok()?;
        match skugga_os::volume_extents(&volume).ok()?[..] {
            [extent] if extent.disk == self.number => Some(extent),
            _ => None,
        }
    }

    fn volume(&self, name: &str, place: VolumeExtent) -> Result<Volume, Error> {
        // With the backslash, as VSS and BitLocker name it.
        let root = format!(r"{name}\");
        let bitlocker = self.bitlocker(&root, place.offset)?;
        // Windows cannot tell if the volume is locked. Without an answer it is refused.
        let file_system = skugga_os::file_system(name);
        Ok(Volume {
            name: root,
            offset: place.offset,
            len: place.len,
            is_ntfs: file_system.is_ok_and(|it| it.as_deref() == Some("NTFS")),
            bitlocker,
        })
    }

    /// Asks Windows only if the boot sector on the disk says BitLocker. The volume itself shows a
    /// decrypted one.
    fn bitlocker(&self, volume: &str, offset: u64) -> Result<BitLocker, Error> {
        /// Long and aligned enough for every sector size.
        #[repr(align(4096))]
        struct Start([u8; 4096]);

        let mut start = Start([0; 4096]);
        let read = self.device.read_at(offset, &mut start.0);
        read.map_err(|source| Error::Source { offset, source })?;
        if &start.0[3..11] != b"-FVE-FS-" {
            return Ok(BitLocker::Off);
        }
        Ok(bitlocker::state(volume))
    }
}

/// The numbers of all disks, in rising order.
pub fn disk_numbers() -> Result<Vec<u32>, Error> {
    disk::numbers().map_err(|source| Error::Source { offset: 0, source })
}

/// The name of the file system on a volume of a [`WindowsDisk`], such as `FAT32`. `None` if Windows
/// does not know it, or does not say because the volume is locked.
pub fn file_system(volume: &Volume) -> Option<String> {
    let name = volume.name.trim_end_matches('\\');
    skugga_os::file_system(name).ok().flatten()
}

impl SourceDisk for WindowsDisk {
    /// The calling thread must not be in a single-threaded apartment of COM.
    fn describe(&self) -> Result<DiskDescription, Error> {
        let failed = |source| Error::Source { offset: 0, source };
        let description = self.without_volumes().map_err(failed)?;
        let names = skugga_os::volume_names().map_err(failed)?;
        let here = names
            .iter()
            .filter_map(|name| self.place(name).map(|place| self.volume(name, place)));
        Ok(DiskDescription {
            volumes: here.collect::<Result<_, _>>()?,
            ..description
        })
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.device.read_at(offset, buf)
    }

    /// Also refuses a repository whose place is not known.
    fn expect_outside(&self, volumes: &[Volume], repository: &Path) -> Result<(), Error> {
        let unknown = Error::InvalidArgument {
            detail: "Windows does not say on which volume the repository is".into(),
        };
        let Ok(Some(id)) = read_id(repository) else {
            return Err(unknown);
        };
        let path = repository.to_owned();
        let repository = RepositoryPlace { path, id, read_id };
        let found = repository_volumes(&repository).map_err(|_| unknown)?;
        answers::expect_outside(self.number, volumes, &found)
    }
}

/// The id of the repository in a folder. `None` if there is none.
pub(crate) fn read_id(folder: &Path) -> io::Result<Option<[u8; 16]>> {
    match Repository::open(folder) {
        Ok(repository) => Ok(Some(*repository.id().as_bytes())),
        Err(skugga_repo::Error::NotARepository) => Ok(None),
        Err(error) => Err(io::Error::other(error)),
    }
}
