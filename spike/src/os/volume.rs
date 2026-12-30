//! Where Windows, its system partition and its page files lie.

use std::ffi::c_void;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr;

use windows_sys::Wdk::System::SystemInformation::NtQuerySystemInformation;
use windows_sys::Win32::Foundation::UNICODE_STRING;
use windows_sys::Win32::Storage::FileSystem::{
    GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::ProcessStatus::{ENUM_PAGE_FILE_INFORMATION, K32EnumPageFilesW};
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows_sys::Win32::System::SystemInformation::{
    FIRMWARE_TYPE, GetFirmwareType, GetSystemWindowsDirectoryW,
};
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath};
use windows_sys::core::{BOOL, PCWSTR};

use super::disk::extents;
use super::{Access, Answer, code, open, succeeded, text_at, wide};
use crate::names::{Place, place};

pub fn program_data() -> io::Result<PathBuf> {
    let mut path = ptr::null_mut();
    // SAFETY: both pointers are valid, and no token means the current user.
    let result =
        unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, 0, ptr::null_mut(), &mut path) };
    // SAFETY: null, or a text that ends with a zero.
    let text = unsafe { text_at(path) };
    // SAFETY: to be freed also after a failure; null is allowed.
    unsafe { CoTaskMemFree(path.cast()) };
    match text {
        Some(text) if result >= 0 => Ok(PathBuf::from(text)),
        _ => Err(io::Error::from_raw_os_error(result)),
    }
}

pub fn windows_directory() -> io::Result<String> {
    // SAFETY: `fill` passes a buffer and its length.
    fill(|buffer, length| unsafe { GetSystemWindowsDirectoryW(buffer, length) != 0 })
}

/// 1 is BIOS, 2 is UEFI.
pub fn firmware() -> io::Result<FIRMWARE_TYPE> {
    let mut kind = 0;
    // SAFETY: the pointer is valid for the call.
    succeeded(unsafe { GetFirmwareType(&mut kind) })?;
    Ok(kind)
}

/// The numbers of the disks of a file, a folder or a volume. A volume is opened with no access.
pub fn disks_of(name: &str) -> io::Result<Vec<u32>> {
    let device = match place(name) {
        Place::Volume(device) => device,
        Place::Path(path) => volume_of(&path)?,
    };
    println!("Q3 | {name} | volume device | - | {device}");
    extents(&open(Path::new(&device), Access::None)?)
}

/// `\\?\Volume{...}` without the backslash at the end, which would mean its root folder.
fn volume_of(path: &str) -> io::Result<String> {
    let path = wide(path);
    // SAFETY: the path ends with a zero, and `fill` passes a buffer and its length.
    let root =
        fill(|buffer, length| unsafe { GetVolumePathNameW(path.as_ptr(), buffer, length) != 0 })?;
    let root = wide(&root);
    // SAFETY: as above.
    let volume = fill(|buffer, length| unsafe {
        GetVolumeNameForVolumeMountPointW(root.as_ptr(), buffer, length) != 0
    })?;
    Ok(volume.trim_end_matches('\\').to_owned())
}

fn fill(call: impl FnOnce(*mut u16, u32) -> bool) -> io::Result<String> {
    let mut buffer = [0_u16; 1024];
    if !call(buffer.as_mut_ptr(), buffer.len() as u32) {
        return Err(io::Error::last_os_error());
    }
    let text = buffer.split(|unit| *unit == 0).next().unwrap_or_default();
    Ok(String::from_utf16_lossy(text))
}

/// A text below `HKEY_LOCAL_MACHINE`.
pub fn registry_text(key: &str, value: &str) -> io::Result<String> {
    Ok(registry(key, value, RRF_RT_REG_SZ)?.wide_list(0))
}

pub fn registry_number(key: &str, value: &str) -> io::Result<u32> {
    registry(key, value, RRF_RT_REG_DWORD)?.u32(0)
}

fn registry(key: &str, value: &str, kind: u32) -> io::Result<Answer> {
    let (key, value) = (wide(key), wide(value));
    let mut buffer = [0_u64; 256];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: the names end with a zero, and the size is that of the buffer in bytes.
    code(unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            kind,
            ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    })?;
    Ok(Answer::new(&buffer, size as usize))
}

/// The device of the system partition, by a class that Microsoft does not document.
pub fn system_partition_of_the_kernel() -> io::Result<String> {
    const SYSTEM_PARTITION: i32 = 98;
    let mut buffer = [0_u64; 256];
    let mut used = 0;
    // SAFETY: the size is that of the buffer in bytes, which is aligned for the structure.
    let status = unsafe {
        NtQuerySystemInformation(
            SYSTEM_PARTITION,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut used,
        )
    };
    if status < 0 {
        return Err(io::Error::other(format!("NTSTATUS 0x{status:08X}")));
    }
    // SAFETY: the buffer is aligned for the structure and larger than it, and was filled in.
    let name = unsafe { buffer.as_ptr().cast::<UNICODE_STRING>().read() };
    if name.Buffer.is_null() {
        return Err(io::Error::other("no name"));
    }
    // SAFETY: the text lies in the buffer behind the structure, with this length in bytes.
    let units = unsafe { std::slice::from_raw_parts(name.Buffer, usize::from(name.Length) / 2) };
    Ok(String::from_utf16_lossy(units))
}

pub fn page_files() -> io::Result<Vec<String>> {
    let mut names: Vec<String> = Vec::new();
    // SAFETY: the callback gets the pointer to `names` during this call only.
    succeeded(unsafe { K32EnumPageFilesW(Some(add_page_file), (&raw mut names).cast()) })?;
    Ok(names)
}

/// # Safety
/// `names` points to a `Vec<String>` that nobody else uses, and `name` ends with a zero.
unsafe extern "system" fn add_page_file(
    names: *mut c_void,
    _: *mut ENUM_PAGE_FILE_INFORMATION,
    name: PCWSTR,
) -> BOOL {
    // SAFETY: promised by the caller.
    let (names, name) = unsafe { (&mut *names.cast::<Vec<String>>(), text_at(name)) };
    names.push(name.unwrap_or_else(|| "(no name)".to_owned()));
    1
}
