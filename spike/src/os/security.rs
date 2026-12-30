//! Owner and access list of new files and folders, and a look at them as somebody else.

use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    CreateRestrictedToken, CreateWellKnownSid, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE,
    GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, ImpersonateLoggedOnUser,
    OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    RevertToSelf, SECURITY_ATTRIBUTES, SID_AND_ATTRIBUTES, TOKEN_DUPLICATE, TOKEN_IMPERSONATE,
    TOKEN_QUERY, WinBuiltinAdministratorsSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{code, succeeded, text_at, wide};

/// A security descriptor that Windows allocated.
pub struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by Windows for `LocalFree`, and freed only here.
        unsafe { LocalFree(self.0) };
    }
}

impl Descriptor {
    pub fn parse(sddl: &str) -> io::Result<Self> {
        let sddl = wide(sddl);
        let mut descriptor = ptr::null_mut();
        // SAFETY: the text ends with a zero, the result is written to a valid pointer, and its
        // size is not asked for.
        succeeded(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        })?;
        Ok(Self(descriptor))
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

/// Fails if it exists.
pub fn create_folder(path: &Path, rights: &Descriptor) -> io::Result<()> {
    let path = wide(&path.display().to_string());
    // SAFETY: the path ends with a zero, and the descriptor lives longer than the call.
    succeeded(unsafe { CreateDirectoryW(path.as_ptr(), &rights.attributes()) })
}

/// Fails if it exists.
pub fn create_file(path: &Path, rights: &Descriptor) -> io::Result<File> {
    let path = wide(&path.display().to_string());
    // SAFETY: as above.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            FILE_GENERIC_WRITE,
            0,
            &rights.attributes(),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the handle is open and belongs to nobody else.
    Ok(unsafe { File::from_raw_handle(handle) })
}

/// Replaces owner and access list of a file or folder, and stops what it inherits.
pub fn give(path: &Path, rights: &Descriptor) -> io::Result<()> {
    let path = wide(&path.display().to_string());
    let (mut owner, mut list) = (ptr::null_mut(), ptr::null_mut());
    let (mut present, mut defaulted) = (0, 0);
    // SAFETY: the descriptor is valid, and all results are written to valid pointers.
    succeeded(unsafe { GetSecurityDescriptorOwner(rights.0, &mut owner, &mut defaulted) })?;
    // SAFETY: as above.
    succeeded(unsafe {
        GetSecurityDescriptorDacl(rights.0, &mut present, &mut list, &mut defaulted)
    })?;
    // No access list would allow everything to everyone.
    if owner.is_null() || present == 0 || list.is_null() {
        return Err(io::Error::other(
            "the descriptor has no owner or no access list",
        ));
    }
    // SAFETY: the path ends with a zero; owner and list point into the descriptor.
    code(unsafe {
        SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            owner,
            ptr::null_mut(),
            list,
            ptr::null(),
        )
    })
}

/// Owner and access list as SDDL.
pub fn rights_of(path: &Path) -> io::Result<String> {
    const PARTS: u32 = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let path = wide(&path.display().to_string());
    let mut descriptor = ptr::null_mut();
    // SAFETY: the path ends with a zero. Only the whole descriptor is asked for.
    code(unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            PARTS,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut descriptor,
        )
    })?;
    let descriptor = Descriptor(descriptor);
    let mut sddl = ptr::null_mut();
    // SAFETY: the descriptor is valid, and the text is written to a valid pointer.
    succeeded(unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor.0,
            SDDL_REVISION_1,
            PARTS,
            &mut sddl,
            ptr::null_mut(),
        )
    })?;
    // SAFETY: the call succeeded, so this is a text that ends with a zero.
    let text = unsafe { text_at(sddl) };
    // SAFETY: allocated by Windows for `LocalFree`, and not used afterwards.
    unsafe { LocalFree(sddl.cast()) };
    Ok(text.unwrap_or_default())
}

/// This user without the Administrators group and without privileges: what a program without
/// administrator rights is.
pub struct Limited(OwnedHandle);

impl Limited {
    pub fn new() -> io::Result<Self> {
        let mut own = ptr::null_mut();
        let access = TOKEN_DUPLICATE | TOKEN_IMPERSONATE | TOKEN_QUERY;
        // SAFETY: the result is written to a valid pointer.
        succeeded(unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut own) })?;
        // SAFETY: the handle is open and belongs to nobody else.
        let own = unsafe { OwnedHandle::from_raw_handle(own) };
        // Aligned for a SID, and larger than the 68 bytes that one has at most.
        let mut sid = [0_u32; 32];
        let mut size = size_of_val(&sid) as u32;
        // SAFETY: the size is that of the buffer in bytes; this SID needs no domain.
        succeeded(unsafe {
            CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                ptr::null_mut(),
                sid.as_mut_ptr().cast(),
                &mut size,
            )
        })?;
        let disabled = SID_AND_ATTRIBUTES {
            Sid: sid.as_mut_ptr().cast(),
            Attributes: 0,
        };
        let mut limited = ptr::null_mut();
        // SAFETY: the token is open, one SID is passed with the count 1, and the two other lists
        // are empty.
        succeeded(unsafe {
            CreateRestrictedToken(
                own.as_raw_handle(),
                DISABLE_MAX_PRIVILEGE,
                1,
                &disabled,
                0,
                ptr::null(),
                0,
                ptr::null(),
                &mut limited,
            )
        })?;
        // SAFETY: the handle is open and belongs to nobody else.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(limited) }))
    }

    /// Runs `action` with these rights. Ends the process if it cannot go back to its own.
    pub fn run<T>(&self, action: impl FnOnce() -> T) -> io::Result<T> {
        // SAFETY: the token is open.
        succeeded(unsafe { ImpersonateLoggedOnUser(self.0.as_raw_handle()) })?;
        let _back = Back;
        Ok(action())
    }
}

/// Goes back to the own rights when it is dropped, also by a panic.
struct Back;

impl Drop for Back {
    fn drop(&mut self) {
        // SAFETY: has no arguments.
        if unsafe { RevertToSelf() } == 0 {
            std::process::abort();
        }
    }
}
