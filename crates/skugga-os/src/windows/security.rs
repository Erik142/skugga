//! Owner and access list of files and folders.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce,
    GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_GENERIC_WRITE, WRITE_DAC, WRITE_OWNER,
};

use super::{check, copy_text};
use crate::{AccessEntry, Rights};

/// The owner is Administrators, and only Administrators and SYSTEM have access. Nothing is
/// inherited from the folder above. What is made in the folder gets the same access.
const ADMIN_FOLDER: &str = "O:BAD:P(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)";
const ADMIN_FILE: &str = "O:BAD:P(A;;FA;;;BA)(A;;FA;;;SY)";

/// `ACCESS_ALLOWED_ACE_TYPE` and `ACCESS_DENIED_ACE_TYPE`.
const ALLOWED: u8 = 0;
const DENIED: u8 = 1;

/// Makes a folder that only administrators can use. Fails if something has this path. Needs
/// administrator rights.
pub fn create_admin_folder(path: &Path) -> io::Result<()> {
    let mut path: Vec<u16> = path.as_os_str().encode_wide().collect();
    if path.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    path.push(0);
    let descriptor = Descriptor::parse(ADMIN_FOLDER)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).map_err(io::Error::other)?,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    // SAFETY: the path ends with its only zero, and the descriptor in the attributes lives until
    // the end of this function.
    check(unsafe { CreateDirectoryW(path.as_ptr(), &raw const attributes) })
}

/// Makes an empty file that only administrators can use, and opens it for writing. Fails if
/// something has this path. Needs administrator rights.
///
/// Until this returns, the file has the rights that its folder passes on, so the folder must be
/// one that only administrators can use.
pub fn create_admin_file(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(FILE_GENERIC_WRITE | WRITE_DAC | WRITE_OWNER)
        .open(path)?;
    Descriptor::parse(ADMIN_FILE)?.give_to(&file)?;
    Ok(file)
}

/// Who may do what with an open file or folder. It must have been opened for reading.
pub fn rights(file: &File) -> io::Result<Rights> {
    let (mut owner, mut list) = (ptr::null_mut(), ptr::null_mut());
    let mut descriptor = ptr::null_mut();
    // SAFETY: the handle is open for as long as `file` is borrowed. The outputs are writable,
    // and those that may be null are.
    let result = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            ptr::null_mut(),
            &raw mut list,
            ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    check_code(result)?;
    // Freed at the end of this function. `owner` and `list` point into it.
    let _descriptor = Descriptor(descriptor);
    // SAFETY: the call succeeded, so this is null or a valid SID.
    let owner = unsafe { sid_text(owner) }?;
    let entries = if list.is_null() {
        None
    } else {
        // SAFETY: the call succeeded, so this is a valid access list.
        Some(unsafe { access_entries(list) }?)
    };
    Ok(Rights { owner, entries })
}

/// # Safety
///
/// `list` must point to a valid access list that does not change meanwhile.
unsafe fn access_entries(list: *const ACL) -> io::Result<Vec<AccessEntry>> {
    // SAFETY: the caller guarantees a valid list.
    let count = unsafe { (*list).AceCount };
    let entry = |index| {
        let mut entry: *mut c_void = ptr::null_mut();
        // SAFETY: the caller guarantees a valid list, and `entry` is writable.
        check(unsafe { GetAce(list, index, &raw mut entry) })?;
        // SAFETY: the call succeeded, so this is a valid entry of the list.
        unsafe { access_entry(entry.cast()) }
    };
    (0..u32::from(count)).map(entry).collect()
}

/// # Safety
///
/// `entry` must point to a valid entry of an access list that does not change meanwhile.
unsafe fn access_entry(entry: *const ACE_HEADER) -> io::Result<AccessEntry> {
    // SAFETY: every kind of entry starts with this header.
    match unsafe { (*entry).AceType } {
        ALLOWED => {
            let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: an entry of this kind has this structure.
            let mask = unsafe { (*entry).Mask };
            // SAFETY: as above. The SID starts in the last field and reaches beyond it, but not
            // beyond the entry. Only its address is taken here.
            let sid = unsafe { &raw const (*entry).SidStart };
            // SAFETY: this is the valid SID of the entry.
            let who = unsafe { sid_text(sid.cast_mut().cast()) }?;
            Ok(AccessEntry::Allow { who, mask })
        }
        DENIED => Ok(AccessEntry::Deny),
        _ => Ok(AccessEntry::Other),
    }
}

/// # Safety
///
/// `sid` must be null, or point to a valid SID.
unsafe fn sid_text(sid: PSID) -> io::Result<String> {
    if sid.is_null() {
        return Err(io::Error::other("no owner"));
    }
    let mut text = ptr::null_mut();
    // SAFETY: the caller guarantees a valid SID, and `text` is writable.
    check(unsafe { ConvertSidToStringSidW(sid, &raw mut text) })?;
    // SAFETY: the call succeeded, so this is a text that ends with a zero, and it belongs to
    // this function until it is freed below.
    let copy = unsafe { copy_text(text) };
    // SAFETY: Windows allocated it for `LocalFree`, and nothing points into it any more.
    unsafe { LocalFree(text.cast()) };
    Ok(copy.to_string_lossy().into_owned())
}

/// A valid security descriptor that Windows allocated.
pub(super) struct Descriptor(pub(super) PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: Windows allocated it for `LocalFree`, and it is freed only here.
        unsafe { LocalFree(self.0) };
    }
}

impl Descriptor {
    /// `text` must not contain a zero.
    pub(super) fn parse(text: &str) -> io::Result<Self> {
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let mut descriptor = ptr::null_mut();
        // SAFETY: the text ends with a zero, `descriptor` is writable, and the size of the
        // result may be null.
        check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &raw mut descriptor,
                ptr::null_mut(),
            )
        })?;
        Ok(Self(descriptor))
    }

    /// Replaces owner and access list of an open file, and stops what it inherits.
    fn give_to(&self, file: &File) -> io::Result<()> {
        let (mut owner, mut list) = (ptr::null_mut(), ptr::null_mut());
        let (mut present, mut defaulted) = (0, 0);
        // SAFETY: the descriptor is valid, and the outputs are writable.
        check(unsafe { GetSecurityDescriptorOwner(self.0, &raw mut owner, &raw mut defaulted) })?;
        // SAFETY: as above.
        check(unsafe {
            GetSecurityDescriptorDacl(self.0, &raw mut present, &raw mut list, &raw mut defaulted)
        })?;
        // Without an access list, everything would be allowed to everyone.
        if owner.is_null() || present == 0 || list.is_null() {
            return Err(io::Error::other("no owner or no access list"));
        }
        // SAFETY: the handle is open for as long as `file` is borrowed. Owner and list point
        // into the descriptor, which `self` keeps. The parts that are not set may be null.
        let result = unsafe {
            SetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION
                    | PROTECTED_DACL_SECURITY_INFORMATION,
                owner,
                ptr::null_mut(),
                list,
                ptr::null(),
            )
        };
        check_code(result)
    }
}

/// For calls that return an error code.
fn check_code(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code.cast_signed()))
    }
}
