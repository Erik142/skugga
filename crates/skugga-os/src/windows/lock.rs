//! A lock between all processes of this computer that says which disks are being restored.

use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Threading::{
    CreateMutexExW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE,
};

use super::has_code;

/// Takes the lock of the disk with this number, which lasts until the handle is closed, also by the
/// end of the process. `None` if another handle has it. Does not wait, and opens no disk.
///
/// The lock is a mutex that nobody ever owns: that one of this name exists is the lock. Any program
/// can make one, which can only cause a refusal.
pub fn lock_disk(number: u32) -> io::Result<Option<OwnedHandle>> {
    let name = mutex_name(number);
    // SAFETY: the name ends with its only zero. Without attributes, the mutex gets the access list
    // that the user has by default, and no child process inherits the handle.
    let mutex =
        unsafe { CreateMutexExW(ptr::null(), name.as_ptr(), 0, SYNCHRONIZATION_SYNCHRONIZE) };
    // Also set if the call succeeded, and only until the next call.
    let error = io::Error::last_os_error();
    if mutex.is_null() {
        // The access list of one that another account made need not let this one in.
        let is_taken = has_code(&error, ERROR_ACCESS_DENIED) && exists(&name);
        return if is_taken { Ok(None) } else { Err(error) };
    }
    // SAFETY: the call succeeded, so this is an open handle, and nobody else closes it.
    let mutex = unsafe { OwnedHandle::from_raw_handle(mutex) };
    Ok((!has_code(&error, ERROR_ALREADY_EXISTS)).then_some(mutex))
}

/// Whether there is a mutex of this name, also if this account may not open it. `name` ends with its
/// only zero.
fn exists(name: &[u16]) -> bool {
    // SAFETY: the caller guarantees the zero. No child process inherits the handle.
    let mutex = unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) };
    if mutex.is_null() {
        return has_code(&io::Error::last_os_error(), ERROR_ACCESS_DENIED);
    }
    // SAFETY: the call succeeded, so this is an open handle, and nobody else closes it.
    drop(unsafe { OwnedHandle::from_raw_handle(mutex) });
    true
}

/// In the namespace that all sessions share, with a zero at the end.
fn mutex_name(number: u32) -> Vec<u16> {
    let name = format!("Global\\skugga-disk-{number}\0");
    name.encode_utf16().collect()
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::Foundation::ERROR_INVALID_HANDLE;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW};

    use super::super::security::Descriptor;
    use super::*;

    // No computer has disks with these numbers.
    const TAKEN: u32 = u32::MAX;
    const OTHER: u32 = u32::MAX - 1;
    const EVENT: u32 = u32::MAX - 2;
    const FOREIGN: u32 = u32::MAX - 3;

    #[test]
    fn lock_is_taken_until_it_is_dropped() {
        let first = lock_disk(TAKEN).unwrap();
        assert!(first.is_some());
        for _ in 0..2 {
            assert!(lock_disk(TAKEN).unwrap().is_none());
        }
        assert!(lock_disk(OTHER).unwrap().is_some());
        drop(first);
        assert!(lock_disk(TAKEN).unwrap().is_some());
    }

    /// As the lock of another account, whose access list does not name this one.
    #[test]
    fn lock_that_may_not_be_opened_is_taken() {
        let name = mutex_name(FOREIGN);
        // Nobody may do anything with it.
        let descriptor = Descriptor::parse("D:(D;;GA;;;WD)").unwrap();
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        // SAFETY: the name ends with its only zero, and the descriptor in the attributes lives until
        // the end of this function.
        let foreign = unsafe { CreateMutexW(&raw const attributes, 0, name.as_ptr()) };
        assert!(!foreign.is_null());
        // SAFETY: the call succeeded, so this is an open handle, and nobody else closes it.
        let foreign = unsafe { OwnedHandle::from_raw_handle(foreign) };
        assert!(lock_disk(FOREIGN).unwrap().is_none());
        drop(foreign);
        assert!(lock_disk(FOREIGN).unwrap().is_some());
    }

    #[test]
    fn lock_that_cannot_be_taken_is_an_error() {
        let name = mutex_name(EVENT);
        // SAFETY: the name ends with its only zero, and there may be no attributes.
        let event = unsafe { CreateEventW(ptr::null(), 0, 0, name.as_ptr()) };
        assert!(!event.is_null());
        // SAFETY: the call succeeded, so this is an open handle, and nobody else closes it.
        let _event = unsafe { OwnedHandle::from_raw_handle(event) };
        let error = lock_disk(EVENT).unwrap_err();
        assert!(has_code(&error, ERROR_INVALID_HANDLE), "{error:?}");
    }
}
