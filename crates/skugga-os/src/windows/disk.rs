//! What a disk says about itself, which can be asked on a handle without any access. Nothing here
//! changes one.

use std::fs::File;
use std::io;
use std::mem::offset_of;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::ptr;

use windows_sys::Win32::Foundation::ERROR_VIRTDISK_NOT_VIRTUAL_DISK;
use windows_sys::Win32::Storage::FileSystem::{FILE_DEVICE_DISK, QueryDosDeviceW};
use windows_sys::Win32::Storage::Vhd::{
    GET_STORAGE_DEPENDENCY_FLAG_DISK_HANDLE, GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES,
    GetStorageDependencyInformation, STORAGE_DEPENDENCY_INFO, STORAGE_DEPENDENCY_INFO_TYPE_2,
    STORAGE_DEPENDENCY_INFO_VERSION_2,
};
use windows_sys::Win32::System::Ioctl::{
    DISK_GEOMETRY, DISK_GEOMETRY_EX, DRIVE_LAYOUT_INFORMATION_EX, GET_DISK_ATTRIBUTES,
    IOCTL_DISK_GET_DISK_ATTRIBUTES, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
    IOCTL_DISK_GET_DRIVE_LAYOUT_EX, IOCTL_DISK_GET_PARTITION_INFO_EX,
    IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY, PARTITION_INFORMATION_EX,
    PARTITION_STYLE_GPT, PARTITION_STYLE_MBR, PARTITION_STYLE_RAW,
    STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR, STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER,
    STORAGE_PROPERTY_ID, StorageAccessAlignmentProperty, StorageDeviceProperty,
};
use windows_sys::core::PCWSTR;

use super::control::request;
use super::copy_text;
use crate::answer::{self, Answer};
use crate::{BackingImage, DiskDescription, DiskGeometry, DiskLayout, PartitionType};

/// The numbers of all disks, in rising order. Asks for the names of the devices, and opens none.
pub fn numbers() -> io::Result<Vec<u32>> {
    // Far more than a computer has. A longer list is an error.
    let mut names = vec![0; 1 << 20];
    let capacity = u32::try_from(names.len()).map_err(io::Error::other)?;
    // SAFETY: without a name this asks for all of them. `names` is writable for `capacity` units.
    let length = unsafe { QueryDosDeviceW(ptr::null(), names.as_mut_ptr(), capacity) };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    let length = usize::try_from(length).map_err(io::Error::other)?;
    answer::disk_numbers(names.get(..length).ok_or(io::ErrorKind::InvalidData)?)
}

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

/// The size of a physical sector in bytes, as the disk states it. It can be larger than a logical
/// one.
pub fn physical_sector_size(disk: &File) -> io::Result<u32> {
    property(disk, StorageAccessAlignmentProperty)?.u32(offset_of!(
        STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR,
        BytesPerPhysicalSector
    ))
}

/// What the partition table says.
pub fn layout(disk: &File) -> io::Result<DiskLayout> {
    read_layout(&request(disk, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &[])?)
}

fn read_layout(answer: &Answer) -> io::Result<DiskLayout> {
    let style = answer.u32(offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionStyle))?;
    let count = answer.u32(offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionCount))?;
    // The type is the first field of this part, for both kinds of table.
    let first = offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry)
        + offset_of!(PARTITION_INFORMATION_EX, Anonymous);
    let count = usize::try_from(count).map_err(io::Error::other)?;
    let types = (0..count).map(|index| first + index * size_of::<PARTITION_INFORMATION_EX>());
    match style.cast_signed() {
        PARTITION_STYLE_GPT => {
            let kind = |at| {
                answer
                    .bytes(at)
                    .map(|it| PartitionType::Gpt(in_text_order(it)))
            };
            Ok(DiskLayout {
                // The GUID of the disk is the first field of this part.
                guid: Some(answer.bytes(offset_of!(DRIVE_LAYOUT_INFORMATION_EX, Anonymous))?),
                partitions: types.map(kind).collect::<io::Result<_>>()?,
            })
        }
        PARTITION_STYLE_MBR => {
            let kind = |at| answer.bytes(at).map(|[kind]| PartitionType::Mbr(kind));
            Ok(DiskLayout {
                guid: None,
                partitions: types.map(kind).collect::<io::Result<_>>()?,
            })
        }
        PARTITION_STYLE_RAW => Ok(DiskLayout::default()),
        _ => Err(io::Error::other("unknown partition style")),
    }
}

/// The number whose digits are those of the GUID as text. In memory, the first three groups are
/// little-endian numbers.
const fn in_text_order(guid: [u8; 16]) -> u128 {
    let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = guid;
    u128::from_be_bytes([d, c, b, a, f, e, h, g, i, j, k, l, m, n, o, p])
}

/// The `DISK_ATTRIBUTE_*` flags, such as offline and read-only.
pub fn attributes(disk: &File) -> io::Result<u64> {
    let answer = request(disk, IOCTL_DISK_GET_DISK_ATTRIBUTES, &[])?;
    let at = offset_of!(GET_DISK_ATTRIBUTES, Attributes);
    answer.bytes(at).map(u64::from_ne_bytes)
}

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
    fn answer_that_was_cut_off_is_an_error() {
        let bytes = sample();
        for end in 0..bytes.len() {
            let answer = Answer(bytes[..end].to_vec());
            assert!(read_description(&answer).is_err(), "{end}");
        }
    }

    /// A partition table with two entries of these types.
    fn table(style: i32, types: [&[u8]; 2]) -> Vec<u8> {
        let first = offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
        let entry = size_of::<PARTITION_INFORMATION_EX>();
        let mut bytes = vec![0; first + 2 * entry];
        bytes[..4].copy_from_slice(&style.to_ne_bytes());
        bytes[4..8].copy_from_slice(&2_u32.to_ne_bytes());
        bytes[8..24].fill(7);
        for (index, kind) in types.into_iter().enumerate() {
            let at = first + index * entry + offset_of!(PARTITION_INFORMATION_EX, Anonymous);
            bytes[at..at + kind.len()].copy_from_slice(kind);
        }
        bytes
    }

    #[test]
    fn layout_has_the_type_of_every_partition() {
        // E75CAF8F-F680-4CEE-AFA3-B001E56EFC2D, as it is in memory.
        let pool = [
            0x8F, 0xAF, 0x5C, 0xE7, 0x80, 0xF6, 0xEE, 0x4C, 0xAF, 0xA3, 0xB0, 0x01, 0xE5, 0x6E,
            0xFC, 0x2D,
        ];
        let gpt = Answer(table(PARTITION_STYLE_GPT, [&[1; 16], &pool]));
        let expected = DiskLayout {
            guid: Some([7; 16]),
            partitions: vec![
                PartitionType::Gpt(0x01010101_0101_0101_0101_010101010101),
                PartitionType::Gpt(0xE75CAF8F_F680_4CEE_AFA3_B001E56EFC2D),
            ],
        };
        assert_eq!(read_layout(&gpt).unwrap(), expected);

        let mbr = Answer(table(PARTITION_STYLE_MBR, [&[7], &[0x42]]));
        let expected = DiskLayout {
            guid: None,
            partitions: vec![PartitionType::Mbr(7), PartitionType::Mbr(0x42)],
        };
        assert_eq!(read_layout(&mbr).unwrap(), expected);

        // Says that it has two partitions, but was cut off before the end of the last type.
        let last = gpt.0.len() - size_of::<PARTITION_INFORMATION_EX>()
            + offset_of!(PARTITION_INFORMATION_EX, Anonymous);
        let is_error =
            |answer: &Answer, end| read_layout(&Answer(answer.0[..end].to_vec())).is_err();
        assert!((0..last + 16).all(|end| is_error(&gpt, end)));
        assert!((0..=last).all(|end| is_error(&mbr, end)));
        assert!(!is_error(&gpt, last + 16) && !is_error(&mbr, last + 1));
    }
}
