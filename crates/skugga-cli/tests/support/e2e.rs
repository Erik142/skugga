//! Disks, repositories and files for the end-to-end tests.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::images::{Image, SECTOR, noise};
use crate::ntfs_partition::NtfsPartition;
use crate::support::{CHUNK, Run, Workspace};

// In the byte order of a partition table.
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
const RESERVED: [u8; 16] = *b"\x16\xE3\xC9\xE3\x5C\x0B\xB8\x4D\x81\x7D\xF9\x2D\xF0\x02\x15\xAE";
/// Sectors of the protective MBR and primary table, and of the backup table.
const TABLES: [usize; 2] = [34, 33];

pub const NTFS: NtfsPartition = NtfsPartition {
    sector_size: SECTOR,
    cluster_size: 4096,
    clusters: 1000,
    tail: 3 * SECTOR,
    flags: 0,
};

/// An image, and what restoring its backup must give.
pub struct Disk {
    pub image: Vec<u8>,
    pub restored: Vec<u8>,
}

/// An NTFS partition, a partition of unknown type and a reserved one. Some used clusters and the
/// whole second partition differ between versions; `free` fills clusters that are not used.
pub fn disk(version: u64, free: u8) -> Disk {
    let mut bitmap = vec![0; NTFS.clusters.div_ceil(8)];
    for cluster in 100..148 {
        bitmap[cluster / 8] |= 1 << (cluster % 8);
    }
    let mut ntfs = NTFS.build(bitmap, &[]);
    let cluster = NTFS.cluster_size;
    ntfs.bytes[100 * cluster..104 * cluster].copy_from_slice(&noise(version, 4 * cluster));
    ntfs.bytes[116 * cluster..148 * cluster].copy_from_slice(&noise(99, 32 * cluster));
    ntfs.bytes[500 * cluster..600 * cluster].fill(free);

    let data = noise(100 + version, 8 * CHUNK);
    let parts = [
        (BASIC_DATA, ntfs.bytes.clone()),
        ([1; 16], data),
        (RESERVED, noise(7, CHUNK)),
    ];
    let Image { bytes, partitions } = Image::with_types(SECTOR, &parts);

    // Only the tables, used units and stored partitions; everything else reads as zeros.
    let mut restored = vec![0; bytes.len()];
    let [primary, backup] = TABLES.map(|sectors| sectors * SECTOR);
    let tables = [0..primary, bytes.len() - backup..bytes.len()];
    let start = partitions[0].start;
    let used = ntfs.used.iter().enumerate().filter(|(_, used)| **used);
    let clusters = used.map(|(index, _)| {
        start + index * cluster..partitions[0].end.min(start + (index + 1) * cluster)
    });
    for range in tables
        .into_iter()
        .chain(clusters)
        .chain([partitions[1].clone()])
    {
        restored[range.clone()].copy_from_slice(&bytes[range]);
    }
    Disk {
        image: bytes,
        restored,
    }
}

pub fn repository() -> Workspace {
    let workspace = Workspace::new();
    workspace
        .run([&"init", &"--chunk-size", &"65536"])
        .succeeded();
    workspace
}

/// Writes the image to the same file each time, and returns the id of its backup.
pub fn back_up(workspace: &Workspace, image: &[u8]) -> String {
    let image = workspace.file("disk.img", image);
    let run = workspace.run([&"backup", &image]).succeeded();
    run.field("backup").to_owned()
}

/// A path beside the repository.
pub fn beside(workspace: &Workspace, name: &str) -> PathBuf {
    workspace.repo().with_file_name(name)
}

/// Restores to a new file and compares. Restore needs Unix until M3, so elsewhere nothing is done.
pub fn assert_restores(workspace: &Workspace, backup: &str, expected: &[u8]) {
    if cfg!(unix) {
        let target = beside(workspace, "restored.img");
        workspace.run([&"restore", &backup, &target]).succeeded();
        // Not `assert_eq!`, which would print megabytes.
        assert!(fs::read(&target).unwrap() == expected, "{backup} differs");
        fs::remove_file(target).unwrap();
    }
}

pub fn assert_code(run: &Run, code: i32) {
    assert_eq!(run.code, Some(code), "{run:?}");
}

/// The ids that `list` shows, sorted.
pub fn listed(workspace: &Workspace) -> Vec<String> {
    let run = workspace.run([&"list"]).succeeded();
    let ids = run.stdout.lines().map(|line| line[..32].to_owned());
    let mut ids: Vec<_> = ids.collect();
    ids.sort();
    ids
}

/// The files in a directory of the repository and those below it, sorted.
pub fn files(workspace: &Workspace, directory: &str) -> Vec<PathBuf> {
    let mut files = files_below(&workspace.repo().join(directory));
    files.sort();
    files
}

fn files_below(directory: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(directory).into_iter().flatten();
    let paths = entries.map(|entry| entry.unwrap().path());
    let files = paths.flat_map(|path| match path.is_dir() {
        true => files_below(&path),
        false => vec![path],
    });
    files.collect()
}

pub fn age_tombstones(workspace: &Workspace) {
    let long_ago = SystemTime::now() - Duration::from_secs(73 * 3600);
    for path in files(workspace, "tombstones") {
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(long_ago).unwrap();
    }
}

/// Changes one byte.
pub fn damage(path: &Path, position: usize) {
    let mut bytes = fs::read(path).unwrap();
    bytes[position] ^= 1;
    fs::write(path, bytes).unwrap();
}
