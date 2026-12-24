//! Partitions with an NTFS volume of any geometry, whose used clusters the test chooses.

use std::ops::Range;

use crate::ntfs_builder::Boot;
use crate::ntfs_image::{START, bit, marked, write_volume};
use crate::ntfs_volume::Volume;

/// `$LogFile` is not accepted if it is smaller.
const LOG_LEN: usize = 50 * 4096;

#[derive(Debug, Clone, Copy)]
pub struct NtfsPartition {
    pub sector_size: usize,
    pub cluster_size: usize,
    pub clusters: usize,
    /// Bytes of the partition after the last cluster.
    pub tail: usize,
    /// 1 marks the volume as dirty.
    pub flags: u16,
}

/// The content of a partition and what is used in it.
pub struct Content {
    pub bytes: Vec<u8>,
    /// One for each cluster, and for each piece of that size in the tail.
    pub used: Vec<bool>,
}

impl NtfsPartition {
    pub const fn len(&self) -> usize {
        self.clusters * self.cluster_size + self.tail
    }

    /// The clusters of the boot sector and all system files, which are at the start.
    pub fn metadata(&self) -> Range<usize> {
        0..self.log().end
    }

    /// `$MFT`, `$Bitmap` and `$LogFile` follow the boot sector in this order.
    fn mft(&self) -> Range<usize> {
        1..1 + (7 * self.record_size()).div_ceil(self.cluster_size)
    }

    pub fn bitmap(&self) -> Range<usize> {
        let start = self.mft().end;
        start..start + self.clusters.div_ceil(8).div_ceil(self.cluster_size)
    }

    fn log(&self) -> Range<usize> {
        let start = self.bitmap().end;
        start..start + LOG_LEN.div_ceil(self.cluster_size)
    }

    fn record_size(&self) -> usize {
        self.sector_size.max(1024)
    }

    fn volume(&self) -> Volume {
        let sectors_per_cluster = self.cluster_size / self.sector_size;
        let run = |clusters: Range<usize>| vec![(clusters.start as u64, clusters.len() as u64)];
        Volume {
            boot: Boot {
                bytes_per_sector: self.sector_size as u16,
                sectors_per_cluster: match sectors_per_cluster {
                    0..=128 => sectors_per_cluster as u8,
                    _ => (sectors_per_cluster.ilog2() as u8).wrapping_neg(),
                },
                clusters_per_record: -(self.record_size().ilog2() as i8),
                total_sectors: (self.clusters * sectors_per_cluster) as u64,
                mft_cluster: self.mft().start as u64,
                ..Boot::DEFAULT
            },
            cluster_size: self.cluster_size,
            record_size: self.record_size(),
            mft: run(self.mft()),
            bitmap: run(self.bitmap()),
            log: run(self.log()),
            flags: self.flags,
        }
    }

    /// `bitmap` has a bit for each cluster; the system clusters are added. Bytes that belong to
    /// no system file are as in [`stamped`], except in the `zero` clusters.
    pub fn build(&self, mut bitmap: Vec<u8>, zero: &[Range<usize>]) -> Content {
        let volume = self.volume();
        // As Windows does, but the bits after the last cluster keep what the test chose.
        bitmap.resize(self.clusters.div_ceil(8), 0);
        let bitmap = marked(&volume, bitmap);
        let mut image = stamped(START + self.len());
        for clusters in zero {
            let bytes = clusters.start * self.cluster_size..clusters.end * self.cluster_size;
            image[START..][bytes].fill(0);
        }
        write_volume(&mut image, &volume, &bitmap);

        let units = self.len().div_ceil(self.cluster_size);
        let used = (0..units).map(|unit| unit >= self.clusters || bit(&bitmap, unit));
        Content {
            used: used.collect(),
            bytes: image.split_off(START),
        }
    }
}

/// Bytes of which no 8 are zero or occur twice.
pub fn stamped(len: usize) -> Vec<u8> {
    let mut bytes = vec![0; len];
    for (word, index) in bytes.chunks_mut(8).zip(1_u64..) {
        // An odd factor gives each index another product.
        let stamp = index.wrapping_mul(0x9e37_79b9_7f4a_7c15).to_le_bytes();
        word.copy_from_slice(&stamp[..word.len()]);
    }
    bytes
}
