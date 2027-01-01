//! Makes the file of a virtual disk. Only the harness of the tests uses this. It attaches nothing, so
//! no disk changes.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Storage::Vhd::{
    CREATE_VIRTUAL_DISK_FLAG_NONE, CREATE_VIRTUAL_DISK_PARAMETERS,
    CREATE_VIRTUAL_DISK_PARAMETERS_0, CREATE_VIRTUAL_DISK_PARAMETERS_0_1,
    CREATE_VIRTUAL_DISK_VERSION_2, CreateVirtualDisk, VIRTUAL_DISK_ACCESS_NONE,
    VIRTUAL_STORAGE_TYPE, VIRTUAL_STORAGE_TYPE_DEVICE_VHDX, VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
};

/// Makes an empty VHDX file for a disk of `size` bytes. The file grows with what is written to the
/// disk. `sector_size` is that of the logical and of the physical sectors, 512 or 4096: Windows
/// formats no cluster that is smaller than a physical sector. Fails if something has this path.
/// The file gets the rights that its folder passes on.
pub fn create_image(path: &Path, size: u64, sector_size: u32) -> io::Result<()> {
    if path.try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let mut path: Vec<u16> = path.as_os_str().encode_wide().collect();
    if path.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    path.push(0);
    let kind = VIRTUAL_STORAGE_TYPE {
        DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
    };
    let parameters = parameters(size, sector_size);
    let mut image = ptr::null_mut();
    // SAFETY: `kind` and `parameters` are readable, and the version names the part of the union
    // that was set. Its paths may be null. `path` ends with its only zero. No security descriptor
    // means that of the folder, no `OVERLAPPED` means that the call has ended when it returns, and
    // `image` is writable.
    let result = unsafe {
        CreateVirtualDisk(
            &raw const kind,
            path.as_ptr(),
            // The only access that this version allows.
            VIRTUAL_DISK_ACCESS_NONE,
            ptr::null_mut(),
            CREATE_VIRTUAL_DISK_FLAG_NONE,
            0,
            &raw const parameters,
            ptr::null(),
            &raw mut image,
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result.cast_signed()));
    }
    // SAFETY: the call succeeded, so this is an open handle that nobody else has. `CloseHandle`
    // closes it, as Windows asks for.
    drop(unsafe { OwnedHandle::from_raw_handle(image) });
    Ok(())
}

/// All that is not named is zero: an id that Windows chooses, blocks of the usual size, and neither
/// a parent nor a disk to copy from.
fn parameters(size: u64, sector_size: u32) -> CREATE_VIRTUAL_DISK_PARAMETERS {
    CREATE_VIRTUAL_DISK_PARAMETERS {
        Version: CREATE_VIRTUAL_DISK_VERSION_2,
        Anonymous: CREATE_VIRTUAL_DISK_PARAMETERS_0 {
            Version2: CREATE_VIRTUAL_DISK_PARAMETERS_0_1 {
                MaximumSize: size,
                SectorSizeInBytes: sector_size,
                PhysicalSectorSizeInBytes: sector_size,
                ..Default::default()
            },
        },
    }
}
