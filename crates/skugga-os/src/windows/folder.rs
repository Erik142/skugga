//! Folders that Windows knows by a fixed id.

use std::io;
use std::path::PathBuf;
use std::ptr;

use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath};

use super::copy_text;

/// The folder for the data of all users, usually `C:\ProgramData`. Asks Windows and not the
/// environment variable of that name, which whoever starts the program can set.
pub fn program_data() -> io::Result<PathBuf> {
    let mut path = ptr::null_mut();
    // SAFETY: the id is a constant, no token means the current user, and `path` is writable.
    let result =
        unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, 0, ptr::null_mut(), &raw mut path) };
    let folder = if result < 0 || path.is_null() {
        // An `HRESULT`, which `std` describes too.
        Err(io::Error::from_raw_os_error(result))
    } else {
        // SAFETY: the call succeeded, so this is a text that ends with a zero, and it belongs to
        // this function until it is freed below.
        Ok(PathBuf::from(unsafe { copy_text(path) }))
    };
    // SAFETY: the caller has to free it, also after a failure, and null is allowed. Nothing
    // points into it any more.
    unsafe { CoTaskMemFree(path.cast()) };
    folder
}
