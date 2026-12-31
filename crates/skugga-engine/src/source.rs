//! Random access to the bytes of a disk.

use std::io;
use std::ops::Range;
use std::path::Path;

use skugga_format::manifest::{Consistency, SourceKind};

use crate::Error;

/// A disk or an image of one. Its size does not change.
///
/// A backup reads the content of partitions with several threads at once.
pub trait BlockSource: Sync {
    /// In bytes.
    fn size(&self) -> u64;

    /// Fills `buf` from `offset`. It fails if the source ends before.
    ///
    /// Several threads may call this at once, for any ranges. The source has to serve them in
    /// parallel to be read faster: Windows, for example, works through the requests on one
    /// synchronous handle one after the other. A call that fails does not affect later ones.
    /// Neither the range nor `buf` need be aligned to anything that a device asks for.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;

    /// Fails if the content may have changed since the source was opened.
    fn check_unchanged(&self) -> io::Result<()>;

    /// What a backup records about where its content came from.
    fn provenance(&self) -> Provenance;

    /// Fails if the source belongs to the repository in this directory. A backup deletes files
    /// there.
    fn expect_outside(&self, repository: &Path) -> Result<(), Error>;
}

/// What a source is, and what kept its content from changing while it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Provenance {
    pub kind: SourceKind,
    pub consistency: Consistency,
}

impl Provenance {
    /// A file that was checked not to change.
    pub const IMAGE_FILE: Self = Self {
        kind: SourceKind::ImageFile,
        consistency: Consistency::UnchangedFile,
    };
}

/// A disk image held in memory.
#[derive(Debug, Clone)]
pub struct MemorySource {
    bytes: Vec<u8>,
}

impl MemorySource {
    pub const fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }
}

impl BlockSource for MemorySource {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let bytes = usize::try_from(offset)
            .ok()
            .and_then(|start| self.bytes.get(start..start.checked_add(buf.len())?))
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(bytes);
        Ok(())
    }

    /// Nothing else can reach the bytes.
    fn check_unchanged(&self) -> io::Result<()> {
        Ok(())
    }

    /// Recorded as an image file, which is what such bytes were read from.
    fn provenance(&self) -> Provenance {
        Provenance::IMAGE_FILE
    }

    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }
}

/// Reads a range into a new buffer. The caller bounds its length.
pub(crate) fn read_range(source: &dyn BlockSource, range: Range<u64>) -> Result<Vec<u8>, Error> {
    let failed = |source| Error::Source {
        offset: range.start,
        source,
    };
    let len = usize::try_from(range.end.saturating_sub(range.start))
        .map_err(|_| failed(io::ErrorKind::OutOfMemory.into()))?;
    let mut bytes = vec![0; len];
    source.read_at(range.start, &mut bytes).map_err(failed)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_source_reads_up_to_its_end_and_not_beyond() {
        let source = MemorySource::new(vec![1, 2, 3, 4]);
        assert_eq!(source.size(), 4);
        assert_eq!(read_range(&source, 1..4).unwrap(), [2, 3, 4]);
        assert_eq!(read_range(&source, 4..4).unwrap(), []);

        for (start, end) in [(3, 5), (5, 6), (u64::MAX - 1, u64::MAX)] {
            let result = read_range(&source, start..end);
            assert!(
                matches!(&result, Err(Error::Source { offset, source })
                    if *offset == start && source.kind() == io::ErrorKind::UnexpectedEof),
                "{start}..{end}: {result:?}"
            );
        }
    }
}
