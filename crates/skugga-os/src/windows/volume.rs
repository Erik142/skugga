//! Where a volume is, and what is in use on it. Nothing here changes one.

use std::fs::File;
use std::io;
use std::mem::offset_of;
use std::os::windows::io::AsRawHandle;
use std::ptr;

use windows_sys::Win32::Foundation::{
    ERROR_NO_MORE_FILES, ERROR_UNRECOGNIZED_VOLUME, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GETFINALPATHNAMEBYHANDLE_FLAGS,
    GetFinalPathNameByHandleW, GetVolumeInformationW, GetVolumeNameForVolumeMountPointW,
    GetVolumePathNameW, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, VOLUME_NAME_DOS, VOLUME_NAME_GUID,
};
use windows_sys::Win32::System::Ioctl::{
    DISK_EXTENT, FSCTL_ALLOW_EXTENDED_DASD_IO, FSCTL_GET_NTFS_VOLUME_DATA, FSCTL_GET_VOLUME_BITMAP,
    FSCTL_IS_VOLUME_DIRTY, GET_LENGTH_INFORMATION, IOCTL_DISK_GET_LENGTH_INFO,
    NTFS_VOLUME_DATA_BUFFER, VOLUME_BITMAP_BUFFER, VOLUME_DISK_EXTENTS, VOLUME_IS_DIRTY,
};
use windows_sys::core::BOOL;

use super::control::{request, request_part};
use super::{check, has_code, remote_protocol};
use crate::VolumeExtent;
use crate::answer::{self, Answer, BitmapPiece, NtfsVolume, at};

/// Of `wnnc.h`. `windows-sys` has it in a feature that this crate does not use.
const WNNC_NET_SMB: u32 = 0x0002_0000;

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
/// `\\?\UNC\` if it is on a server, and otherwise below the path of its volume. Fails for a server
/// that is not reached by SMB, such as one for WebDAV or WSL, because its paths name no share.
pub fn final_path(file: &File) -> io::Result<String> {
    match final_path_by(file, VOLUME_NAME_DOS) {
        Ok(path) if path.starts_with(r"\\?\UNC\") => match remote_protocol(file)? {
            Some(WNNC_NET_SMB) => Ok(path),
            _ => Err(io::Error::other("a server that is not reached by SMB")),
        },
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

/// The paths of all volumes, in the form that [`volume_path`] has. Opens none.
pub fn volume_names() -> io::Result<Vec<String>> {
    let mut search = Search(INVALID_HANDLE_VALUE);
    // SAFETY: the buffer is writable for the given number of units.
    let first = text(|buffer, capacity| unsafe {
        search.0 = FindFirstVolumeW(buffer, capacity);
        BOOL::from(search.0 != INVALID_HANDLE_VALUE)
    })?;
    let mut names = vec![first.trim_end_matches('\\').to_owned()];
    loop {
        // SAFETY: the search is open until the end of this function, and the buffer is writable
        // for the given number of units.
        let next = text(|buffer, capacity| unsafe { FindNextVolumeW(search.0, buffer, capacity) });
        match next {
            Ok(name) => names.push(name.trim_end_matches('\\').to_owned()),
            Err(error) if has_code(&error, ERROR_NO_MORE_FILES) => return Ok(names),
            Err(error) => return Err(error),
        }
    }
}

/// A search for volumes, or `INVALID_HANDLE_VALUE`.
struct Search(HANDLE);

impl Drop for Search {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `FindFirstVolumeW` opened it, and it is closed only here.
            unsafe { FindVolumeClose(self.0) };
        }
    }
}

/// The name of the file system on a volume, such as `NTFS`. `None` if Windows recognises none.
/// Fails if the volume cannot be read, for example because it is locked. `volume` is a path of
/// [`volume_names`].
pub fn file_system(volume: &str) -> io::Result<Option<String>> {
    let root = with_zero(&format!(r"{volume}\"))?;
    // SAFETY: `root` ends with a zero, the buffer is writable for the given number of units, and
    // all other outputs may be null.
    let name = text(|buffer, capacity| unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            buffer,
            capacity,
        )
    });
    match name {
        Err(error) if has_code(&error, ERROR_UNRECOGNIZED_VOLUME) => Ok(None),
        name => name.map(Some),
    }
}

/// The numbers of the disks that hold a part of a volume, one for each part. `volume` needs no
/// access.
pub fn volume_disks(volume: &File) -> io::Result<Vec<u32>> {
    read_disks(&request(volume, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[])?)
}

/// Fails if the answer is shorter than it says.
fn read_disks(answer: &Answer) -> io::Result<Vec<u32>> {
    let extents = answer::extents(answer)?;
    Ok(extents.iter().map(|extent| extent.disk).collect())
}

/// Where the parts of a volume are. `volume` needs no access.
pub fn volume_extents(volume: &File) -> io::Result<Vec<VolumeExtent>> {
    answer::extents(&request(volume, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[])?)
}

/// The length in bytes of a volume, or of the snapshot of one. It must be open for reading, as for
/// all functions below.
pub fn volume_length(volume: &File) -> io::Result<u64> {
    let answer = request(volume, IOCTL_DISK_GET_LENGTH_INFO, &[])?;
    answer.length(offset_of!(GET_LENGTH_INFORMATION, Length))
}

/// Fails if there is another file system than NTFS on the volume or snapshot.
pub fn ntfs_volume(volume: &File) -> io::Result<NtfsVolume> {
    answer::ntfs_volume(&request(volume, FSCTL_GET_NTFS_VOLUME_DATA, &[])?)
}

/// Whether the volume is marked for a check.
pub fn is_volume_dirty(volume: &File) -> io::Result<bool> {
    let flags = request(volume, FSCTL_IS_VOLUME_DIRTY, &[])?.u32(0)?;
    Ok(flags & VOLUME_IS_DIRTY != 0)
}

/// Which clusters of a volume or snapshot are used, from `first_cluster` on. The answer has at
/// most `max_len` bytes of the bitmap. It has fewer only if the volume ends before.
///
/// Windows may start at an earlier cluster. The answer says where, and the caller has to compare.
pub fn volume_bitmap(volume: &File, first_cluster: u64, max_len: usize) -> io::Result<BitmapPiece> {
    let first_cluster = i64::try_from(first_cluster).map_err(io::Error::other)?;
    let capacity = max_len.checked_add(at::BITS);
    // Windows can refuse a buffer that is smaller than the whole structure with its padding.
    let capacity = capacity
        .ok_or(io::ErrorKind::InvalidInput)?
        .max(size_of::<VOLUME_BITMAP_BUFFER>());
    let answer = request_part(volume, FSCTL_GET_VOLUME_BITMAP, first_cluster, capacity)?;
    answer::bitmap_piece(&answer, max_len)
}

/// Lets this handle read what lies after the last cluster of the file system, up to the end of the
/// volume. That is where NTFS keeps its second boot sector. Nothing on the volume changes, and
/// `volume` must not be open for writing.
pub fn allow_reads_after_the_clusters(volume: &File) -> io::Result<()> {
    request(volume, FSCTL_ALLOW_EXTENDED_DASD_IO, &[]).map(drop)
}

/// The places of the fields that `answer` uses are those of the headers.
const _: () = {
    assert!(offset_of!(VOLUME_DISK_EXTENTS, NumberOfDiskExtents) == 0);
    assert!(offset_of!(VOLUME_DISK_EXTENTS, Extents) == at::EXTENTS);
    assert!(offset_of!(DISK_EXTENT, DiskNumber) == 0);
    assert!(offset_of!(DISK_EXTENT, StartingOffset) == at::EXTENT_OFFSET);
    assert!(offset_of!(DISK_EXTENT, ExtentLength) == at::EXTENT_LEN);
    assert!(size_of::<DISK_EXTENT>() == at::EXTENT_SIZE);
    assert!(offset_of!(NTFS_VOLUME_DATA_BUFFER, NumberSectors) == at::SECTOR_COUNT);
    assert!(offset_of!(NTFS_VOLUME_DATA_BUFFER, TotalClusters) == at::CLUSTER_COUNT);
    assert!(offset_of!(NTFS_VOLUME_DATA_BUFFER, BytesPerSector) == at::SECTOR_SIZE);
    assert!(offset_of!(NTFS_VOLUME_DATA_BUFFER, BytesPerCluster) == at::CLUSTER_SIZE);
    assert!(offset_of!(VOLUME_BITMAP_BUFFER, StartingLcn) == 0);
    assert!(offset_of!(VOLUME_BITMAP_BUFFER, BitmapSize) == at::CLUSTERS_LEFT);
    assert!(offset_of!(VOLUME_BITMAP_BUFFER, Buffer) == at::BITS);
};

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
        assert_eq!(read_disks(&Answer(answer.clone())).unwrap(), [7, 9]);

        // Says that it has two parts, but was cut off.
        for end in 0..first + size_of::<DISK_EXTENT>() {
            assert!(
                read_disks(&Answer(answer[..end].to_vec())).is_err(),
                "{end}"
            );
        }
    }
}
