//! Cutting partitions into chunks and storing them with their region maps.

use std::ops::Range;

use imgtool_format::blob::{BlobId, BlobType};
use imgtool_format::config::ChunkSize;
use imgtool_format::manifest::Stream;
use imgtool_format::region_map::{CHUNKS_PER_REGION, Chunk, RegionMap, RegionShape};
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::session::Session;

use crate::Error;
use crate::source::BlockSource;

/// Moves chunks from the source to the repository.
pub(super) struct ChunkStore<'a> {
    source: &'a dyn BlockSource,
    session: Session<'a>,
    chunk_size: ChunkSize,
    cancel: &'a CancelToken,
    /// Has the size of a chunk.
    buffer: Vec<u8>,
}

impl<'a> ChunkStore<'a> {
    pub(super) fn new(
        source: &'a dyn BlockSource,
        session: Session<'a>,
        chunk_size: ChunkSize,
        cancel: &'a CancelToken,
    ) -> Self {
        Self {
            source,
            session,
            chunk_size,
            cancel,
            buffer: vec![0; chunk_size.bytes() as usize],
        }
    }

    pub(super) fn into_session(self) -> Session<'a> {
        self.session
    }

    /// Stores all sectors of a stream that begins at `start` in the source, and returns the ids
    /// of its region maps.
    pub(super) fn store(&mut self, stream: &Stream, start: u64) -> Result<Vec<BlobId>, Error> {
        let end = start + stream.len;
        let region_len = u64::from(CHUNKS_PER_REGION) * u64::from(self.chunk_size.bytes());
        let mut map_ids = Vec::new();
        let mut position = start;
        while let Some(shape) = stream.region_shape(map_ids.len(), self.chunk_size) {
            let region_end = end.min(position + region_len);
            let units = (region_end - position).div_ceil(stream.allocation_unit.bytes().into());
            let map = self.store_region(&shape, position..region_end, all_used(units))?;
            let map_id = self
                .session
                .put(BlobType::Map, &map.encode(), self.cancel)?;
            map_ids.push(map_id);
            position = region_end;
        }
        Ok(map_ids)
    }

    /// `region` is its position in the source.
    fn store_region(
        &mut self,
        shape: &RegionShape,
        region: Range<u64>,
        used: Vec<u8>,
    ) -> Result<RegionMap, Error> {
        let mut chunks = Vec::new();
        for start in region.clone().step_by(self.buffer.len()) {
            let end = region.end.min(start + self.buffer.len() as u64);
            chunks.push(self.store_chunk(start..end)?);
        }
        Ok(RegionMap::new(shape, chunks, used)
            .expect("every chunk of the region is used and in the map"))
    }

    /// `range` is not longer than a chunk.
    fn store_chunk(&mut self, range: Range<u64>) -> Result<Chunk, Error> {
        let chunk = &mut self.buffer[..(range.end - range.start) as usize];
        self.source
            .read_at(range.start, chunk)
            .map_err(|source| Error::Source {
                offset: range.start,
                source,
            })?;
        if chunk.iter().all(|&byte| byte == 0) {
            return Ok(Chunk::Zero);
        }
        let id = self.session.put(BlobType::Data, chunk, self.cancel)?;
        Ok(Chunk::Data(id))
    }
}

/// A bitmap in which `units` units are used, at most 2^23.
fn all_used(units: u64) -> Vec<u8> {
    let mut used = vec![0xFF; units.div_ceil(8) as usize];
    if let (Some(last), rest @ 1..) = (used.last_mut(), units % 8) {
        *last = (1 << rest) - 1;
    }
    used
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_of_all_used_units_has_no_bit_after_its_end() {
        for (units, expected) in [
            (1, vec![0b1]),
            (7, vec![0x7F]),
            (8, vec![0xFF]),
            (9, vec![0xFF, 0b1]),
            (16, vec![0xFF, 0xFF]),
        ] {
            assert_eq!(all_used(units), expected, "{units}");
        }
    }
}
