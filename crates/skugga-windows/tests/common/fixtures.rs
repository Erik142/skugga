//! The volumes of vss-backup, formatted by Windows on a disk of the harness.

use std::fs::{self, File};
use std::io::Write;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::time::Instant;

use super::device::{self, Device};
use super::reference::{RawVolume, is_set};
use super::vhdx::disks::{Disk, Kind};
use super::vhdx::volumes::{FileSystem, NewVolume};

const MIB: usize = 1 << 20;
/// How many small files are made on a fragmented volume. Every second one is deleted.
const PIECES: usize = 2000;
/// NTFS compresses no larger clusters.
const MAX_COMPRESSED_CLUSTER: u32 = 4096;

/// A new NTFS volume with files. Each has room for what Windows keeps for a snapshot, which is at
/// least 320 MiB, because that would go to another disk otherwise.
#[derive(Debug, Clone, Copy)]
pub struct Fixture {
    pub cluster_size: u32,
    /// All that is free on the disk, if there is no number.
    pub mib: Option<u32>,
    /// Whether it is fragmented and at least 95 % full.
    pub is_full: bool,
}

pub const V1: Fixture = Fixture::new(512);
/// Large, because of the room for a snapshot. Almost all of it is a file that was never written to,
/// which takes space on the volume, but not in the image.
pub const V2: Fixture = Fixture {
    mib: Some(10 << 10),
    is_full: true,
    ..Fixture::new(4096)
};
pub const V3: Fixture = Fixture::new(64 << 10);

impl Fixture {
    /// Of 1 GiB, and mostly empty.
    pub const fn new(cluster_size: u32) -> Self {
        Self {
            cluster_size,
            mib: Some(1 << 10),
            is_full: false,
        }
    }

    pub fn make(self, disk: &Disk) {
        let started = Instant::now();
        let new = NewVolume {
            start_mib: None,
            mib: self.mib,
            file_system: FileSystem::Ntfs {
                cluster_size: self.cluster_size,
            },
        };
        disk.change(Kind::AddVolume(new)).unwrap();
        let root = disk.roots().pop().unwrap();
        self.write_files(&root);
        if self.is_full {
            fill(&root);
        }
        println!("{self:?} made in {:?}", started.elapsed());
    }

    /// The content differs between the volumes of a disk.
    fn write_files(self, root: &Path) {
        let seed = u64::from(self.cluster_size);
        write(&root.join("random"), &random(seed, 32 * MIB));
        // What it leaves behind is not zero, but unused.
        let deleted = root.join("deleted");
        write(&deleted, &random(seed + 1, 16 * MIB));
        fs::remove_file(deleted).unwrap();
        let folder = root.join("folder").join("folder");
        fs::create_dir_all(&folder).unwrap();
        for len in [0, 1, 100, 511, 4096, 65537] {
            write(&folder.join(format!("{len}.bin")), &random(seed + 2, len));
        }
        if self.cluster_size <= MAX_COMPRESSED_CLUSTER {
            write_compressed(&root.join("compressed"), seed);
        }
    }
}

fn write(path: &Path, content: &[u8]) {
    let mut file = File::create_new(path).unwrap();
    file.write_all(content).unwrap();
    file.sync_all().unwrap();
}

/// Text that gets smaller, and then something that does not.
fn write_compressed(path: &Path, seed: u64) {
    const FILE_ATTRIBUTE_COMPRESSED: u32 = 0x800;
    let mut file = File::create_new(path).unwrap();
    device::compress(&file);
    let lines = (0..100_000).map(|line| format!("line {line} of a text about {seed}\r\n"));
    file.write_all(lines.collect::<String>().as_bytes())
        .unwrap();
    file.write_all(&random(seed + 3, MIB)).unwrap();
    file.sync_all().unwrap();
    let attributes = file.metadata().unwrap().file_attributes();
    assert!(
        attributes & FILE_ATTRIBUTE_COMPRESSED != 0,
        "{attributes:#x}"
    );
}

/// Xorshift, of which no part is zero or repeated.
pub fn random(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let words = (0..len.div_ceil(8)).flat_map(|_| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.to_le_bytes()
    });
    let mut bytes: Vec<_> = words.collect();
    bytes.truncate(len);
    bytes
}

/// Takes almost all space, and leaves many gaps of one cluster in what is used.
fn fill(root: &Path) {
    let volume = Device::volume(root.to_str().unwrap());
    let shape = volume.shape();
    // 4.5 %.
    let left = shape.clusters * 45 / 1000;
    let taken = volume.free_clusters() - left;
    let large = File::create_new(root.join("large")).unwrap();
    large.set_len(taken * shape.cluster_size).unwrap();

    // This file grows by a cluster whenever another one is made, so neither is in one piece.
    let mut fragmented = File::create_new(root.join("fragmented")).unwrap();
    let pieces = root.join("pieces");
    fs::create_dir(&pieces).unwrap();
    let path = |piece: usize| pieces.join(piece.to_string());
    for piece in 0..PIECES {
        let len = (piece as u64 + 1) * shape.cluster_size;
        fragmented.set_len(len).unwrap();
        let file = File::create_new(path(piece)).unwrap();
        file.set_len(shape.cluster_size).unwrap();
    }
    for piece in (0..PIECES).step_by(2) {
        fs::remove_file(path(piece)).unwrap();
    }
    let len = usize::try_from(fragmented.metadata().unwrap().len()).unwrap();
    fragmented.write_all(&random(1, len)).unwrap();
    fragmented.sync_all().unwrap();

    let free = volume.free_clusters();
    assert!(free * 20 <= shape.clusters, "{free} clusters are free");
    let gaps = gaps(&volume.bitmap(), shape.clusters);
    println!(
        "{free} of {} clusters are free, in {gaps} gaps",
        shape.clusters
    );
    assert!(gaps >= PIECES / 4, "{gaps} gaps");
}

/// How often an unused cluster follows a used one.
fn gaps(bitmap: &[u8], clusters: u64) -> usize {
    let is_start = |&it: &u64| is_set(bitmap, it - 1) && !is_set(bitmap, it);
    (1..clusters).filter(is_start).count()
}
