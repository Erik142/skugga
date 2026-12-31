//! A disk whose volumes are read from their snapshots.

use std::io;
use std::mem;
use std::path::Path;

use skugga_format::manifest::{Consistency, SourceKind};

use super::{SnapshotDevice, SourceDisk, Volume};
use crate::Error;
use crate::source::{BlockSource, Provenance};

/// What lies in a volume comes from its snapshot, and all else from the disk.
pub(super) struct SnapshotSource<'a> {
    pub(super) disk: &'a dyn SourceDisk,
    /// Of the disk, in bytes.
    pub(super) size: u64,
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
        match part {
            Some(Part { volume, device }) => device.read_at(offset - volume.offset, piece)?,
            None => self.disk.read_at(offset, piece)?,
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
}
