//! Region maps, stored as blobs of type 2 (format.md section 9).

use std::ops::Range;

use crate::FormatError;
use crate::blob::BlobId;
use crate::bytes::Reader;
use crate::config::ChunkSize;

/// Largest number of chunks one map describes.
pub const CHUNKS_PER_REGION: u32 = 1024;

const MAGIC: &[u8; 4] = b"MAPR";
const ID_LEN: usize = 32;
/// Kinds and bitmap are padded with zeros to a multiple of this.
const ALIGNMENT: usize = 8;
const NO_ID: BlobId = BlobId::from_bytes([0; ID_LEN]);
const KIND_UNUSED: u8 = 0;
const KIND_DATA: u8 = 1;
const KIND_ZERO: u8 = 2;

/// The unit in which a file system allocates space: a power of two from 512 bytes to 2 MiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllocationUnit {
    bytes: u32,
}

impl AllocationUnit {
    const MIN: u32 = 512;
    const MAX: u32 = 2 << 20;

    /// Accepts a size in bytes.
    pub fn new(bytes: u32) -> Result<Self, FormatError> {
        if !bytes.is_power_of_two() || !(Self::MIN..=Self::MAX).contains(&bytes) {
            return Err(FormatError::InvalidArgument {
                detail: "allocation unit must be a power of two from 512 bytes to 2 MiB",
            });
        }
        Ok(Self { bytes })
    }

    pub const fn bytes(self) -> u32 {
        self.bytes
    }
}

/// What a map must describe. It follows from the stream and is not repeated in the map, except
/// for the allocation unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionShape {
    chunk_size: ChunkSize,
    allocation_unit: AllocationUnit,
    /// From 1 byte to `region_len(chunk_size)`, so at most 4 GiB.
    len: u64,
    all_used: bool,
}

impl RegionShape {
    /// `len` is the number of bytes the region covers. Only a stream's last region is shorter
    /// than 1024 chunks.
    pub fn new(
        chunk_size: ChunkSize,
        allocation_unit: AllocationUnit,
        len: u64,
    ) -> Result<Self, FormatError> {
        if len == 0 || len > region_len(chunk_size) {
            return Err(FormatError::InvalidArgument {
                detail: "region length must be from 1 byte to 1024 chunks",
            });
        }
        Ok(Self {
            chunk_size,
            allocation_unit,
            len,
            all_used: false,
        })
    }

    /// For a stream of all sectors, in which no unit may be unused.
    #[must_use]
    pub const fn with_all_units_used(self) -> Self {
        Self {
            all_used: true,
            ..self
        }
    }

    fn chunk_count(&self) -> usize {
        // At most 1024.
        self.len.div_ceil(self.chunk_size.bytes().into()) as usize
    }

    fn unit_count(&self) -> usize {
        // At most 2^23.
        self.len.div_ceil(self.allocation_unit.bytes.into()) as usize
    }

    fn bitmap_len(&self) -> usize {
        self.unit_count().div_ceil(8)
    }

    /// The allocation units that lie at least partly in a chunk.
    fn units_of(&self, chunk: usize) -> Range<usize> {
        let chunk_size = self.chunk_size.bytes() as usize;
        let unit = self.allocation_unit.bytes as usize;
        // The product may be 2^32, so count units per chunk or chunks per unit instead.
        if chunk_size >= unit {
            let per_chunk = chunk_size / unit;
            let start = chunk * per_chunk;
            start..(start + per_chunk).min(self.unit_count())
        } else {
            let index = chunk / (unit / chunk_size);
            index..index + 1
        }
    }
}

/// Number of bytes a full region covers.
pub(crate) fn region_len(chunk_size: ChunkSize) -> u64 {
    u64::from(CHUNKS_PER_REGION) * u64::from(chunk_size.bytes())
}

/// How one chunk is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chunk {
    /// No used units; restore writes nothing.
    Unused,
    /// Stored as a data blob in which unused units are zero.
    Data(BlobId),
    /// Has used units, and all its bytes are zero.
    Zero,
}

/// Up to 1024 consecutive chunks of a stream and the allocation units used in them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionMap {
    allocation_unit: AllocationUnit,
    chunks: Vec<Chunk>,
    used: Vec<u8>,
}

impl RegionMap {
    /// `used` holds one bit per allocation unit, least significant bit first, without padding
    /// bytes.
    pub fn new(
        shape: &RegionShape,
        chunks: Vec<Chunk>,
        used: Vec<u8>,
    ) -> Result<Self, FormatError> {
        check(shape, &chunks, &used).map_err(|detail| FormatError::InvalidArgument { detail })?;
        Ok(Self {
            allocation_unit: shape.allocation_unit,
            chunks,
            used,
        })
    }

    pub fn chunks(&self) -> &[Chunk] {
        &self.chunks
    }

    /// The bitmap as passed to [`RegionMap::new`].
    pub fn used(&self) -> &[u8] {
        &self.used
    }

    /// Whether an allocation unit in these bytes of the region is used.
    pub(crate) fn is_any_used(&self, bytes: &Range<u64>) -> bool {
        let unit = u64::from(self.allocation_unit.bytes);
        // At most 2^23, because the bytes are inside the region.
        let mut units = (bytes.start / unit) as usize..bytes.end.div_ceil(unit) as usize;
        units.any(|unit| is_used(&self.used, unit))
    }

    /// The uncompressed bytes of the map blob.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        for value in [
            // At most 1024 chunks and 2^20 bitmap bytes, see `RegionShape`.
            self.chunks.len() as u32,
            self.allocation_unit.bytes,
            self.used.len() as u32,
        ] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        let encoded = || self.chunks.iter().map(|&chunk| encode_chunk(chunk));
        out.extend(encoded().map(|(kind, _)| kind));
        pad(&mut out);
        encoded().for_each(|(_, id)| out.extend_from_slice(id.as_bytes()));
        out.extend_from_slice(&self.used);
        pad(&mut out);
        out
    }

    /// Parses the uncompressed bytes of a map blob.
    pub fn parse(bytes: &[u8], shape: &RegionShape) -> Result<Self, FormatError> {
        let mut reader = Reader::new(bytes);
        if reader.array()? != *MAGIC {
            return Err(FormatError::corrupt("region map has the wrong magic bytes"));
        }
        // Nothing is allocated before the counts match the shape and the bytes are there.
        expect_count(reader.u32()?, shape.chunk_count(), WRONG_CHUNK_COUNT)?;
        if reader.u32()? != shape.allocation_unit.bytes {
            return Err(FormatError::corrupt(
                "region map has another allocation unit",
            ));
        }
        expect_count(reader.u32()?, shape.bitmap_len(), WRONG_BITMAP_LEN)?;
        let kinds = padded(&mut reader, shape.chunk_count())?;
        let (ids, []) = reader.take(shape.chunk_count() * ID_LEN)?.as_chunks() else {
            return Err(FormatError::corrupt("region map ids are incomplete"));
        };
        let used = padded(&mut reader, shape.bitmap_len())?;
        if !reader.is_empty() {
            return Err(FormatError::corrupt("region map is too long"));
        }

        let chunks = kinds
            .iter()
            .zip(ids)
            .map(|(&kind, &id)| parse_chunk(kind, BlobId::from_bytes(id)))
            .collect::<Result<Vec<_>, _>>()?;
        check(shape, &chunks, used).map_err(FormatError::corrupt)?;
        Ok(Self {
            allocation_unit: shape.allocation_unit,
            chunks,
            used: used.to_vec(),
        })
    }
}

const WRONG_CHUNK_COUNT: &str = "region map has the wrong number of chunks";
const WRONG_BITMAP_LEN: &str = "region map has the wrong bitmap length";

/// Checks the rules that give each region exactly one encoding.
fn check(shape: &RegionShape, chunks: &[Chunk], used: &[u8]) -> Result<(), &'static str> {
    if chunks.len() != shape.chunk_count() {
        return Err(WRONG_CHUNK_COUNT);
    }
    if used.len() != shape.bitmap_len() {
        return Err(WRONG_BITMAP_LEN);
    }
    let is_used = |unit| is_used(used, unit);
    if (shape.unit_count()..used.len() * 8).any(is_used) {
        return Err("region map has a used unit after its end");
    }
    if shape.all_used && !(0..shape.unit_count()).all(is_used) {
        return Err("region map has an unused unit in a stream of all sectors");
    }
    for (index, &chunk) in chunks.iter().enumerate() {
        if (chunk == Chunk::Unused) == shape.units_of(index).any(is_used) {
            return Err("chunk kind does not match the used units");
        }
    }
    Ok(())
}

const fn is_used(used: &[u8], unit: usize) -> bool {
    used[unit / 8] >> (unit % 8) & 1 != 0
}

fn expect_count(value: u32, expected: usize, detail: &'static str) -> Result<(), FormatError> {
    if usize::try_from(value) != Ok(expected) {
        return Err(FormatError::corrupt(detail));
    }
    Ok(())
}

const fn encode_chunk(chunk: Chunk) -> (u8, BlobId) {
    match chunk {
        Chunk::Unused => (KIND_UNUSED, NO_ID),
        Chunk::Data(id) => (KIND_DATA, id),
        Chunk::Zero => (KIND_ZERO, NO_ID),
    }
}

fn parse_chunk(kind: u8, id: BlobId) -> Result<Chunk, FormatError> {
    match kind {
        KIND_DATA => Ok(Chunk::Data(id)),
        KIND_UNUSED | KIND_ZERO if id != NO_ID => {
            Err(FormatError::corrupt("chunk without data has an id"))
        }
        KIND_UNUSED => Ok(Chunk::Unused),
        KIND_ZERO => Ok(Chunk::Zero),
        _ => Err(FormatError::corrupt("chunk has an unlisted kind")),
    }
}

fn pad(out: &mut Vec<u8>) {
    // The prefix is a multiple of the alignment, so positions in the file and in a part agree.
    out.resize(out.len().next_multiple_of(ALIGNMENT), 0);
}

/// Takes `len` bytes and checks the padding after them.
fn padded<'a>(reader: &mut Reader<'a>, len: usize) -> Result<&'a [u8], FormatError> {
    let bytes = reader.take(len)?;
    reader.zeros(len.next_multiple_of(ALIGNMENT) - len)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests;
