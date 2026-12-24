//! Corrects the checksums of partition tables, so that the fuzzer gets past them.

#[path = "../../../crates/imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;

use gpt_builder::{ENTRIES_CRC, ENTRIES_LBA, ENTRY_COUNT, ENTRY_SIZE, crc32, put, seal_header};

const SIGNATURE: &[u8] = b"EFI PART";

/// Corrects every header in `bytes`, which start at `offset` on a disk with these sectors: first
/// the checksum of its entries, if they are inside `bytes`, then its own.
pub fn fix_checksums(bytes: &mut [u8], offset: u64, sector_size: usize) {
    for at in (0..bytes.len()).step_by(sector_size) {
        let end = bytes.len().min(at + sector_size);
        // The smallest header.
        if end - at < 92 || !bytes[at..].starts_with(SIGNATURE) {
            continue;
        }
        if let Some((start, len)) = entries(&bytes[at..end], offset, sector_size)
            && let Some(array) = bytes.get(start..).and_then(|rest| rest.get(..len))
        {
            let crc = crc32(array);
            put(&mut bytes[at..], ENTRIES_CRC, &crc.to_le_bytes());
        }
        seal_header(&mut bytes[at..end]);
    }
}

/// Where the header says that the entries are, relative to `offset`.
fn entries(header: &[u8], offset: u64, sector_size: usize) -> Option<(usize, usize)> {
    let number = |at: usize| Some(u32::from_le_bytes(*header.get(at..)?.first_chunk()?));
    let lba = u64::from_le_bytes(*header.get(ENTRIES_LBA..)?.first_chunk()?);
    let start = lba.checked_mul(sector_size as u64)?.checked_sub(offset)?;
    let len = u64::from(number(ENTRY_COUNT)?) * u64::from(number(ENTRY_SIZE)?);
    Some((usize::try_from(start).ok()?, usize::try_from(len).ok()?))
}
