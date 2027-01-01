//! Disks, volumes and snapshots that are open for reading, and the questions to Windows about
//! them. None of this is code of the backup.

use std::fs::File;
use std::io;
use std::mem::offset_of;
use std::os::windows::fs::FileExt;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::ptr::{null, null_mut};

use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_ALLOW_EXTENDED_DASD_IO, FSCTL_GET_NTFS_VOLUME_DATA, FSCTL_GET_VOLUME_BITMAP,
    FSCTL_LOOKUP_STREAM_FROM_CLUSTER, FSCTL_SET_COMPRESSION, GET_LENGTH_INFORMATION,
    IOCTL_DISK_GET_LENGTH_INFO, IOCTL_STORAGE_QUERY_PROPERTY, LOOKUP_STREAM_FROM_CLUSTER_ENTRY,
    LOOKUP_STREAM_FROM_CLUSTER_INPUT, LOOKUP_STREAM_FROM_CLUSTER_OUTPUT, NTFS_VOLUME_DATA_BUFFER,
    STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR, STORAGE_PROPERTY_QUERY, StorageAccessAlignmentProperty,
    VOLUME_BITMAP_BUFFER,
};

use super::reference::{RawVolume, Shape};

/// Devices refuse memory that is not aligned to the sector.
const ALIGNMENT: usize = 4096;
/// How many clusters Windows is asked about at once, and the room for its answer in words.
const LOOKUPS: usize = 1024;
const LOOKUP_ROOM: usize = 1 << 17;

/// The methods panic if Windows refuses.
pub struct Device {
    path: String,
    file: File,
}

impl Device {
    fn open(path: &str) -> Self {
        let file = File::open(path).unwrap_or_else(|error| panic!("{path}: {error}"));
        let path = path.to_owned();
        Self { path, file }
    }

    pub fn disk(number: u32) -> Self {
        Self::open(&format!(r"\\.\PhysicalDrive{number}"))
    }

    /// A volume or snapshot. With a backslash at the end, the path would name its root folder.
    pub fn volume(path: &str) -> Self {
        let volume = Self::open(path.trim_end_matches('\\'));
        // For what lies after the last cluster. Windows keeps this for each handle.
        volume.ask::<u64>(FSCTL_ALLOW_EXTENDED_DASD_IO, &[], 0);
        volume
    }

    /// In bytes.
    pub fn size(&self) -> u64 {
        self.ask::<u64>(IOCTL_DISK_GET_LENGTH_INFO, &[], 1)[0]
    }

    pub fn physical_sector_size(&self) -> u32 {
        // The query is of the standard type, which is 0.
        let query = [StorageAccessAlignmentProperty, 0, 0];
        let answer = self.ask(IOCTL_STORAGE_QUERY_PROPERTY, &query, 4);
        high_half(answer[2])
    }

    pub fn free_clusters(&self) -> u64 {
        self.ntfs_data()[3]
    }

    fn ntfs_data(&self) -> Vec<u64> {
        let words = size_of::<NTFS_VOLUME_DATA_BUFFER>() / 8;
        self.ask::<u64>(FSCTL_GET_NTFS_VOLUME_DATA, &[], words)
    }

    fn ask<T: Copy>(&self, code: u32, input: &[T], words: usize) -> Vec<u64> {
        let answer = ask(&self.file, code, input, words);
        answer.unwrap_or_else(|error| panic!("{}, {code:#x}: {error}", self.path))
    }
}

impl RawVolume for Device {
    fn shape(&self) -> Shape {
        let data = self.ntfs_data();
        Shape {
            len: self.size(),
            cluster_size: high_half(data[5]).into(),
            clusters: data[2],
        }
    }

    /// In one answer, unlike the backup.
    fn bitmap(&self) -> Vec<u8> {
        let clusters = self.shape().clusters;
        let words = usize::try_from(clusters.div_ceil(64)).unwrap();
        let answer = self.ask(FSCTL_GET_VOLUME_BITMAP, &[0_u64], 2 + words);
        assert_eq!(answer[..2], [0, clusters], "first cluster and number");
        let mut bits: Vec<_> = answer[2..].iter().flat_map(|it| it.to_le_bytes()).collect();
        bits.truncate(usize::try_from(clusters.div_ceil(8)).unwrap());
        bits
    }

    fn read(&self, offset: u64, len: usize) -> Vec<u8> {
        let mut buffer = vec![0; len + ALIGNMENT];
        let start = buffer.as_ptr().addr().wrapping_neg() % ALIGNMENT;
        let mut filled = 0;
        while filled < len {
            let position = offset + filled as u64;
            let rest = &mut buffer[start + filled..start + len];
            let read = self.file.seek_read(rest, position);
            let read = read.unwrap_or_else(|error| panic!("{} at {position}: {error}", self.path));
            assert!(read > 0, "{} ends at {position}", self.path);
            filled += read;
        }
        buffer.copy_within(start..start + len, 0);
        buffer.truncate(len);
        buffer
    }

    fn owners(&self, clusters: &[u64]) -> Vec<(u64, String)> {
        let mut owners = Vec::new();
        for clusters in clusters.chunks(LOOKUPS) {
            // No flags, and the number of clusters in the other half.
            let mut input = vec![(clusters.len() as u64) << 32];
            input.extend(clusters);
            let answer = self.ask(FSCTL_LOOKUP_STREAM_FROM_CLUSTER, &input, LOOKUP_ROOM);
            let answer: Vec<_> = answer.into_iter().flat_map(u64::to_le_bytes).collect();
            owners.extend(read_owners(&answer));
        }
        owners
    }
}

/// The fields of each boot sector that the parser of NTFS reads.
pub fn print_boot_sectors(roots: &[PathBuf]) {
    for root in roots {
        let volume = Device::volume(root.to_str().unwrap());
        let boot = volume.read(0, 4096);
        println!(
            "boot sector: {:?}, per record {:#04x}",
            &boot[11..14],
            boot[64]
        );
    }
}

fn read_owners(answer: &[u8]) -> Vec<(u64, String)> {
    let number = |at: usize| u32::from_le_bytes(answer[at..at + 4].try_into().unwrap());
    let mut at = number(0) as usize;
    let mut owners = Vec::new();
    for _ in 0..number(4) {
        let cluster = u64::from_le_bytes(answer[at + 16..at + 24].try_into().unwrap());
        let (units, _) = answer[at + 24..].as_chunks();
        let name = units.iter().map(|&unit| u16::from_le_bytes(unit));
        let name: Vec<_> = name.take_while(|&unit| unit != 0).collect();
        owners.push((cluster, String::from_utf16_lossy(&name)));
        at += number(at) as usize;
    }
    owners
}

/// Lets NTFS compress what is written to a file, which is empty and open for reading and writing.
pub fn compress(file: &File) {
    /// Leaves the choice to NTFS.
    const COMPRESSION_FORMAT_DEFAULT: u16 = 1;
    ask(
        file,
        FSCTL_SET_COMPRESSION,
        &[COMPRESSION_FORMAT_DEFAULT],
        0,
    )
    .unwrap();
}

/// Sends a control code. The answer has at most `words` words of 8 bytes, and one that does not
/// fit is an error.
fn ask<T: Copy>(file: &File, code: u32, input: &[T], words: usize) -> io::Result<Vec<u64>> {
    let mut answer = vec![0_u64; words];
    let input_start = if input.is_empty() {
        null()
    } else {
        input.as_ptr()
    };
    let input_size = u32::try_from(size_of_val(input)).unwrap();
    let answer_size = u32::try_from(size_of_val(&answer[..])).unwrap();
    let mut returned = 0;
    // SAFETY: the handle is open for as long as `file` is borrowed, and is not used
    // asynchronously, so the call has ended when it returns. The input is readable and the answer
    // writable for the size that is given with it, and `returned` is writable.
    let succeeded = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            code,
            input_start.cast(),
            input_size,
            answer.as_mut_ptr().cast(),
            answer_size,
            &raw mut returned,
            null_mut(),
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    answer.truncate(usize::try_from(returned).unwrap().div_ceil(8));
    Ok(answer)
}

/// The second of two fields of 4 bytes.
const fn high_half(word: u64) -> u32 {
    (word >> 32) as u32
}

/// The places of the fields that are read and written above.
const _: () = {
    assert!(offset_of!(GET_LENGTH_INFORMATION, Length) == 0);
    assert!(offset_of!(STORAGE_PROPERTY_QUERY, PropertyId) == 0);
    assert!(offset_of!(STORAGE_PROPERTY_QUERY, QueryType) == 4);
    assert!(size_of::<STORAGE_PROPERTY_QUERY>() == 12);
    assert!(offset_of!(STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR, BytesPerPhysicalSector) == 20);
    assert!(offset_of!(NTFS_VOLUME_DATA_BUFFER, TotalClusters) == 16);
    assert!(offset_of!(NTFS_VOLUME_DATA_BUFFER, FreeClusters) == 24);
    assert!(offset_of!(NTFS_VOLUME_DATA_BUFFER, BytesPerCluster) == 44);
    assert!(offset_of!(VOLUME_BITMAP_BUFFER, StartingLcn) == 0);
    assert!(offset_of!(VOLUME_BITMAP_BUFFER, BitmapSize) == 8);
    assert!(offset_of!(VOLUME_BITMAP_BUFFER, Buffer) == 16);
    assert!(offset_of!(LOOKUP_STREAM_FROM_CLUSTER_INPUT, NumberOfClusters) == 4);
    assert!(offset_of!(LOOKUP_STREAM_FROM_CLUSTER_INPUT, Cluster) == 8);
    assert!(offset_of!(LOOKUP_STREAM_FROM_CLUSTER_OUTPUT, Offset) == 0);
    assert!(offset_of!(LOOKUP_STREAM_FROM_CLUSTER_OUTPUT, NumberOfMatches) == 4);
    assert!(offset_of!(LOOKUP_STREAM_FROM_CLUSTER_ENTRY, OffsetToNext) == 0);
    assert!(offset_of!(LOOKUP_STREAM_FROM_CLUSTER_ENTRY, Cluster) == 16);
    assert!(offset_of!(LOOKUP_STREAM_FROM_CLUSTER_ENTRY, FileName) == 24);
};
