//! What the virtual disk service of Windows says. No handle here can change an image.

use std::fmt;
use std::fs::File;
use std::io;
use std::mem::offset_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
};
use windows_sys::Win32::Storage::Vhd::{
    GET_VIRTUAL_DISK_INFO, GET_VIRTUAL_DISK_INFO_0_1, GET_VIRTUAL_DISK_INFO_IDENTIFIER,
    GET_VIRTUAL_DISK_INFO_IS_LOADED, GET_VIRTUAL_DISK_INFO_PARENT_IDENTIFIER,
    GET_VIRTUAL_DISK_INFO_PARENT_LOCATION, GET_VIRTUAL_DISK_INFO_PROVIDER_SUBTYPE,
    GET_VIRTUAL_DISK_INFO_VIRTUAL_DISK_ID, GetStorageDependencyInformation,
    GetVirtualDiskInformation, GetVirtualDiskPhysicalPath, OPEN_VIRTUAL_DISK_FLAG_NONE,
    OPEN_VIRTUAL_DISK_PARAMETERS, OPEN_VIRTUAL_DISK_PARAMETERS_0, OPEN_VIRTUAL_DISK_PARAMETERS_0_0,
    OPEN_VIRTUAL_DISK_PARAMETERS_0_1, OPEN_VIRTUAL_DISK_VERSION_1, OPEN_VIRTUAL_DISK_VERSION_2,
    OpenVirtualDisk, STORAGE_DEPENDENCY_INFO, STORAGE_DEPENDENCY_INFO_TYPE_2,
    STORAGE_DEPENDENCY_INFO_VERSION_2, VIRTUAL_DISK_ACCESS_GET_INFO, VIRTUAL_DISK_ACCESS_NONE,
    VIRTUAL_STORAGE_TYPE, VIRTUAL_STORAGE_TYPE_DEVICE_VHDX, VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
};

use super::{Access, Answer, code, open, succeeded, text_at, wide};

/// One line of the answer of `GetStorageDependencyInformation`.
#[derive(Debug)]
pub struct Dependency {
    flags: i32,
    device_type: u32,
    pub ancestor_level: u32,
    device: Option<String>,
    pub host_volume: Option<String>,
    volume: Option<String>,
    pub relative_path: Option<String>,
}

impl Dependency {
    /// Volume and path within it, joined to a path that can be opened.
    pub fn backing_file(&self) -> Option<PathBuf> {
        let volume = self.host_volume.as_deref()?.trim_end_matches('\\');
        let path = self.relative_path.as_deref()?.trim_start_matches('\\');
        Some(PathBuf::from(format!("{volume}\\{path}")))
    }
}

impl fmt::Display for Dependency {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "level={} flags=0x{:x} type={} device={:?} host_volume={:?} volume={:?} path={:?}",
            self.ancestor_level,
            self.flags,
            self.device_type,
            self.device,
            self.host_volume,
            self.volume,
            self.relative_path
        )
    }
}

/// `flags` are those of `GET_STORAGE_DEPENDENCY_FLAG`.
pub fn dependencies(disk: &File, flags: i32) -> io::Result<Vec<Dependency>> {
    let mut buffer = vec![0_u64; 8192];
    let size = size_of_val(buffer.as_slice());
    let info = buffer.as_mut_ptr().cast::<STORAGE_DEPENDENCY_INFO>();
    // SAFETY: the buffer is aligned for the structure and larger than it.
    unsafe { (*info).Version = STORAGE_DEPENDENCY_INFO_VERSION_2 };
    let mut used = 0;
    // SAFETY: the handle is open while `disk` is borrowed; the size is that of the buffer.
    code(unsafe {
        GetStorageDependencyInformation(disk.as_raw_handle(), flags, size as u32, info, &mut used)
    })?;
    // SAFETY: as above; the call succeeded and filled it in.
    let count = unsafe { (*info).NumberEntries } as usize;
    // SAFETY: only the address of the field is taken.
    let first = unsafe { &raw const (*info).Anonymous }.cast::<STORAGE_DEPENDENCY_INFO_TYPE_2>();
    let room = (size - offset_of!(STORAGE_DEPENDENCY_INFO, Anonymous))
        / size_of::<STORAGE_DEPENDENCY_INFO_TYPE_2>();
    if count > room {
        return Err(io::Error::other(format!("{count} entries do not fit")));
    }
    // SAFETY: `count` entries of version 2, as asked for, lie within the buffer. Their texts end
    // with a zero and lie in the buffer too, which lives until the end of this function.
    Ok((0..count)
        .map(|index| unsafe { dependency(&first.add(index).read()) })
        .collect())
}

/// # Safety
/// The texts of the entry are null or valid and end with a zero.
unsafe fn dependency(entry: &STORAGE_DEPENDENCY_INFO_TYPE_2) -> Dependency {
    // SAFETY: promised by the caller.
    let text = |it| unsafe { text_at(it) };
    Dependency {
        flags: entry.DependencyTypeFlags,
        device_type: entry.VirtualStorageType.DeviceId,
        ancestor_level: entry.AncestorLevel,
        device: text(entry.DependencyDeviceName),
        host_volume: text(entry.HostVolumeName),
        volume: text(entry.DependentVolumeName),
        relative_path: text(entry.DependentVolumeRelativePath),
    }
}

/// Two ways to open an image only for questions, also while it is attached.
#[derive(Debug, Clone, Copy)]
pub enum Mode {
    /// Version 1 of the parameters with depth 0, which means read-only.
    ReadOnlyDepth,
    /// Version 2 with `GetInfoOnly`.
    InfoOnly,
}

pub struct VirtualDisk(OwnedHandle);

impl VirtualDisk {
    pub fn open(image: &Path, mode: Mode) -> io::Result<Self> {
        let kind = VIRTUAL_STORAGE_TYPE {
            DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
            VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
        };
        let mut parameters = OPEN_VIRTUAL_DISK_PARAMETERS::default();
        let access = match mode {
            Mode::ReadOnlyDepth => {
                parameters.Version = OPEN_VIRTUAL_DISK_VERSION_1;
                parameters.Anonymous = OPEN_VIRTUAL_DISK_PARAMETERS_0 {
                    Version1: OPEN_VIRTUAL_DISK_PARAMETERS_0_0 { RWDepth: 0 },
                };
                VIRTUAL_DISK_ACCESS_GET_INFO
            }
            Mode::InfoOnly => {
                parameters.Version = OPEN_VIRTUAL_DISK_VERSION_2;
                parameters.Anonymous = OPEN_VIRTUAL_DISK_PARAMETERS_0 {
                    Version2: OPEN_VIRTUAL_DISK_PARAMETERS_0_1 {
                        GetInfoOnly: 1,
                        ..Default::default()
                    },
                };
                VIRTUAL_DISK_ACCESS_NONE
            }
        };
        let path = wide(&image.display().to_string());
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: all pointers are to values that outlive the call, and the path ends with a zero.
        code(unsafe {
            OpenVirtualDisk(
                &kind,
                path.as_ptr(),
                access,
                OPEN_VIRTUAL_DISK_FLAG_NONE,
                &parameters,
                &mut handle,
            )
        })?;
        // SAFETY: the call succeeded, so the handle is open, belongs to nobody else and is closed
        // by `CloseHandle`.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    /// `\\.\PhysicalDrive<n>`, if the image is attached.
    pub fn physical_path(&self) -> io::Result<String> {
        let mut buffer = [0_u16; 512];
        let mut size = size_of_val(&buffer) as u32;
        // SAFETY: the handle is open, and the size is that of the buffer in bytes.
        code(unsafe {
            GetVirtualDiskPhysicalPath(self.0.as_raw_handle(), &mut size, buffer.as_mut_ptr())
        })?;
        let path = buffer.split(|unit| *unit == 0).next().unwrap_or_default();
        Ok(String::from_utf16_lossy(path))
    }

    pub fn ask(&self, question: Question) -> io::Result<String> {
        let value = offset_of!(GET_VIRTUAL_DISK_INFO, Anonymous);
        Ok(match question {
            Question::Subtype => match self
                .query(GET_VIRTUAL_DISK_INFO_PROVIDER_SUBTYPE)?
                .u32(value)?
            {
                2 => "2(fixed)".to_owned(),
                3 => "3(expandable)".to_owned(),
                4 => "4(differencing)".to_owned(),
                other => other.to_string(),
            },
            Question::ParentLocation => {
                let answer = self.query(GET_VIRTUAL_DISK_INFO_PARENT_LOCATION)?;
                let path = value + offset_of!(GET_VIRTUAL_DISK_INFO_0_1, ParentLocationBuffer);
                format!(
                    "resolved={} path=[{}]",
                    answer.u32(value)?,
                    answer.wide_list(path)
                )
            }
            Question::ParentIdentifier => self
                .query(GET_VIRTUAL_DISK_INFO_PARENT_IDENTIFIER)?
                .guid(value)?,
            Question::Identifier => self.query(GET_VIRTUAL_DISK_INFO_IDENTIFIER)?.guid(value)?,
            Question::DiskId => self
                .query(GET_VIRTUAL_DISK_INFO_VIRTUAL_DISK_ID)?
                .guid(value)?,
            Question::IsLoaded => self
                .query(GET_VIRTUAL_DISK_INFO_IS_LOADED)?
                .u32(value)?
                .to_string(),
        })
    }

    fn query(&self, version: i32) -> io::Result<Answer> {
        let mut buffer = vec![0_u64; 8192];
        let mut size = size_of_val(buffer.as_slice()) as u32;
        let mut used = 0;
        let info = buffer.as_mut_ptr().cast::<GET_VIRTUAL_DISK_INFO>();
        // SAFETY: the buffer is aligned for the structure and larger than it.
        unsafe { (*info).Version = version };
        // SAFETY: the handle is open, and the size is that of the buffer in bytes.
        code(unsafe {
            GetVirtualDiskInformation(self.0.as_raw_handle(), &mut size, info, &mut used)
        })?;
        // The whole buffer, because it is not documented what the used size counts. The rest is
        // zero.
        Ok(Answer::new(&buffer, size_of_val(buffer.as_slice())))
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Question {
    Subtype,
    ParentLocation,
    ParentIdentifier,
    Identifier,
    DiskId,
    IsLoaded,
}

/// Volume serial number and 128-bit file id. Asks for no access to the content.
pub fn file_identity(path: &Path) -> io::Result<String> {
    let file = open(path, Access::None)?;
    let mut info = FILE_ID_INFO::default();
    // SAFETY: the handle is open, and the size is that of the structure of this class.
    succeeded(unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    })?;
    let id = info
        .FileId
        .Identifier
        .map(|byte| format!("{byte:02x}"))
        .concat();
    Ok(format!("{:016x}:{id}", info.VolumeSerialNumber))
}
