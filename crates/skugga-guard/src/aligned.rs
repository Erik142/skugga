//! Reads and writes past the cache of Windows, which needs a buffer with an aligned address. Nothing
//! is added to fill a range up, so no sector outside it is touched.

use std::io;

/// Of the address, in bytes. A multiple of every size of a sector, logical or physical.
const ALIGNMENT: usize = 4096;

/// How much one call reads or writes at most, in bytes. Whole sectors of every size.
const PIECE: usize = 1 << 20;

/// Reads all of `buf` by calls of `read`, which gets a position and an aligned buffer, and returns
/// how much it read.
pub(crate) fn read(
    mut offset: u64,
    mut buf: &mut [u8],
    read: impl Fn(u64, &mut [u8]) -> io::Result<usize>,
) -> io::Result<()> {
    let mut buffer = Buffer::new(buf.len());
    while !buf.is_empty() {
        let piece = buffer.start_of(buf.len());
        let len = read(offset, piece)?;
        if len == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let (done, rest) = buf.split_at_mut(len);
        done.copy_from_slice(&piece[..len]);
        buf = rest;
        offset += len as u64;
    }
    Ok(())
}

/// Writes all of `data` by calls of `write`, which gets a position and aligned content, and
/// returns how much it wrote.
pub(crate) fn write(
    mut offset: u64,
    mut data: &[u8],
    write: impl Fn(u64, &[u8]) -> io::Result<usize>,
) -> io::Result<()> {
    let mut buffer = Buffer::new(data.len());
    while !data.is_empty() {
        let piece = buffer.start_of(data.len());
        piece.copy_from_slice(&data[..piece.len()]);
        let len = write(offset, piece)?;
        if len == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        data = &data[len..];
        offset += len as u64;
    }
    Ok(())
}

struct Buffer {
    bytes: Vec<u8>,
    /// The first aligned byte.
    start: usize,
}

impl Buffer {
    /// For a range of this length.
    fn new(len: usize) -> Self {
        let bytes = vec![0; len.min(PIECE) + ALIGNMENT];
        let start = bytes.as_ptr().align_offset(ALIGNMENT);
        Self { bytes, start }
    }

    /// For the next piece, if `len` bytes of the range are left.
    fn start_of(&mut self, len: usize) -> &mut [u8] {
        &mut self.bytes[self.start..][..len.min(PIECE)]
    }
}

#[cfg(test)]
mod tests;
