//! A sparse source for the NTFS targets, so that a volume can be large while its input is small.

use std::io;
use std::ops::Range;
use std::path::Path;

use imgtool_engine::Error;
use imgtool_engine::source::{BlockSource, Provenance};

/// Bytes at a position of the source.
pub struct Piece<'a> {
    pub at: u64,
    pub bytes: &'a [u8],
}

impl Piece<'_> {
    /// Copies what a read of `read` wants of this piece into its buffer.
    fn copy_to(&self, read: Range<u64>, buf: &mut [u8]) {
        let range = self.at..self.at + self.bytes.len() as u64;
        if let Some((place, part)) = overlap(range, read) {
            buf[place].copy_from_slice(&self.bytes[part]);
        }
    }
}

/// Reads give the pieces, `fill` inside `filled` where there is no piece, and zeros elsewhere.
pub struct Sparse<'a> {
    pub size: u64,
    pub pieces: Vec<Piece<'a>>,
    pub filled: Vec<Range<u64>>,
    pub fill: u8,
}

impl BlockSource for Sparse<'_> {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let end = offset
            .checked_add(buf.len() as u64)
            .filter(|&end| end <= self.size)
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        buf.fill(0);
        let read = offset..end;
        let filled = self.filled.iter();
        filled
            .filter_map(|range| overlap(range.clone(), read.clone()))
            .for_each(|(place, _)| buf[place].fill(self.fill));
        let pieces = self.pieces.iter();
        pieces.for_each(|piece| piece.copy_to(read.clone(), buf));
        Ok(())
    }

    /// Nothing else can reach the pieces.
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

/// Where the bytes of `range` that a read wants are, in its buffer and in `range`.
fn overlap(range: Range<u64>, read: Range<u64>) -> Option<(Range<usize>, Range<usize>)> {
    let (start, end) = (range.start.max(read.start), range.end.min(read.end));
    let within = |base: u64| (start - base) as usize..(end - base) as usize;
    (start < end).then(|| (within(read.start), within(range.start)))
}
