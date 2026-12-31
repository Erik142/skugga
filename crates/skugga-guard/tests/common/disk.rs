//! What the tests of the guard read from a disk by themselves. Nothing here writes.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;

use skugga_guard::{Operation, RepositoryPlace};

const MIB: u64 = 1 << 20;

/// A restore of a repository on a disk that the runner had before the test. The folder for
/// temporary files stands for the repository, and is the only one with its id.
pub fn restore() -> Operation {
    const ID: [u8; 16] = [4; 16];
    Operation::restore(RepositoryPlace {
        path: std::env::temp_dir(),
        id: ID,
        read_id: |folder| {
            let is_same = fs::canonicalize(folder)? == fs::canonicalize(std::env::temp_dir())?;
            Ok(is_same.then_some(ID))
        },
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
