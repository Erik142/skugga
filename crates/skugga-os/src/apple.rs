use std::ffi::{c_int, c_void};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;

/// `ACL_TYPE_EXTENDED` of `<sys/acl.h>`.
const ACL_TYPE_EXTENDED: c_int = 0x100;

// Neither `std` nor `libc` declares these. They are part of libSystem, which is always linked.
unsafe extern "C" {
    fn acl_init(count: c_int) -> *mut c_void;
    fn acl_set_fd_np(fd: c_int, acl: *mut c_void, kind: c_int) -> c_int;
    fn acl_free(object: *mut c_void) -> c_int;
}

/// Runs `fsync` if the full flush failed because it is not supported.
pub(crate) fn or_fsync(full: io::Result<()>, file: &File) -> io::Result<()> {
    match full {
        Err(error) if is_unsupported(&error) => fsync(file),
        result => result,
    }
}

fn is_unsupported(error: &io::Error) -> bool {
    let codes = [libc::ENOTSUP, libc::EINVAL, libc::ENOTTY];
    error
        .raw_os_error()
        .is_some_and(|code| codes.contains(&code))
}

fn fsync(file: &File) -> io::Result<()> {
    // SAFETY: the descriptor is open for as long as `file` is borrowed.
    check(unsafe { libc::fsync(file.as_raw_fd()) })
}

fn check(result: c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(crate) fn remove_acl(file: &File) -> io::Result<()> {
    // SAFETY: allocates an empty list, which is checked for null and freed below.
    let empty = unsafe { acl_init(0) };
    if empty.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is open for as long as `file` is borrowed, and `empty` is the list
    // that was just allocated.
    let set = check(unsafe { acl_set_fd_np(file.as_raw_fd(), empty, ACL_TYPE_EXTENDED) });
    // SAFETY: `empty` came from `acl_init` and is not used again. Freeing it cannot fail then.
    unsafe { acl_free(empty) };
    match set {
        // A file system without such lists has nothing to inherit.
        Err(error) if has_no_lists(&error) => Ok(()),
        result => result,
    }
}

fn has_no_lists(error: &io::Error) -> bool {
    let codes = [libc::ENOTSUP, libc::EOPNOTSUPP];
    error
        .raw_os_error()
        .is_some_and(|code| codes.contains(&code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unsupported_full_flush_falls_back() {
        let file = tempfile::tempfile().unwrap();
        let failed = |code| Err(io::Error::from_raw_os_error(code));

        for code in [libc::ENOTSUP, libc::EINVAL, libc::ENOTTY] {
            assert!(or_fsync(failed(code), &file).is_ok(), "{code}");
        }
        for code in [libc::EIO, libc::ENOSPC, libc::EBADF] {
            let error = or_fsync(failed(code), &file).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(code));
        }
    }
}
