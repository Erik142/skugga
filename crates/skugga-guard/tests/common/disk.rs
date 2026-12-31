//! What the tests of the guard read from a disk by themselves. Nothing here writes.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;

use skugga_guard::{Operation, RepositoryPlace};

const MIB: u64 = 1 << 20;

/// A restore of a repository on a disk that the runner had before the test.
pub fn restore() -> Operation {
    Operation::new(RepositoryPlace {
        path: std::env::temp_dir(),
        id: [0; 16],
        read_id: |_| Err(io::ErrorKind::Unsupported.into()),
    })
}

/// For reading only.
fn open(disk: u32) -> File {
    const FILE_READ_DATA: u32 = 1;
    let path = format!(r"\\.\PhysicalDrive{disk}");
    let mut options = OpenOptions::new();
    options.access_mode(FILE_READ_DATA).open(path).unwrap()
}

fn read(disk: &mut File, start: u64, length: u64) -> Vec<u8> {
    let mut content = vec![0; usize::try_from(length).unwrap()];
    disk.seek(SeekFrom::Start(start)).unwrap();
    disk.read_exact(&mut content).unwrap();
    content
}

/// The attributes, and the first and last MiB.
pub fn state(disk: u32) -> (u64, [Vec<u8>; 2]) {
    let mut disk = open(disk);
    let size = skugga_os::disk::size(&disk).unwrap();
    let attributes = skugga_os::disk::attributes(&disk).unwrap();
    let ends = [0, size - MIB].map(|start| read(&mut disk, start, MIB));
    (attributes, ends)
}

pub fn content(disk: u32) -> Vec<u8> {
    let mut disk = open(disk);
    let size = skugga_os::disk::size(&disk).unwrap();
    read(&mut disk, 0, size)
}
