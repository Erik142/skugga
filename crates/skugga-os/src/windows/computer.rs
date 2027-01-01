//! The computer, and what the user may do with it.

use std::io;
use std::ptr;

use windows_sys::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, WinBuiltinAdministratorsSid,
};
use windows_sys::Win32::System::SystemInformation::{
    ComputerNamePhysicalDnsHostname, GetComputerNameExW,
};

use super::check;

/// The name of this computer, without its domain.
pub fn computer_name() -> io::Result<String> {
    let mut name = [0; 1024];
    let mut length = u32::try_from(name.len()).map_err(io::Error::other)?;
    // SAFETY: `name` is writable for `length` units, and `length` is writable.
    check(unsafe {
        GetComputerNameExW(
            ComputerNamePhysicalDnsHostname,
            name.as_mut_ptr(),
            &raw mut length,
        )
    })?;
    let length = usize::try_from(length).map_err(io::Error::other)?;
    let name = name.get(..length).ok_or(io::ErrorKind::InvalidData)?;
    String::from_utf16(name).map_err(io::Error::other)
}

/// Whether this process has the rights of an administrator. A member of that group has them only
/// if the program was started with them.
pub fn is_administrator() -> io::Result<bool> {
    // `SECURITY_MAX_SID_SIZE` is 68 bytes. A SID is aligned as its largest field.
    let mut group = [0_u32; 17];
    let mut size = u32::try_from(size_of_val(&group)).map_err(io::Error::other)?;
    // SAFETY: this group belongs to no domain, so that may be null. `group` is writable for
    // `size` bytes, and `size` is writable.
    check(unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            ptr::null_mut(),
            group.as_mut_ptr().cast(),
            &raw mut size,
        )
    })?;
    let mut is_member = 0;
    // SAFETY: without a token this asks about the calling thread. The call above made `group` a
    // valid SID, and `is_member` is writable.
    check(unsafe {
        CheckTokenMembership(
            ptr::null_mut(),
            group.as_mut_ptr().cast(),
            &raw mut is_member,
        )
    })?;
    Ok(is_member != 0)
}
