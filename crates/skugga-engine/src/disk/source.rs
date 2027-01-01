//! A disk whose volumes are read from their snapshots.

use std::io;
use std::mem;
use std::path::Path;

use skugga_format::manifest::{Consistency, SourceKind};

use super::aligned::read_aligned;
use super::{SnapshotDevice, SourceDisk, Volume};
use crate::Error;
use crate::source::{BlockSource, Provenance};

/// What lies in a volume comes from its snapshot, and all else from the disk.
pub(super) struct SnapshotSource<'a> {
    pub(super) disk: &'a dyn SourceDisk,
    /// Of the disk, in bytes.
    pub(super) size: u64,
    /// Of the disk. Reads of the disk and of the snapshots are aligned to it.
    pub(super) sector_size: usize,
    /// They do not overlap.
    pub(super) parts: Vec<Part>,
}

/// A volume and its snapshot.
pub(super) struct Part {
    pub(super) volume: Volume,
    pub(super) device: Box<dyn SnapshotDevice>,
}

impl SnapshotSource<'_> {
    /// Reads the start of `buf`, up to where a volume starts or ends. Returns the rest.
    fn read_piece<'b>(&self, offset: u64, buf: &'b mut [u8]) -> io::Result<&'b mut [u8]> {
        let holds = |part: &&Part| {
            let start = part.volume.offset;
            (start..start + part.volume.len).contains(&offset)
        };
        let part = self.parts.iter().find(holds);
        let end = match part {
            Some(Part { volume, .. }) => volume.offset + volume.len,
            None => {
                let starts = self.parts.iter().map(|part| part.volume.offset);
                starts
                    .filter(|&start| start > offset)
                    .min()
                    .unwrap_or(u64::MAX)
            }
        };
        let len = usize::try_from(end - offset).map_or(buf.len(), |len| len.min(buf.len()));
        let (piece, rest) = buf.split_at_mut(len);
        // A volume starts and ends between two sectors, so no read of the disk reaches into one.
        match part {
            Some(Part { volume, device }) => {
                let read = |offset, buf: &mut [u8]| device.read_at(offset, buf);
                read_aligned(self.sector_size, offset - volume.offset, piece, read)?;
            }
            None => {
                let read = |offset, buf: &mut [u8]| self.disk.read_at(offset, buf);
                read_aligned(self.sector_size, offset, piece, read)?;
            }
        }
        Ok(rest)
    }
}

impl BlockSource for SnapshotSource<'_> {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let len = buf.len();
            buf = self.read_piece(offset, mem::take(&mut buf))?;
            offset += (len - buf.len()) as u64;
        }
        Ok(())
    }

    /// The content of a snapshot stays the same. Changes of the partition table are not noticed.
    fn check_unchanged(&self) -> io::Result<()> {
        Ok(())
    }

    fn provenance(&self) -> Provenance {
        Provenance {
            kind: SourceKind::Disk,
            consistency: Consistency::Vss,
        }
    }

    fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        let volumes: Vec<_> = self.parts.iter().map(|part| part.volume.clone()).collect();
        self.disk.expect_outside(&volumes, repository)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use proptest::prelude::*;

    use super::*;
    use crate::disk::{BitLocker, BitmapPiece, DiskDescription, VolumeState};

    /// Every byte says where it comes from: 0 for the disk, else a snapshot. It fails outside
    /// `len` bytes.
    struct Filled {
        value: u8,
        len: u64,
    }

    impl Filled {
        fn read(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            let is_inside = offset + buf.len() as u64 <= self.len;
            buf.fill(self.value);
            is_inside
                .then_some(())
                .ok_or(io::ErrorKind::UnexpectedEof.into())
        }
    }

    impl SnapshotDevice for Filled {
        fn size(&self) -> u64 {
            self.len
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            self.read(offset, buf)
        }

        fn volume_state(&self) -> io::Result<VolumeState> {
            unreachable!()
        }

        fn bitmap(&self, _: u64, _: usize) -> io::Result<BitmapPiece> {
            unreachable!()
        }
    }

    impl SourceDisk for Filled {
        fn describe(&self) -> Result<DiskDescription, Error> {
            unreachable!()
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            self.read(offset, buf)
        }

        fn expect_outside(&self, _: &[Volume], _: &Path) -> Result<(), Error> {
            unreachable!()
        }
    }

    fn part(value: u8, offset: u64, len: u64) -> Part {
        Part {
            volume: Volume {
                name: String::new(),
                offset,
                len,
                is_ntfs: true,
                bitlocker: BitLocker::Off,
            },
            device: Box::new(Filled { value, len }),
        }
    }

    #[test]
    fn volumes_are_never_read_from_the_disk() {
        let source = SnapshotSource {
            disk: &Filled { value: 0, len: 20 },
            size: 20,
            sector_size: 1,
            // Not in the order of the disk; two of them touch.
            parts: vec![part(3, 14, 2), part(1, 4, 4), part(2, 8, 3)],
        };
        let expected = [0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 0, 0, 0, 3, 3, 0, 0, 0, 0];
        let ranges = (0..=20).flat_map(|start| (start..=20).map(move |end| start..end));
        for range in ranges {
            let mut bytes = vec![9; range.len()];
            source.read_at(range.start as u64, &mut bytes).unwrap();
            assert_eq!(bytes, expected[range.clone()], "{range:?}");
        }
        let error = source.read_at(19, &mut [0; 2]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    /// A device whose every byte says its position on the disk, and which refuses what is not
    /// aligned, as a snapshot device does.
    struct Strict {
        /// Its position on the disk.
        start: u64,
        sector_size: usize,
        reads: Arc<AtomicUsize>,
    }

    fn byte_at(position: u64) -> u8 {
        (position % 251) as u8
    }

    impl Strict {
        fn read(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            let values = [offset as usize, buf.len(), buf.as_ptr().addr()];
            let is_aligned = values.iter().all(|it| it.is_multiple_of(self.sector_size));
            is_aligned
                .then_some(())
                .ok_or(io::ErrorKind::InvalidInput)?;
            self.reads.fetch_add(1, Ordering::SeqCst);
            (self.start + offset..)
                .zip(buf)
                .for_each(|(position, byte)| *byte = byte_at(position));
            Ok(())
        }
    }

    impl SnapshotDevice for Strict {
        fn size(&self) -> u64 {
            unreachable!()
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            self.read(offset, buf)
        }

        fn volume_state(&self) -> io::Result<VolumeState> {
            unreachable!()
        }

        fn bitmap(&self, _: u64, _: usize) -> io::Result<BitmapPiece> {
            unreachable!()
        }
    }

    impl SourceDisk for Strict {
        fn describe(&self) -> Result<DiskDescription, Error> {
            unreachable!()
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            self.read(offset, buf)
        }

        fn expect_outside(&self, _: &[Volume], _: &Path) -> Result<(), Error> {
            unreachable!()
        }
    }

    /// Reads from a disk of 1024 sectors with one volume. The buffer starts `shift` bytes into
    /// one that is not aligned on purpose.
    fn assert_served(sector_size: usize, offset: u64, len: usize, shift: usize) {
        let sector = sector_size as u64;
        let reads = Arc::default();
        let strict = |start| Strict {
            start,
            sector_size,
            reads: Arc::clone(&reads),
        };
        let mut volume = part(0, 300 * sector, 500 * sector);
        volume.device = Box::new(strict(volume.volume.offset));
        let disk = strict(0);
        let source = SnapshotSource {
            disk: &disk,
            size: 1024 * sector,
            sector_size,
            parts: vec![volume],
        };
        let mut buf = vec![0; shift + len];
        source.read_at(offset, &mut buf[shift..]).unwrap();
        let expected = (offset..).map(byte_at);
        assert!(buf[shift..].iter().copied().eq(expected.take(len)));
        assert_eq!(reads.load(Ordering::SeqCst) == 0, len == 0);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Lengths up to more than two scratch buffers.
        #[test]
        fn any_range_into_any_buffer_is_read_in_whole_sectors(
            sector_size in prop_oneof![Just(512_usize), Just(4096)],
            start in 0..1024 * 4096_u64,
            len in prop_oneof![0..9000_usize, 0..5_usize << 19],
            shift in 0..4096_usize,
        ) {
            let size = 1024 * sector_size as u64;
            let offset = start % size;
            let len = len.min((size - offset) as usize);
            assert_served(sector_size, offset, len, shift);
        }
    }
}
