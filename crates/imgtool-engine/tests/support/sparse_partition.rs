//! NTFS partitions of several regions with few used clusters.

use std::ops::Range;

use crate::images::SECTOR;
use crate::ntfs_partition::{Content, NtfsPartition};
use crate::stored_units::Kind;

/// Most chunks have no used cluster, and most others have a single one.
pub struct Sparse {
    pub partition: NtfsPartition,
    chunk_size: usize,
}

impl Sparse {
    /// `len` is the size of the partition, of which `tail` bytes follow the last cluster.
    pub fn new(chunk_size: usize, cluster_size: usize, len: usize, tail: usize) -> Self {
        assert!((len - tail).is_multiple_of(cluster_size));
        let partition = NtfsPartition {
            sector_size: SECTOR,
            cluster_size,
            clusters: (len - tail) / cluster_size,
            tail,
            flags: 0,
        };
        Self {
            partition,
            chunk_size,
        }
    }

    /// Positions in the partition and what their chunks are. The used ones, except for the last
    /// byte of the partition, are in a cluster at the start or at the end of a chunk.
    ///
    /// Regions between the first and the last one are completely unused.
    pub fn kinds(&self) -> [(usize, Kind); 7] {
        let region = 1024 * self.chunk_size;
        let end = self.partition.len() - 1;
        [
            (701 * self.chunk_size - 1, Kind::Data),
            (800 * self.chunk_size, Kind::Data),
            (900 * self.chunk_size, Kind::Zero),
            (region - 1, Kind::Data),
            // The start of the last region.
            (end / region * region, Kind::Data),
            (end, Kind::Data),
            (850 * self.chunk_size, Kind::Unused),
        ]
    }

    pub fn build(&self) -> Content {
        let zero = self.clusters(Kind::Zero);
        let used = [
            vec![self.partition.metadata()],
            self.clusters(Kind::Data),
            zero.clone(),
        ];
        let mut bitmap = vec![0; self.partition.clusters.div_ceil(8)];
        for cluster in used.concat().into_iter().flatten() {
            bitmap[cluster / 8] |= 1 << (cluster % 8);
        }
        self.partition.build(bitmap, &zero)
    }

    /// The clusters at the positions of this kind. What follows the last cluster has none.
    fn clusters(&self, wanted: Kind) -> Vec<Range<usize>> {
        let kinds = self.kinds().into_iter();
        kinds
            .filter(|&(_, kind)| kind == wanted)
            .map(|(at, _)| at / self.partition.cluster_size)
            .filter(|&cluster| cluster < self.partition.clusters)
            .map(|cluster| cluster..cluster + 1)
            .collect()
    }
}
