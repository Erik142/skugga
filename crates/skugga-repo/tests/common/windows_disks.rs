//! What Windows says about the disks and volumes of the computer. Nothing here can change one,
//! because everything is opened without any access.

use std::path::Path;
use std::{fs, io};

use skugga_guard::ledger::FileIdentity;

use super::image::Image;
use super::programs::VolumeName;
use super::{DISK_LIMIT, explain, retry};

pub fn disk_of(image: &Image) -> Result<u32, String> {
    match disks_of(image)?[..] {
        [number] => Ok(number),
        ref found => Err(format!("one disk was expected, not {found:?}")),
    }
}

pub fn disks_with(volume: &VolumeName) -> Result<Vec<u32>, String> {
    let volume = explain("a volume", open(volume.device()))?;
    explain("the disks of a volume", skugga_os::volume_disks(&volume))
}

pub fn volume_at(path: &Path) -> Result<Option<VolumeName>, String> {
    let path = path.to_str().ok_or("a path that is not Unicode")?;
    let name = match skugga_os::volume_path(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => explain(path, result)?,
    };
    let volume = VolumeName::parse(&name);
    volume.map(Some).ok_or(format!("{name} is no volume"))
}

/// The numbers of the disks that are kept in the file of the image.
fn disks_of(image: &Image) -> Result<Vec<u32>, String> {
    let own = explain("the image", FileIdentity::of(image.path()))?;
    let own = own.ok_or("the image is gone")?;
    let mut found = Vec::new();
    for disk in existing_disks()? {
        if own_file(disk)? == Some(own) {
            found.push(disk);
        }
    }
    Ok(found)
}

/// Returns also if there is another number of them in the end, which a later question reports.
pub fn wait_for_disks(image: &Image, expected: usize) {
    let is_expected =
        |found: &Result<Vec<u32>, String>| found.as_ref().is_ok_and(|it| it.len() == expected);
    let _ = retry(DISK_LIMIT, || disks_of(image), is_expected);
}

/// The file that the disk itself is kept in, if it is a virtual one.
fn own_file(disk: u32) -> Result<Option<FileIdentity>, String> {
    let disk = explain("a disk", open_disk(disk))?;
    let images = explain("a disk", skugga_os::disk::backing_images(&disk))?;
    // The others are its parents.
    let Some(image) = images.iter().max_by_key(|image| image.ancestors) else {
        return Ok(None);
    };
    explain("a backing file", FileIdentity::of(&image.path))
}

/// The numbers of all disks of the computer.
pub fn existing_disks() -> Result<Vec<u32>, String> {
    // More than a runner has.
    const NUMBERS: std::ops::Range<u32> = 0..32;
    let mut existing = Vec::new();
    for number in NUMBERS {
        match open_disk(number) {
            Ok(_) => existing.push(number),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("disk {number}: {error}")),
        }
    }
    Ok(existing)
}

/// The handle can neither read nor write.
pub fn open_disk(number: u32) -> io::Result<fs::File> {
    open(&format!(r"\\.\PhysicalDrive{number}"))
}

/// Without any access, so nothing can be read or changed.
fn open(path: &str) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;

    fs::OpenOptions::new().access_mode(0).open(path)
}
