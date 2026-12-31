//! The folders that this computer shares. Nothing here changes a share.

use std::io;
use std::ptr;

use windows_sys::Win32::Storage::FileSystem::{NetShareGetInfo, SHARE_INFO_2};

use super::copy_text;
use super::volume::with_zero;

/// Error codes of `lmerr.h`: this computer shares nothing, or nothing with this name.
const NERR_SERVER_NOT_STARTED: u32 = 2114;
const NERR_NET_NAME_NOT_FOUND: u32 = 2310;

/// The folder that this computer shares under a name, also for an administrative share such as
/// `C$`. `None` if it has no such share. Needs administrator rights.
///
/// Each answer leaks a few hundred bytes: Windows allocates it, and the call that frees it is in a
/// feature of `windows-sys` that this crate does not have.
pub fn shared_folder(name: &str) -> io::Result<Option<String>> {
    let name = with_zero(name)?;
    let mut info: *mut u8 = ptr::null_mut();
    // SAFETY: no server means this computer, `name` ends with a zero, and `info` is writable.
    let result = unsafe { NetShareGetInfo(ptr::null(), name.as_ptr(), 2, &raw mut info) };
    match result {
        0 => {}
        NERR_SERVER_NOT_STARTED | NERR_NET_NAME_NOT_FOUND => return Ok(None),
        code => return Err(io::Error::from_raw_os_error(code.cast_signed())),
    }
    let without_folder = || io::Error::other("a share without a folder");
    // SAFETY: the call succeeded, so `info` is null or points to this structure, for which Windows
    // has aligned it. It is never freed.
    let info = unsafe { info.cast::<SHARE_INFO_2>().as_ref() }.ok_or_else(without_folder)?;
    if info.shi2_path.is_null() {
        return Err(without_folder());
    }
    // SAFETY: it is not null, so it is a text that ends with a zero, and it is never freed.
    let folder = unsafe { copy_text(info.shi2_path) };
    let folder = folder.into_string().map_err(|_| without_folder())?;
    // As for the pipes of a server.
    if folder.is_empty() {
        return Err(without_folder());
    }
    Ok(Some(folder))
}
