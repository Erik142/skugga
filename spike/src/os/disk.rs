//! What a disk or a volume says about itself.

use std::fs::File;
use std::io;
use std::mem::offset_of;
use std::os::windows::io::AsRawHandle;
use std::ptr;

use windows_sys::Win32::Storage::FileSystem::IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    DISK_ATTRIBUTE_OFFLINE, DISK_ATTRIBUTE_READ_ONLY, DISK_EXTENT, DISK_GEOMETRY, DISK_GEOMETRY_EX,
    DISK_PARTITION_INFO, DRIVE_LAYOUT_INFORMATION_EX, GET_DISK_ATTRIBUTES,
    IOCTL_DISK_GET_DISK_ATTRIBUTES, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
    IOCTL_DISK_GET_DRIVE_LAYOUT_EX, IOCTL_DISK_GET_LENGTH_INFO, IOCTL_DISK_GET_PARTITION_INFO_EX,
    IOCTL_DISK_IS_WRITABLE, IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY,
    IOCTL_STORAGE_READ_CAPACITY, PARTITION_INFORMATION_EX, PARTITION_STYLE_GPT,
    PARTITION_STYLE_MBR, STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR, STORAGE_DEVICE_DESCRIPTOR,
    STORAGE_DEVICE_NUMBER, STORAGE_READ_CAPACITY, StorageAccessAlignmentProperty,
    StorageDeviceIdProperty, StorageDeviceProperty, VOLUME_DISK_EXTENTS,
};

use super::{Answer, succeeded};
use crate::report::Facts;

/// All that a disk or a volume is ever asked. None of it changes anything.
#[derive(Debug, Clone, Copy)]
pub enum Query {
    DeviceDescriptor,
    DeviceId,
    AccessAlignment,
    DeviceNumber,
    Geometry,
    PartitionInfo,
    Length,
    Capacity,
    Layout,
    Attributes,
    IsWritable,
}

impl Query {
    pub fn ask(self, disk: &File) -> io::Result<Facts> {
        let property = |id: i32| {
            // Property, then "standard query", which is 0, then no parameters.
            ioctl(
                disk,
                IOCTL_STORAGE_QUERY_PROPERTY,
                &[id.cast_unsigned(), 0, 0],
            )
        };
        match self {
            Query::DeviceDescriptor => descriptor(&property(StorageDeviceProperty)?),
            Query::DeviceId => device_id(&property(StorageDeviceIdProperty)?),
            Query::AccessAlignment => alignment(&property(StorageAccessAlignmentProperty)?),
            Query::DeviceNumber => number(&ioctl(disk, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[])?),
            Query::Geometry => geometry(&ioctl(disk, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[])?),
            Query::PartitionInfo => whole(&ioctl(disk, IOCTL_DISK_GET_PARTITION_INFO_EX, &[])?),
            Query::Length => {
                let answer = ioctl(disk, IOCTL_DISK_GET_LENGTH_INFO, &[])?;
                Ok(Facts::default().with("size", answer.u64(0)?))
            }
            Query::Capacity => capacity(&ioctl(disk, IOCTL_STORAGE_READ_CAPACITY, &[])?),
            Query::Layout => layout(&ioctl(disk, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &[])?),
            Query::Attributes => attributes(&ioctl(disk, IOCTL_DISK_GET_DISK_ATTRIBUTES, &[])?),
            Query::IsWritable => ioctl(disk, IOCTL_DISK_IS_WRITABLE, &[])
                .map(|_| Facts::default().with("is_writable", true)),
        }
    }
}

/// Private, so that only the requests above can be sent.
fn ioctl(file: &File, request: u32, input: &[u32]) -> io::Result<Answer> {
    // Aligned for every structure that is asked for, and large enough for any layout.
    let mut buffer = vec![0_u64; 4096];
    let mut returned = 0;
    let input_pointer = if input.is_empty() {
        ptr::null()
    } else {
        input.as_ptr()
    };
    // SAFETY: the handle is open while `file` is borrowed and was not opened for overlapped use,
    // so the call has ended when it returns. Both sizes are those of the buffers in bytes.
    succeeded(unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            request,
            input_pointer.cast(),
            size_of_val(input) as u32,
            buffer.as_mut_ptr().cast(),
            size_of_val(buffer.as_slice()) as u32,
            &mut returned,
            ptr::null_mut(),
        )
    })?;
    Ok(Answer::new(&buffer, returned as usize))
}

fn descriptor(answer: &Answer) -> io::Result<Facts> {
    let text = |field: usize| {
        // Offset 0 stands for "the disk has none".
        Ok::<_, io::Error>(match answer.u32(field)? {
            0 => "(none)".to_owned(),
            at => format!("[{}]", answer.ascii(at as usize)),
        })
    };
    let bus = answer.u32(offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType))?;
    let bus_name = match bus {
        1 => "SCSI",
        10 => "SAS",
        11 => "SATA",
        14 => "Virtual",
        15 => "FileBackedVirtual",
        17 => "NVMe",
        _ => "see STORAGE_BUS_TYPE",
    };
    Ok(Facts::default()
        .with("bus_type", format!("{bus}({bus_name})"))
        .with(
            "serial",
            text(offset_of!(STORAGE_DEVICE_DESCRIPTOR, SerialNumberOffset))?,
        )
        .with(
            "vendor",
            text(offset_of!(STORAGE_DEVICE_DESCRIPTOR, VendorIdOffset))?,
        )
        .with(
            "product",
            text(offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductIdOffset))?,
        ))
}

/// The identifiers of SCSI page 0x83, not taken apart.
fn device_id(answer: &Answer) -> io::Result<Facts> {
    let (size, count) = (answer.u32(4)?, answer.u32(8)?);
    let identifiers = answer.hex(12, (size as usize).saturating_sub(12).min(256));
    Ok(Facts::default()
        .with("identifiers", count)
        .with("identifier_bytes", identifiers))
}

fn alignment(answer: &Answer) -> io::Result<Facts> {
    let logical = offset_of!(STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR, BytesPerLogicalSector);
    let physical = offset_of!(STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR, BytesPerPhysicalSector);
    Ok(Facts::default()
        .with("sector", answer.u32(logical)?)
        .with("physical_sector", answer.u32(physical)?))
}

fn number(answer: &Answer) -> io::Result<Facts> {
    let field = |at| answer.u32(at);
    let partition = field(offset_of!(STORAGE_DEVICE_NUMBER, PartitionNumber))?;
    Ok(Facts::default()
        .with(
            "device_type",
            field(offset_of!(STORAGE_DEVICE_NUMBER, DeviceType))?,
        )
        .with(
            "number",
            field(offset_of!(STORAGE_DEVICE_NUMBER, DeviceNumber))?,
        )
        .with("partition", partition.cast_signed()))
}

fn geometry(answer: &Answer) -> io::Result<Facts> {
    let sector = offset_of!(DISK_GEOMETRY_EX, Geometry) + offset_of!(DISK_GEOMETRY, BytesPerSector);
    let partitions = offset_of!(DISK_GEOMETRY_EX, Data);
    let style = answer.u32(partitions + offset_of!(DISK_PARTITION_INFO, PartitionStyle));
    let id = partitions + offset_of!(DISK_PARTITION_INFO, Anonymous);
    let facts = Facts::default()
        .with("size", answer.u64(offset_of!(DISK_GEOMETRY_EX, DiskSize))?)
        .with("sector", answer.u32(sector)?);
    match style {
        Ok(style) => identity(facts, answer, style, id),
        // The part after the size is optional.
        Err(_) => Ok(facts.with("style", "(not in the answer)")),
    }
}

/// Partition style and the GUID or MBR signature at `id`.
fn identity(facts: Facts, answer: &Answer, style: u32, id: usize) -> io::Result<Facts> {
    let facts = facts.with("style", style_name(style));
    Ok(match style.cast_signed() {
        PARTITION_STYLE_GPT => facts.with("guid", answer.guid(id)?),
        PARTITION_STYLE_MBR => facts.with("signature", format!("{:08x}", answer.u32(id)?)),
        _ => facts.with("guid", "(none)"),
    })
}

fn style_name(style: u32) -> String {
    let name = match style.cast_signed() {
        PARTITION_STYLE_GPT => "GPT",
        PARTITION_STYLE_MBR => "MBR",
        _ => "RAW",
    };
    format!("{style}({name})")
}

/// For a handle to a disk, "partition" 0 is the whole disk.
fn whole(answer: &Answer) -> io::Result<Facts> {
    let partition = offset_of!(PARTITION_INFORMATION_EX, PartitionNumber);
    let start = offset_of!(PARTITION_INFORMATION_EX, StartingOffset);
    Ok(Facts::default()
        .with(
            "size",
            answer.u64(offset_of!(PARTITION_INFORMATION_EX, PartitionLength))?,
        )
        .with("start", answer.u64(start)?)
        .with("whole_partition", answer.u32(partition)?))
}

fn capacity(answer: &Answer) -> io::Result<Facts> {
    Ok(Facts::default()
        .with(
            "size",
            answer.u64(offset_of!(STORAGE_READ_CAPACITY, DiskLength))?,
        )
        .with(
            "sector",
            answer.u32(offset_of!(STORAGE_READ_CAPACITY, BlockLength))?,
        ))
}

fn layout(answer: &Answer) -> io::Result<Facts> {
    let style = answer.u32(offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionStyle))?;
    let count = answer.u32(offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionCount))?;
    let id = offset_of!(DRIVE_LAYOUT_INFORMATION_EX, Anonymous);
    let mut facts = identity(Facts::default(), answer, style, id)?.with("partitions", count);
    let first = offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
    for index in 0..count as usize {
        let entry = first + index * size_of::<PARTITION_INFORMATION_EX>();
        let number = offset_of!(PARTITION_INFORMATION_EX, PartitionNumber);
        let kind = entry + offset_of!(PARTITION_INFORMATION_EX, Anonymous);
        let kind = match style.cast_signed() {
            PARTITION_STYLE_GPT => answer.guid(kind)?,
            // Type and boot flag.
            _ => format!("{:02x}/{}", answer.byte(kind)?, answer.byte(kind + 1)?),
        };
        facts.add(
            "partition",
            format!("{}:{kind}", answer.u32(entry + number)?),
        );
    }
    Ok(facts)
}

fn attributes(answer: &Answer) -> io::Result<Facts> {
    let attributes = answer.u64(offset_of!(GET_DISK_ATTRIBUTES, Attributes))?;
    Ok(Facts::default()
        .with("attributes", format!("0x{attributes:x}"))
        .with("offline", attributes & DISK_ATTRIBUTE_OFFLINE != 0)
        .with("read_only", attributes & DISK_ATTRIBUTE_READ_ONLY != 0))
}

/// The numbers of all disks that hold a part of a volume.
pub fn extents(volume: &File) -> io::Result<Vec<u32>> {
    let answer = ioctl(volume, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[])?;
    let count = answer.u32(offset_of!(VOLUME_DISK_EXTENTS, NumberOfDiskExtents))? as usize;
    let first = offset_of!(VOLUME_DISK_EXTENTS, Extents) + offset_of!(DISK_EXTENT, DiskNumber);
    let numbers = (0..count).map(|index| answer.u32(first + index * size_of::<DISK_EXTENT>()));
    numbers.collect()
}
