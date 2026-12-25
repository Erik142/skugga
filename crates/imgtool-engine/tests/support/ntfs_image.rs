//! Images with one NTFS volume, for tests that read its allocation.

use imgtool_engine::Error;
use imgtool_engine::source::Provenance;
use std::io;
use std::ops::Range;
use std::path::Path;

use imgtool_engine::source::{BlockSource, MemorySource};

use crate::ntfs_builder::Boot;
use crate::ntfs_volume::Volume;

/// Where the partition lies in the image.
pub const START: usize = 1 << 20;

pub fn partition(len: usize) -> Range<u64> {
    START as u64..(START + len) as u64
}

/// An image that is not zero outside the partition. The volume has 4 KiB clusters: `$MFT` is in
/// clusters 4 and 5, and `$Bitmap` in cluster 7 marks only `Volume::system_clusters`, which are
/// 0, 4 and 7. `$LogFile` is empty, in clusters 10 to 39 and 60 to 79.
pub fn small_image(total_sectors: u64, partition_len: usize) -> Vec<u8> {
    let volume = Volume {
        boot: Boot {
            total_sectors,
            ..Boot::DEFAULT
        },
        cluster_size: 4096,
        record_size: 1024,
        mft: vec![(4, 2)],
        bitmap: vec![(7, 1)],
        log: vec![(10, 30), (60, 20)],
        flags: 0,
    };
    let mut image = vec![0xA5; START + partition_len + 5000];
    image[START..][..partition_len].fill(0);
    write_volume(&mut image, &volume, &marked(&volume, vec![0; 4096]));
    image
}

/// Writes the metadata, the content of `$Bitmap` and an empty `$LogFile`.
pub fn write_volume(image: &mut [u8], volume: &Volume, bitmap: &[u8]) {
    let clusters: u64 = volume.log.iter().map(|&(_, len)| len).sum();
    let log = vec![0xFF; clusters as usize * volume.cluster_size];
    write(image, volume.metadata());
    write(image, volume.place(&volume.bitmap, bitmap));
    write(image, volume.place(&volume.log, &log));
}

/// The content of `$Bitmap` with the system clusters marked as used.
pub fn marked(volume: &Volume, mut content: Vec<u8>) -> Vec<u8> {
    for cluster in volume.system_clusters() {
        content[cluster as usize / 8] |= 1 << (cluster % 8);
    }
    content
}

/// Writes pieces that have their offset in the partition.
fn write(image: &mut [u8], pieces: Vec<(u64, Vec<u8>)>) {
    for (offset, bytes) in pieces {
        image[START + offset as usize..][..bytes.len()].copy_from_slice(&bytes);
    }
}

pub fn bit(bitmap: &[u8], index: usize) -> bool {
    bitmap[index / 8] >> (index % 8) & 1 != 0
}

/// Fails every read that touches a range.
pub struct Damaged {
    pub content: MemorySource,
    pub range: Range<u64>,
}

impl BlockSource for Damaged {
    fn size(&self) -> u64 {
        self.content.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if offset < self.range.end && self.range.start < offset + buf.len() as u64 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.content.read_at(offset, buf)
    }

    fn check_unchanged(&self) -> io::Result<()> {
        Ok(())
    }

    fn provenance(&self) -> Provenance {
        Provenance::IMAGE_FILE
    }

    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }
}
