//! The partitions of a backup: what a restore says about them, and what it clears of those
//! without content.

use std::ops::Range;

use skugga_format::manifest::{Encryption, ManifestContent, StreamContent, UnreadableRanges};

use super::Restore;
use super::plan::Place;
use crate::Error;
use crate::report::{UnreadablePartition, UnstoredPartition};
use crate::target_disk::ends_of;

impl Restore<'_> {
    /// Fills both ends of each partition without content with zeros, if the target would keep old
    /// content there. Returns what was filled, in bytes from the start of the disk.
    pub(super) fn clear_unstored(&mut self) -> Result<Vec<Range<u64>>, Error> {
        if !self.target.keeps_old_content() {
            return Ok(Vec::new());
        }
        let content = self.manifest.content();
        let sector_size = u64::from(content.disk.logical_sector_size);
        let streams = content.streams.iter();
        let unstored = streams.filter(|stream| stream.content == StreamContent::NotStored);
        let ends: Vec<_> = unstored
            .flat_map(|stream| {
                // The manifest is valid, so the partition is on the disk.
                let start = stream.first_lba * sector_size;
                ends_of(start..start + stream.len)
            })
            .filter(|end| !end.is_empty())
            .collect();
        for end in &ends {
            self.before_chunk()?;
            self.write_zeros(Place {
                offset: end.start,
                len: end.end - end.start,
            })?;
        }
        Ok(ends)
    }
}

pub(super) fn holds_bitlocker(content: &ManifestContent) -> bool {
    let mut streams = content.streams.iter();
    streams.any(|stream| stream.encryption == Encryption::BitLocker)
}

pub(super) fn unstored(content: &ManifestContent) -> Vec<UnstoredPartition> {
    let streams = content.streams.iter();
    streams
        .filter(|stream| stream.content == StreamContent::NotStored)
        .map(|stream| UnstoredPartition {
            number: stream.partition_number,
            name: partition_name(&stream.name),
        })
        .collect()
}

pub(super) fn unreadable(content: &ManifestContent) -> Vec<UnreadablePartition> {
    let of_stream = |ranges: &UnreadableRanges| {
        let mut streams = content.streams.iter();
        let stream = streams.find(|stream| stream.index == ranges.stream_index)?;
        Some(UnreadablePartition {
            number: stream.partition_number,
            name: partition_name(&stream.name),
            bytes: ranges.total_len(),
        })
    };
    // A valid manifest has the stream of each.
    content.unreadable.iter().filter_map(of_stream).collect()
}

/// The UTF-16LE text before the first zero. What is not valid text is replaced.
pub(crate) fn partition_name(name: &[u8; 72]) -> String {
    let (units, _) = name.as_chunks();
    let units = units.iter().map(|&unit| u16::from_le_bytes(unit));
    let text: Vec<_> = units.take_while(|&unit| unit != 0).collect();
    String::from_utf16_lossy(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partition_name_ends_at_the_first_zero_and_is_always_text() {
        let encoded = |units: &[u16]| {
            let bytes: Vec<_> = units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
            let mut name = [0; 72];
            name[..bytes.len()].copy_from_slice(&bytes);
            name
        };
        let cases: [(&[u16], &str); 5] = [
            (&[], ""),
            (&[0x45, 0x46, 0x49], "EFI"),
            (&[0x45, 0, 0x49], "E"),
            // A surrogate without its other half.
            (&[0x45, 0xD800, 0x49], "E\u{FFFD}I"),
            (&[0xE9; 36], &"\u{E9}".repeat(36)),
        ];
        for (units, expected) in cases {
            assert_eq!(partition_name(&encoded(units)), expected, "{units:?}");
        }
    }
}
