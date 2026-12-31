//! The used clusters of a volume, as Windows states them for its snapshot (vss-backup FR-15 to
//! FR-18, BR-04).

use std::io;
use std::ops::Range;

use skugga_format::gpt::SectorSize;

use super::SnapshotDevice;
use super::source::{Part, SnapshotSource};
use crate::Error;
use crate::ntfs::bitmap::{check_system_clusters, find_bitmap, used_within};
use crate::ntfs::boot::Geometry;
use crate::ntfs::volume::Failure;
use crate::probe::{FileSystem, NOT_NTFS, VOLUME_SET_MEMBER};
use crate::signature;

/// How much of the bitmap is asked for at once, and what the start of each piece is a multiple
/// of. Windows may align an answer to a page, so that a request for any other place could be
/// answered from an earlier cluster.
const PIECE_LEN: usize = 4096;

/// The volume bitmap of a snapshot. It is asked for piece by piece, whenever a part is needed.
pub(super) struct VolumeBitmap<'a> {
    device: &'a dyn SnapshotDevice,
    partition_len: u64,
    geometry: Geometry,
}

impl<'a> VolumeBitmap<'a> {
    /// Succeeds only if nothing speaks against trusting Windows. `source` has the snapshot of
    /// `part`, `boot_sector` is its first sector, and `sector_size` is that of the disk.
    pub(super) fn read(
        source: &SnapshotSource<'_>,
        part: &'a Part,
        boot_sector: &[u8],
        sector_size: SectorSize,
    ) -> Result<Self, Failure> {
        let range = part.volume.offset..part.volume.offset + part.volume.len;
        if FileSystem::identify(boot_sector) == FileSystem::Unknown {
            return Err(NOT_NTFS.into());
        }
        if signature::is_volume_set_member(source, &range)? {
            return Err(VOLUME_SET_MEMBER.into());
        }
        let bitmap = Self {
            device: &*part.device,
            partition_len: part.volume.len,
            geometry: Geometry::parse(boot_sector, &range, sector_size)?,
        };
        bitmap.check_state()?;
        let file = find_bitmap(source, bitmap.geometry)?;
        check_system_clusters(bitmap.geometry, &file, &|offset, buf| {
            bitmap.fill(offset, buf)
        })?;
        Ok(bitmap)
    }

    fn check_state(&self) -> Result<(), Failure> {
        let state = self.device.volume_state();
        let state = state.map_err(|error| self.failed(error))?;
        if state.is_dirty {
            return Err("the volume is marked as dirty".into());
        }
        if u64::from(state.cluster_size) != self.geometry.cluster_size {
            return Err("Windows and the boot sector state another cluster size".into());
        }
        if state.cluster_count != self.geometry.cluster_count {
            return Err("Windows and the boot sector state another number of clusters".into());
        }
        Ok(())
    }

    /// As [`UsedClusters::within`](crate::probe::UsedClusters::within).
    pub(super) fn within(&self, window: Range<u64>) -> Result<Vec<u8>, Error> {
        used_within(self.geometry, self.partition_len, window, &|offset, buf| {
            self.fill(offset, buf)
        })
    }

    /// Fills `buf` from a byte of the bitmap on.
    fn fill(&self, mut offset: u64, mut buf: &mut [u8]) -> Result<(), Error> {
        while !buf.is_empty() {
            // Less than `PIECE_LEN`.
            let skipped = (offset % PIECE_LEN as u64) as usize;
            let bits = self.piece(offset - skipped as u64)?;
            let bits = bits.get(skipped..).filter(|bits| !bits.is_empty());
            let bits =
                bits.ok_or_else(|| self.failed(unfit("the volume bitmap ends too early")))?;
            let len = bits.len().min(buf.len());
            let (filled, rest) = buf.split_at_mut(len);
            filled.copy_from_slice(&bits[..len]);
            buf = rest;
            offset += len as u64;
        }
        Ok(())
    }

    /// `start` is the first byte, a multiple of `PIECE_LEN`. An answer to another question than
    /// the one asked is an error: read as if it fitted, it would lose data.
    fn piece(&self, start: u64) -> Result<Vec<u8>, Error> {
        let first_cluster = start * 8;
        let left = self.geometry.cluster_count.saturating_sub(first_cluster);
        let len = left.div_ceil(8).min(PIECE_LEN as u64);
        let piece = self.device.bitmap(first_cluster, PIECE_LEN);
        let piece = piece.map_err(|error| self.failed(error))?;
        if piece.first_cluster != first_cluster {
            return Err(self.failed(unfit("the volume bitmap starts at another cluster")));
        }
        if piece.clusters_left != left {
            return Err(self.failed(unfit("the volume bitmap has another number of clusters")));
        }
        if piece.bits.len() as u64 != len {
            return Err(self.failed(unfit("a piece of the volume bitmap has another length")));
        }
        Ok(piece.bits)
    }

    /// The position is that of the volume.
    const fn failed(&self, source: io::Error) -> Error {
        Error::Source {
            offset: self.geometry.start,
            source,
        }
    }
}

fn unfit(detail: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::disk::{BitmapPiece, VolumeState};

    const CLUSTER: u64 = 512;

    /// Windows, asked about a volume whose cluster `n` is used if `is_used(n)`.
    struct Windows {
        clusters: u64,
        /// The first cluster of each request.
        requests: Mutex<Vec<u64>>,
    }

    /// Without a period of a byte or a piece.
    fn is_used(cluster: u64) -> bool {
        cluster.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 62 == 0
    }

    impl SnapshotDevice for Windows {
        fn size(&self) -> u64 {
            unreachable!()
        }

        fn read_at(&self, _: u64, _: &mut [u8]) -> io::Result<()> {
            unreachable!()
        }

        fn volume_state(&self) -> io::Result<VolumeState> {
            unreachable!()
        }

        /// Bits after the last cluster are 0, which must not make anything unused.
        fn bitmap(&self, first_cluster: u64, max_len: usize) -> io::Result<BitmapPiece> {
            self.requests.lock().unwrap().push(first_cluster);
            let clusters_left = self.clusters - first_cluster;
            let len = clusters_left.div_ceil(8).min(max_len as u64);
            let bit = |cluster| u8::from(cluster < self.clusters && is_used(cluster));
            let byte = |first| (0..8).fold(0, |byte, index| byte | bit(first + index) << index);
            let bits = (0..len).map(|index| byte(first_cluster + index * 8));
            Ok(BitmapPiece {
                first_cluster,
                clusters_left,
                bits: bits.collect(),
            })
        }
    }

    impl Windows {
        fn new(clusters: u64) -> Self {
            Self {
                clusters,
                requests: Mutex::default(),
            }
        }

        fn bitmap(&self, tail: u64) -> VolumeBitmap<'_> {
            let mut sector = [0; 512];
            sector[11..13].copy_from_slice(&512_u16.to_le_bytes());
            sector[13] = 1;
            sector[40..48].copy_from_slice(&self.clusters.to_le_bytes());
            sector[64] = 2;
            let partition_len = self.clusters * CLUSTER + tail;
            let geometry = Geometry::parse(&sector, &(0..partition_len), SectorSize::B512);
            VolumeBitmap {
                device: self,
                partition_len,
                geometry: geometry.unwrap(),
            }
        }
    }

    /// Compares every bit of a window, given in clusters, with what Windows says about it.
    fn assert_window(bitmap: &VolumeBitmap<'_>, window: Range<u64>) {
        let Range { start, end } = window;
        let clusters = bitmap.geometry.cluster_count;
        let used = bitmap.within(start * CLUSTER..end * CLUSTER).unwrap();
        let case = format!("{start}..{end} of {clusters} clusters");
        assert_eq!(used.len() as u64, (end - start).div_ceil(8), "{case}");
        for (index, cluster) in (start..start + used.len() as u64 * 8).enumerate() {
            let expected = cluster < end && (cluster >= clusters || is_used(cluster));
            let bit = used[index / 8] >> (index % 8) & 1 != 0;
            assert_eq!(bit, expected, "cluster {cluster} in {case}");
        }
    }

    /// Volumes and windows that end around the edges of bytes and pieces.
    #[test]
    fn every_bit_is_that_of_its_cluster() {
        const PIECE: u64 = PIECE_LEN as u64 * 8;
        const LENS: [u64; 9] = [0, 1, 7, 8, 9, 17, PIECE, PIECE + 9, u64::MAX / 2];
        let sizes = [9, PIECE - 1, PIECE, PIECE + 1, PIECE + 8, 2 * PIECE + 13];
        for (clusters, tail) in sizes
            .into_iter()
            .flat_map(|it| [(it, 0), (it, 9), (it, 17)])
        {
            let windows = Windows::new(clusters);
            let bitmap = windows.bitmap(tail * CLUSTER);
            let units = clusters + tail;
            let starts = [0, 8, PIECE - 8, PIECE, PIECE + 8, clusters / 8 * 8];
            let starts = starts.into_iter().filter(|&start| start <= units);
            let windows_of = |start| LENS.map(|len| start..units.min(start + len));
            let all = starts.flat_map(windows_of);
            all.for_each(|window| assert_window(&bitmap, window));
            let requests = windows.requests.lock().unwrap();
            assert!(requests.iter().all(|it| it.is_multiple_of(PIECE)));
        }
    }

    #[test]
    fn unit_that_the_volume_only_begins_is_used() {
        let windows = Windows::new(16);
        // A partition can end within a cluster.
        let bitmap = windows.bitmap(100);
        let used = bitmap.within(8 * CLUSTER..16 * CLUSTER + 100).unwrap();
        assert_eq!(used.len(), 2);
        assert_eq!(used[1], 1);
    }

    #[test]
    fn request_after_the_last_cluster_is_an_error() {
        let windows = Windows::new(16);
        let result = windows.bitmap(0).fill(1, &mut [0; 2]);
        assert!(
            matches!(&result, Err(Error::Source { source, .. })
                if source.kind() == io::ErrorKind::InvalidData),
            "{result:?}"
        );
    }
}
