//! Where a volume is. Nothing here changes one.

use std::fs::File;
use std::io;
use std::mem::offset_of;
use std::os::windows::io::AsRawHandle;
use std::ptr;

use windows_sys::Win32::Storage::FileSystem::{
    GETFINALPATHNAMEBYHANDLE_FLAGS, GetFinalPathNameByHandleW, GetVolumeNameForVolumeMountPointW,
    GetVolumePathNameW, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, VOLUME_NAME_DOS, VOLUME_NAME_GUID,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{DISK_EXTENT, VOLUME_DISK_EXTENTS};
use windows_sys::core::BOOL;

use super::check;

/// The path `\\?\Volume{...}` of the volume that a file or folder is on. Without the backslash at
/// the end it names the volume and not its root folder.
pub fn volume_path(file: &str) -> io::Result<String> {
    let file = with_zero(file)?;
    // SAFETY: `file` ends with a zero, and the buffer is writable for the given number of units.
    let root =
        text(|buffer, capacity| unsafe { GetVolumePathNameW(file.as_ptr(), buffer, capacity) })?;
    let root = with_zero(&root)?;
    // SAFETY: as above.
    let volume = text(|buffer, capacity| unsafe {
        GetVolumeNameForVolumeMountPointW(root.as_ptr(), buffer, capacity)
    })?;
    Ok(volume.trim_end_matches('\\').to_owned())
}

/// The path of an open file or folder without any link, mount point or drive letter: below
/// `\\?\UNC\` if it is on a server, and otherwise below the path of its volume.
pub fn final_path(file: &File) -> io::Result<String> {
    match final_path_by(file, VOLUME_NAME_DOS) {
        Ok(path) if path.starts_with(r"\\?\UNC\") => Ok(path),
        // The other form fails for a volume that has neither a letter nor a mount point.
        Ok(_) | Err(_) => final_path_by(file, VOLUME_NAME_GUID),
    }
}

fn final_path_by(file: &File, form: GETFINALPATHNAMEBYHANDLE_FLAGS) -> io::Result<String> {
    // Longer than any path of Windows.
    let mut path = vec![0; 1 << 16];
    let capacity = u32::try_from(path.len()).map_err(io::Error::other)?;
    // SAFETY: the handle is open for as long as `file` is borrowed, and `path` is writable for
    // `capacity` units.
    let length = unsafe {
        GetFinalPathNameByHandleW(file.as_raw_handle(), path.as_mut_ptr(), capacity, form)
    };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    // A longer path is not written, and its length is returned.
    let length = usize::try_from(length).map_err(io::Error::other)?;
    let path = path.get(..length).ok_or(io::ErrorKind::InvalidData)?;
    String::from_utf16(path).map_err(io::Error::other)
}

/// The numbers of the disks that hold a part of a volume, one for each part. `volume` needs no
/// access.
pub fn volume_disks(volume: &File) -> io::Result<Vec<u32>> {
    // Aligned for the structure, and large enough for more than a thousand parts. A volume with
    // still more is an error.
    let mut buffer = vec![0_u64; 4096];
    let mut returned = 0;
    // SAFETY: the handle is open for as long as `volume` is borrowed, and is not used
    // asynchronously, so the call has ended when it returns. There is no input, and the size is
    // that of the buffer in bytes. `returned` is writable and must be given because there is no
    // `OVERLAPPED`.
    check(unsafe {
        DeviceIoControl(
            volume.as_raw_handle(),
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            ptr::null(),
            0,
            buffer.as_mut_ptr().cast(),
            u32::try_from(size_of_val(buffer.as_slice())).map_err(io::Error::other)?,
            &raw mut returned,
            ptr::null_mut(),
        )
    })?;
    let returned = usize::try_from(returned).map_err(io::Error::other)?;
    let bytes = buffer.iter().flat_map(|word| word.to_ne_bytes());
    read_disks(&bytes.take(returned).collect::<Vec<_>>())
}

/// Fails if the answer is shorter than it says.
fn read_disks(answer: &[u8]) -> io::Result<Vec<u32>> {
    let number = |at: usize| {
        let bytes = answer.get(at..).and_then(<[u8]>::first_chunk);
        let bytes = bytes.ok_or_else(|| io::Error::other("the answer is too short"));
        bytes.copied().map(u32::from_ne_bytes)
    };
    let first = offset_of!(VOLUME_DISK_EXTENTS, Extents) + offset_of!(DISK_EXTENT, DiskNumber);
    let count = number(offset_of!(VOLUME_DISK_EXTENTS, NumberOfDiskExtents))?;
    let count = usize::try_from(count).map_err(io::Error::other)?;
    let disks = (0..count).map(|index| number(first + index * size_of::<DISK_EXTENT>()));
    disks.collect()
}

/// `call` fills a buffer of the given length with a text that ends with a zero.
fn text(call: impl FnOnce(*mut u16, u32) -> BOOL) -> io::Result<String> {
    let mut buffer = [0; 1024];
    let capacity = u32::try_from(buffer.len()).map_err(io::Error::other)?;
    check(call(buffer.as_mut_ptr(), capacity))?;
    let units = buffer.into_iter().take_while(|&unit| unit != 0);
    String::from_utf16(&units.collect::<Vec<_>>()).map_err(io::Error::other)
}

/// Refuses a zero inside, which would end the path too early.
pub(super) fn with_zero(path: &str) -> io::Result<Vec<u16>> {
    if path.contains('\0') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(path.encode_utf16().chain([0]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_part_of_the_volume_names_its_disk() {
        let first = offset_of!(VOLUME_DISK_EXTENTS, Extents);
        let mut answer = vec![0; first + 2 * size_of::<DISK_EXTENT>()];
        for (at, value) in [(0, 2), (first, 7), (first + size_of::<DISK_EXTENT>(), 9)] {
            answer[at..at + 4].copy_from_slice(&u32::to_ne_bytes(value));
        }
        assert_eq!(read_disks(&answer).unwrap(), [7, 9]);

        // Says that it has two parts, but was cut off.
        for end in 0..first + size_of::<DISK_EXTENT>() {
            assert!(read_disks(&answer[..end]).is_err(), "{end}");
        }
    }
}
