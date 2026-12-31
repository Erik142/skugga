//! What Windows runs from, by the names that Windows has for it: a path with a drive letter, or
//! the name of a device such as `\Device\HarddiskVolume1`.

use std::ffi::{OsString, c_void};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::ptr;

use windows_sys::Win32::System::ProcessStatus::{ENUM_PAGE_FILE_INFORMATION, K32EnumPageFilesW};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows_sys::core::{BOOL, PCWSTR, w};

use super::{check, copy_text};

/// The folder of the running Windows. Asks Windows and not an environment variable, which
/// whoever starts the program can set.
pub fn windows_folder() -> io::Result<String> {
    let mut path = [0; 1024];
    let capacity = u32::try_from(path.len()).map_err(io::Error::other)?;
    // SAFETY: `path` is writable for `capacity` units.
    let length = unsafe { GetSystemWindowsDirectoryW(path.as_mut_ptr(), capacity) };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    // A longer path is not written, and its length is returned.
    let length = usize::try_from(length).map_err(io::Error::other)?;
    let path = path.get(..length).ok_or(io::ErrorKind::InvalidData)?;
    unicode(OsString::from_wide(path))
}

/// The boot or EFI partition that Windows was started from. Windows writes it down each time it
/// starts, and has no documented call that returns it.
pub fn system_partition() -> io::Result<String> {
    let mut name = [0_u16; 1024];
    let mut size = u32::try_from(size_of_val(&name)).map_err(io::Error::other)?;
    // SAFETY: both names are constants that end with a zero, the type of the value may be null,
    // and `size` is the size of `name` in bytes.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SYSTEM\Setup"),
            w!("SystemPartition"),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            name.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result.cast_signed()));
    }
    let name: Vec<u16> = name.into_iter().take_while(|&unit| unit != 0).collect();
    unicode(OsString::from_wide(&name))
}

/// The page files in use. Empty only if Windows uses none.
pub fn page_files() -> io::Result<Vec<String>> {
    let mut names: Vec<io::Result<String>> = Vec::new();
    // SAFETY: the function gets the pointer to `names` only until this call returns.
    check(unsafe { K32EnumPageFilesW(Some(add_page_file), (&raw mut names).cast()) })?;
    names.into_iter().collect()
}

/// # Safety
///
/// `names` must point to a `Vec<io::Result<String>>` that nothing else uses meanwhile, and `name`
/// must be null, or point to UTF-16 that ends with a zero.
unsafe extern "system" fn add_page_file(
    names: *mut c_void,
    _: *mut ENUM_PAGE_FILE_INFORMATION,
    name: PCWSTR,
) -> BOOL {
    let name = if name.is_null() {
        Err(io::Error::other("a page file without a name"))
    } else {
        // SAFETY: it is not null, and the caller guarantees the rest.
        unicode(unsafe { copy_text(name) })
    };
    // SAFETY: the caller guarantees it.
    unsafe { &mut *names.cast::<Vec<io::Result<String>>>() }.push(name);
    // Goes on with the next one.
    1
}

fn unicode(text: OsString) -> io::Result<String> {
    let not_unicode = |_| io::Error::other("a name that is not Unicode");
    text.into_string().map_err(not_unicode)
}
