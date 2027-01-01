//! Reads from devices, which refuse what is not aligned to their sectors: a snapshot device
//! answers error 87.

use std::io;

/// Longer reads that are not aligned are made in pieces, so that each reader needs no more memory
/// than this besides. It is the length of the usual request of a backup.
const MAX_SCRATCH_LEN: usize = 1 << 20;

/// Fills `buf` from `offset` through calls of `read` whose offset, length and buffer address are
/// multiples of `sector_size`, which is not larger than [`MAX_SCRATCH_LEN`]. No sector is read
/// that has no byte of the range.
pub(super) fn read_aligned(
    sector_size: usize,
    mut offset: u64,
    mut buf: &mut [u8],
    read: impl Fn(u64, &mut [u8]) -> io::Result<()>,
) -> io::Result<()> {
    let is_aligned = offset.is_multiple_of(sector_size as u64)
        && buf.len().is_multiple_of(sector_size)
        && buf.as_ptr().addr().is_multiple_of(sector_size);
    if is_aligned {
        return read(offset, buf);
    }
    // Less than a sector.
    let head = |offset: u64| (offset % sector_size as u64) as usize;
    let span = (head(offset) + buf.len()).next_multiple_of(sector_size);
    let len = span.min(MAX_SCRATCH_LEN);
    let mut scratch = vec![0; len + sector_size - 1];
    let start = scratch.as_ptr().addr().wrapping_neg() % sector_size;
    let scratch = &mut scratch[start..start + len];
    while !buf.is_empty() {
        let skipped = head(offset);
        let len = (skipped + buf.len())
            .next_multiple_of(sector_size)
            .min(scratch.len());
        read(offset - skipped as u64, &mut scratch[..len])?;
        let taken = (len - skipped).min(buf.len());
        let (filled, rest) = buf.split_at_mut(taken);
        filled.copy_from_slice(&scratch[skipped..skipped + taken]);
        buf = rest;
        offset += taken as u64;
    }
    Ok(())
}
