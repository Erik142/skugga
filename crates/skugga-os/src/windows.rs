//! What Windows tells about an open file. Every call here works on a handle that the caller
//! opened; none opens anything itself.

mod computer;
mod control;
mod create_image;
pub mod disk;
mod folder;
mod lock;
pub mod offline;
mod places;
mod security;
mod share;
mod volume;

use std::ffi::{OsString, c_void};
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::AsRawHandle;
use std::{ptr, slice};

use windows_sys::Win32::Foundation::{
    ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, MAX_PATH, WIN32_ERROR,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FILE_COMPRESSION_INFO, FILE_ID_INFO,
    FILE_INFO_BY_HANDLE_CLASS, FILE_REMOTE_PROTOCOL_INFO, FileBasicInfo, FileCompressionInfo,
    FileIdInfo, FileRemoteProtocolInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    GetVolumeInformationByHandleW,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
use windows_sys::core::{BOOL, PCWSTR};

pub use computer::{computer_name, is_administrator};
pub use create_image::create_image;
pub use folder::program_data;
pub use lock::lock_disk;
pub use places::{page_files, system_partition, windows_folder};
pub use security::{create_admin_file, create_admin_folder, rights};
pub use share::shared_folder;
pub use volume::{
    allow_reads_after_the_clusters, file_system, final_path, is_volume_dirty, ntfs_volume,
    volume_bitmap, volume_disks, volume_extents, volume_length, volume_names, volume_path,
};

use crate::file_id::{FileId, expect_id};

/// The kinds of volume that differ in what a flush of a directory may answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Volume {
    /// Reached through a network, even if the server is this computer.
    Remote,
    LocalNtfs,
    /// Any other file system. Also a network file system that Windows does not report as one.
    OtherLocal,
}

/// Which file or directory `file` is. Fails with [`io::ErrorKind::Unsupported`] if there is no
/// answer, or one that stands for "no identity"; the error of Windows is then its source.
pub fn file_id(file: &File) -> io::Result<FileId> {
    // SAFETY: `FileIdInfo` fills in a `FILE_ID_INFO`, which consists of integers.
    let answer = unsafe { query::<FILE_ID_INFO>(file, FileIdInfo) };
    expect_id(answer.map(|info| FileId {
        volume_serial: info.VolumeSerialNumber,
        file_id: info.FileId.Identifier,
    }))
}

/// How many names a file has.
pub fn link_count(file: &File) -> io::Result<u32> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open for as long as `file` is borrowed, and `info` is a writable
    // structure of the type that this call fills in.
    check(unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) })?;
    Ok(info.nNumberOfLinks)
}

/// When the content or the attributes last changed, in units of 100 ns since 1601. Unlike the
/// modification time, programs do not usually set it back.
pub fn change_time(file: &File) -> io::Result<i64> {
    // SAFETY: `FileBasicInfo` fills in a `FILE_BASIC_INFO`, which consists of integers.
    let info = unsafe { query::<FILE_BASIC_INFO>(file, FileBasicInfo) }?;
    Ok(info.ChangeTime)
}

/// How many bytes of the volume a file occupies. Fails if the file system does not tell, which one
/// without compression and sparse files may not.
pub fn allocated_size(file: &File) -> io::Result<u64> {
    // SAFETY: `FileCompressionInfo` fills in a `FILE_COMPRESSION_INFO`, which consists of
    // integers.
    let info = unsafe { query::<FILE_COMPRESSION_INFO>(file, FileCompressionInfo) }?;
    u64::try_from(info.CompressedFileSize).map_err(io::Error::other)
}

/// Makes a file sparse: ranges that are never written do not occupy space. `file` must be open
/// for writing.
pub fn set_sparse(file: &File) -> io::Result<()> {
    let mut returned = 0;
    // SAFETY: the handle is open for as long as `file` is borrowed. This control code allows a
    // missing input buffer, which means "sparse", and has no output. `returned` is writable and
    // must be given because there is no `OVERLAPPED`.
    check(unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            ptr::null(),
            0,
            ptr::null_mut(),
            0,
            &raw mut returned,
            ptr::null_mut(),
        )
    })
}

/// On what kind of volume a file or directory is.
pub fn volume(file: &File) -> io::Result<Volume> {
    // First, because the name says "NTFS" for a share of such a volume too.
    if is_remote(file)? {
        return Ok(Volume::Remote);
    }
    if is_ntfs(file)? {
        return Ok(Volume::LocalNtfs);
    }
    Ok(Volume::OtherLocal)
}

fn is_remote(file: &File) -> io::Result<bool> {
    Ok(remote_protocol(file)?.is_some())
}

/// The `WNNC_NET_*` number of a network file system. Only one answers this query.
fn remote_protocol(file: &File) -> io::Result<Option<u32>> {
    // SAFETY: `FileRemoteProtocolInfo` fills in a `FILE_REMOTE_PROTOCOL_INFO`, which consists of
    // integers and unions of them.
    match unsafe { query::<FILE_REMOTE_PROTOCOL_INFO>(file, FileRemoteProtocolInfo) } {
        Ok(info) => Ok(Some(info.Protocol)),
        Err(error) if is_unknown_query(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_unknown_query(error: &io::Error) -> bool {
    let codes = [
        ERROR_INVALID_FUNCTION,
        ERROR_NOT_SUPPORTED,
        ERROR_INVALID_PARAMETER,
    ];
    error
        .raw_os_error()
        .is_some_and(|code| codes.contains(&code.cast_unsigned()))
}

fn is_ntfs(file: &File) -> io::Result<bool> {
    const CAPACITY: u32 = MAX_PATH + 1;
    let mut name = [0; CAPACITY as usize];
    // SAFETY: the handle is open for as long as `file` is borrowed. `name` is writable for
    // `CAPACITY` units, and all other outputs may be null.
    check(unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            name.as_mut_ptr(),
            CAPACITY,
        )
    })?;
    let name = name.into_iter().take_while(|&unit| unit != 0);
    Ok(name.eq("NTFS".encode_utf16()))
}

/// Windows refuses a buffer for [`FileRemoteProtocolInfo`] with error 998 (`ERROR_NOACCESS`) if
/// its address is not a multiple of 8, although the structure itself only needs 4.
#[repr(C, align(8))]
struct Aligned<T>(T);

/// Asks for one kind of information about an open file.
///
/// # Safety
///
/// `T` must be the structure that `class` fills in, and every bit pattern must be a valid `T`,
/// because a file system or a server decides what is in it.
unsafe fn query<T: Default>(file: &File, class: FILE_INFO_BY_HANDLE_CLASS) -> io::Result<T> {
    let mut info = Aligned(T::default());
    let size = u32::try_from(size_of::<T>()).map_err(io::Error::other)?;
    // SAFETY: the handle is open for as long as `file` is borrowed, and `info.0` is writable
    // for `size` bytes. The caller guarantees that what is written there is a `T`.
    check(unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            class,
            (&raw mut info.0).cast::<c_void>(),
            size,
        )
    })?;
    Ok(info.0)
}

fn check(result: BOOL) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn has_code(error: &io::Error, code: WIN32_ERROR) -> bool {
    error.raw_os_error() == Some(code.cast_signed())
}

/// Copies a text that Windows returned.
///
/// # Safety
///
/// `text` must point to UTF-16 that ends with a zero and does not change meanwhile.
unsafe fn copy_text(text: PCWSTR) -> OsString {
    let mut length = 0;
    // SAFETY: the caller guarantees a zero at the end, and no unit after it is read.
    while unsafe { *text.add(length) } != 0 {
        length += 1;
    }
    // SAFETY: these units were all read just now, and do not change.
    OsString::from_wide(unsafe { slice::from_raw_parts(text, length) })
}
