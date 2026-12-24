//! Random access to the bytes of a disk.

use std::io;
use std::ops::Range;

use crate::Error;

/// A disk or an image of one. Its size does not change.
pub trait BlockSource {
    /// In bytes.
    fn size(&self) -> u64;

    /// Fills `buf` from `offset`, or fails with `UnexpectedEof` if the source ends before.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;

    /// Fails if the content may have changed since the source was opened. The default is for
    /// sources that cannot change.
    fn check_unchanged(&self) -> io::Result<()> {
        Ok(())
    }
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
