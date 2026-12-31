//! What a disk says about itself, which can be asked on a handle without any access. Only
//! [`take_offline`] changes something.

use std::fs::File;
use std::io;
use std::mem::offset_of;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::ptr;

use windows_sys::Win32::Foundation::ERROR_VIRTDISK_NOT_VIRTUAL_DISK;
use windows_sys::Win32::Storage::FileSystem::FILE_DEVICE_DISK;
use windows_sys::Win32::Storage::Vhd::{
    GET_STORAGE_DEPENDENCY_FLAG_DISK_HANDLE, GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES,
    GetStorageDependencyInformation, STORAGE_DEPENDENCY_INFO, STORAGE_DEPENDENCY_INFO_TYPE_2,
    STORAGE_DEPENDENCY_INFO_VERSION_2,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    DISK_ATTRIBUTE_OFFLINE, DISK_GEOMETRY, DISK_GEOMETRY_EX, DRIVE_LAYOUT_INFORMATION_EX,
    GET_DISK_ATTRIBUTES, IOCTL_DISK_GET_DISK_ATTRIBUTES, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
    IOCTL_DISK_GET_DRIVE_LAYOUT_EX, IOCTL_DISK_GET_PARTITION_INFO_EX,
    IOCTL_DISK_SET_DISK_ATTRIBUTES, IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY,
    PARTITION_INFORMATION_EX, PARTITION_STYLE_GPT, PARTITION_STYLE_MBR, PARTITION_STYLE_RAW,
    SET_DISK_ATTRIBUTES, STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR, STORAGE_DEVICE_DESCRIPTOR,
    STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_ID, StorageAccessAlignmentProperty,
    StorageDeviceProperty,
};
use windows_sys::core::PCWSTR;

use super::{check, copy_text};
use crate::{BackingImage, DiskDescription, DiskGeometry};

/// The number in the name of the disk. Fails for a partition, and for what is no disk.
pub fn number(disk: &File) -> io::Result<u32> {
    let answer = request(disk, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[])?;
    let kind = answer.u32(offset_of!(STORAGE_DEVICE_NUMBER, DeviceType))?;
    let partition = answer.u32(offset_of!(STORAGE_DEVICE_NUMBER, PartitionNumber))?;
    if kind != FILE_DEVICE_DISK || partition != 0 {
        return Err(io::Error::other("not a whole disk"));
    }
    answer.u32(offset_of!(STORAGE_DEVICE_NUMBER, DeviceNumber))
}

pub fn description(disk: &File) -> io::Result<DiskDescription> {
    read_description(&property(disk, StorageDeviceProperty)?)
}

pub fn geometry(disk: &File) -> io::Result<DiskGeometry> {
    let answer = request(disk, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[])?;
    let sector_size =
        offset_of!(DISK_GEOMETRY_EX, Geometry) + offset_of!(DISK_GEOMETRY, BytesPerSector);
    Ok(DiskGeometry {
        size: answer.length(offset_of!(DISK_GEOMETRY_EX, DiskSize))?,
        sector_size: answer.u32(sector_size)?,
    })
}

/// The size in bytes, from another query than [`geometry`].
pub fn size(disk: &File) -> io::Result<u64> {
    let answer = request(disk, IOCTL_DISK_GET_PARTITION_INFO_EX, &[])?;
    // For a handle to a disk, "partition" 0 is the whole disk.
    let partition = answer.u32(offset_of!(PARTITION_INFORMATION_EX, PartitionNumber))?;
    let start = answer.length(offset_of!(PARTITION_INFORMATION_EX, StartingOffset))?;
    if partition != 0 || start != 0 {
        return Err(io::Error::other("the size of a partition"));
    }
    answer.length(offset_of!(PARTITION_INFORMATION_EX, PartitionLength))
}

/// The size of a logical sector in bytes, from another query than [`geometry`].
pub fn sector_size(disk: &File) -> io::Result<u32> {
    property(disk, StorageAccessAlignmentProperty)?.u32(offset_of!(
        STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR,
        BytesPerLogicalSector
    ))
}

/// The disk GUID as it is in memory. Only a disk with a GPT has one.
pub fn guid(disk: &File) -> io::Result<Option<[u8; 16]>> {
    let answer = request(disk, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &[])?;
    let style = answer.u32(offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionStyle))?;
    match style.cast_signed() {
        // The GUID is the first field of this part.
        PARTITION_STYLE_GPT => answer
            .bytes(offset_of!(DRIVE_LAYOUT_INFORMATION_EX, Anonymous))
            .map(Some),
        PARTITION_STYLE_MBR | PARTITION_STYLE_RAW => Ok(None),
        _ => Err(io::Error::other("unknown partition style")),
    }
}

/// The `DISK_ATTRIBUTE_*` flags, such as offline and read-only.
pub fn attributes(disk: &File) -> io::Result<u64> {
    let answer = request(disk, IOCTL_DISK_GET_DISK_ATTRIBUTES, &[])?;
    let at = offset_of!(GET_DISK_ATTRIBUTES, Attributes);
    answer.bytes(at).map(u64::from_ne_bytes)
}

/// Dismounts the volumes of the disk, and keeps Windows from using them until the disk is brought
/// online, also after a restart. Needs a handle that can read and write.
pub fn take_offline(disk: &File) -> io::Result<()> {
    request(disk, IOCTL_DISK_SET_DISK_ATTRIBUTES, &offline_request()?)?;
    if attributes(disk)? & DISK_ATTRIBUTE_OFFLINE == 0 {
        return Err(io::Error::other("the disk is still online"));
    }
    Ok(())
}

/// A `SET_DISK_ATTRIBUTES` that changes nothing but the offline flag.
fn offline_request() -> io::Result<[u32; SET_ATTRIBUTES_WORDS]> {
    let size = u32::try_from(size_of::<SET_DISK_ATTRIBUTES>()).map_err(io::Error::other)?;
    let offline = u32::try_from(DISK_ATTRIBUTE_OFFLINE).map_err(io::Error::other)?;
    let mut request = [0; SET_ATTRIBUTES_WORDS];
    for (at, value) in [
        (offset_of!(SET_DISK_ATTRIBUTES, Version), size),
        (offset_of!(SET_DISK_ATTRIBUTES, Persist), 1),
        // The lower half of each.
        (offset_of!(SET_DISK_ATTRIBUTES, Attributes), offline),
        (offset_of!(SET_DISK_ATTRIBUTES, AttributesMask), offline),
    ] {
        request[at / size_of::<u32>()] = value;
    }
    Ok(request)
}

const SET_ATTRIBUTES_WORDS: usize = size_of::<SET_DISK_ATTRIBUTES>() / size_of::<u32>();

/// The files that hold the content of a virtual disk. There are none if it is no virtual disk.
pub fn backing_images(disk: &File) -> io::Result<Vec<BackingImage>> {
    // Windows refuses `DISK_HANDLE` alone with error 87.
    let flags = GET_STORAGE_DEPENDENCY_FLAG_DISK_HANDLE | GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES;
    let mut buffer = vec![0_u64; 8192];
    let size = size_of_val(buffer.as_slice());
    let info = buffer.as_mut_ptr().cast::<STORAGE_DEPENDENCY_INFO>();
    // SAFETY: the buffer is aligned for this structure and larger than it.
    unsafe { (*info).Version = STORAGE_DEPENDENCY_INFO_VERSION_2 };
    // SAFETY: the handle is open for as long as `disk` is borrowed. `info` is writable for
    // `size` bytes, and the last output may be null.
    let result = unsafe {
        GetStorageDependencyInformation(
            disk.as_raw_handle(),
            flags,
            u32::try_from(size).map_err(io::Error::other)?,
            info,
            ptr::null_mut(),
        )
    };
    match result {
        0 => {}
        ERROR_VIRTDISK_NOT_VIRTUAL_DISK => return Ok(Vec::new()),
        code => return Err(io::Error::from_raw_os_error(code.cast_signed())),
    }
    // SAFETY: as above, and the call succeeded.
    let count = usize::try_from(unsafe { (*info).NumberEntries }).map_err(io::Error::other)?;
    let room = size - offset_of!(STORAGE_DEPENDENCY_INFO, Anonymous);
    if count > room / size_of::<STORAGE_DEPENDENCY_INFO_TYPE_2>() {
        return Err(io::Error::other("more files than fit into the answer"));
    }
    // SAFETY: the field lies in the buffer, and only its address is taken.
    let first = unsafe { &raw const (*info).Anonymous }.cast::<STORAGE_DEPENDENCY_INFO_TYPE_2>();
    // SAFETY: the call succeeded, so `count` entries of this version start there. They were
    // just checked to lie in the buffer, which holds their texts too and is not changed any more.
    let image = |index| unsafe { backing_image(&*first.add(index)) };
    (0..count).map(image).collect()
}

/// # Safety
///
/// The texts of the entry must be null, or end with a zero and not change meanwhile.
unsafe fn backing_image(entry: &STORAGE_DEPENDENCY_INFO_TYPE_2) -> io::Result<BackingImage> {
    // SAFETY: the caller guarantees it.
    let volume = unsafe { text(entry.HostVolumeName) }?;
    // SAFETY: as above.
    let path = unsafe { text(entry.DependentVolumeRelativePath) }?;
    // The volume is `\\?\Volume{...}`. Which of the two has the separator is not documented.
    let (volume, path) = (volume.trim_end_matches('\\'), path.trim_start_matches('\\'));
    if volume.is_empty() || path.is_empty() {
        return Err(io::Error::other("a backing file without a path"));
    }
    Ok(BackingImage {
        path: PathBuf::from(format!(r"{volume}\{path}")),
        ancestors: entry.AncestorLevel,
    })
}

/// # Safety
///
/// `text` must be null, or point to UTF-16 that ends with a zero and does not change meanwhile.
unsafe fn text(text: PCWSTR) -> io::Result<String> {
    if text.is_null() {
        return Err(io::Error::other("a backing file without a path"));
    }
    // SAFETY: it is not null, and the caller guarantees the rest.
    let text = unsafe { copy_text(text) };
    let not_unicode = |_| io::Error::other("a path that is not Unicode");
    text.into_string().map_err(not_unicode)
}

fn property(disk: &File, id: STORAGE_PROPERTY_ID) -> io::Result<Answer> {
    // A `STORAGE_PROPERTY_QUERY`: the property, 0 for the standard query, and no parameters.
    request(
        disk,
        IOCTL_STORAGE_QUERY_PROPERTY,
        &[id.cast_unsigned(), 0, 0],
    )
}

/// Private, so that only the requests of this file can be sent.
fn request(disk: &File, code: u32, input: &[u32]) -> io::Result<Answer> {
    // Aligned for every structure that is asked for, and large enough for a GPT of usual size.
    let mut buffer = vec![0_u64; 4096];
    let mut returned = 0;
    let input_start = if input.is_empty() {
        ptr::null()
    } else {
        input.as_ptr()
    };
    // SAFETY: the handle is open for as long as `disk` is borrowed, and is not used
    // asynchronously, so the call has ended when it returns. Both sizes are those of the buffers
    // in bytes, and an input that is missing has size 0. `returned` is writable and must be given
    // because there is no `OVERLAPPED`.
    check(unsafe {
        DeviceIoControl(
            disk.as_raw_handle(),
            code,
            input_start.cast(),
            u32::try_from(size_of_val(input)).map_err(io::Error::other)?,
            buffer.as_mut_ptr().cast(),
            u32::try_from(size_of_val(buffer.as_slice())).map_err(io::Error::other)?,
            &raw mut returned,
            ptr::null_mut(),
        )
    })?;
    let returned = usize::try_from(returned).map_err(io::Error::other)?;
    let bytes = buffer.iter().flat_map(|word| word.to_ne_bytes());
    Ok(Answer(bytes.take(returned).collect()))
}

/// The bytes that a query returned. What lies beyond them is an error and not a zero.
struct Answer(Vec<u8>);

impl Answer {
    fn bytes<const N: usize>(&self, at: usize) -> io::Result<[u8; N]> {
        let rest = self.0.get(at..).and_then(<[u8]>::first_chunk);
        rest.copied().ok_or_else(too_short)
    }

    fn u32(&self, at: usize) -> io::Result<u32> {
        self.bytes(at).map(u32::from_ne_bytes)
    }

    /// A position or size, which Windows keeps as a signed number.
    fn length(&self, at: usize) -> io::Result<u64> {
        let length = self.bytes(at).map(i64::from_ne_bytes)?;
        u64::try_from(length).map_err(io::Error::other)
    }

    /// The text at the position that is stored at `field`. Position 0 means that there is none.
    fn text(&self, field: usize) -> io::Result<Option<String>> {
        let at = usize::try_from(self.u32(field)?).map_err(io::Error::other)?;
        if at == 0 {
            return Ok(None);
        }
        let rest = self.0.get(at..).ok_or_else(too_short)?;
        let end = rest.iter().position(|&byte| byte == 0);
        let text = &rest[..end.ok_or_else(too_short)?];
        // One character for each byte, so that two different texts never look the same.
        Ok(Some(text.iter().copied().map(char::from).collect()))
    }
}

fn too_short() -> io::Error {
    io::Error::other("the answer is too short")
}

fn read_description(answer: &Answer) -> io::Result<DiskDescription> {
    let bus_type = answer.u32(offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType))?;
    Ok(DiskDescription {
        bus_type: bus_type.cast_signed(),
        serial_number: answer.text(offset_of!(STORAGE_DEVICE_DESCRIPTOR, SerialNumberOffset))?,
        model: answer.text(offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductIdOffset))?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The answer about a virtual disk, with a model and a serial number at the end.
    fn sample() -> Vec<u8> {
        let mut bytes = vec![0; size_of::<STORAGE_DEVICE_DESCRIPTOR>()];
        let texts = u32::try_from(bytes.len()).unwrap();
        let fields = [
            (offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType), 15),
            (
                offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductIdOffset),
                texts,
            ),
            (
                offset_of!(STORAGE_DEVICE_DESCRIPTOR, SerialNumberOffset),
                texts + 5,
            ),
        ];
        for (at, value) in fields {
            bytes[at..at + 4].copy_from_slice(&u32::to_ne_bytes(value));
        }
        bytes.extend(b"Disk\0A \xE5\0");
        bytes
    }

    #[test]
    fn description_has_what_the_answer_names() {
        let mut bytes = sample();
        let mut expected = DiskDescription {
            bus_type: 15,
            serial_number: Some("A \u{e5}".to_owned()),
            model: Some("Disk".to_owned()),
        };
        assert_eq!(read_description(&Answer(bytes.clone())).unwrap(), expected);

        let field = offset_of!(STORAGE_DEVICE_DESCRIPTOR, SerialNumberOffset);
        bytes[field..field + 4].fill(0);
        expected.serial_number = None;
        assert_eq!(read_description(&Answer(bytes)).unwrap(), expected);
    }

    #[test]
    fn offline_request_changes_only_the_offline_flag() {
        // Version, persist, attributes, mask of attributes, reserved.
        let expected = [40, 1, 1, 0, 1, 0, 0, 0, 0, 0];
        assert_eq!(offline_request().unwrap(), expected);
    }

    #[test]
    fn answer_that_was_cut_off_is_an_error() {
        let bytes = sample();
        for end in 0..bytes.len() {
            let answer = Answer(bytes[..end].to_vec());
            assert!(read_description(&answer).is_err(), "{end}");
        }
        let mut negative = Answer(vec![0xFF; 8]);
        assert!(negative.length(0).is_err());
        negative.0.pop();
        assert!(negative.length(0).is_err());
    }
}
