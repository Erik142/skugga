//! Restoring a backup to an image of the original disk (`docs/architecture.md` section 4).

use std::time::Instant;

use imgtool_format::FormatError;
use imgtool_format::blob::BlobId;
use imgtool_format::config::ChunkSize;
use imgtool_format::header::ObjectId;
use imgtool_format::manifest::{
    ExtentRole, Manifest, ManifestContent, RawExtent, Stream, StreamContent,
};
use imgtool_format::region_map::{CHUNKS_PER_REGION, Chunk, RegionMap};
use imgtool_repo::Repository;
use imgtool_repo::reader::BlobReader;
use imgtool_repo::storage::ObjectName;

use crate::Error;
use crate::report::{RestoreReport, UnstoredPartition};
use crate::target::BlockTarget;

/// Writes a backup to a target, which gets the size of the original disk.
///
/// The partition tables are written last, after everything else was flushed. Success means that
/// they were flushed too. After [`Error::IncompleteTarget`] the target is not usable; after any
/// other error it is as it was.
pub fn restore(
    repository: &Repository,
    backup: &ObjectId,
    target: &mut dyn BlockTarget,
) -> Result<RestoreReport, Error> {
    let started = Instant::now();
    // Its lock keeps everything that the manifest refers to from being removed.
    let blobs = repository.reader()?;
    let manifest = repository.manifest(backup)?;
    let tables = tables_in_write_order(manifest.content())?;

    target.discard()?;
    let mut restore = Restore {
        blobs: &blobs,
        manifest: &manifest,
        chunk_size: ChunkSize::new(repository.chunk_size())
            .expect("the configuration of an open repository has a valid chunk size"),
        target,
        written_bytes: 0,
    };
    restore
        .write_all(tables)
        .map_err(|error| Error::IncompleteTarget {
            source: Box::new(error),
        })?;
    Ok(RestoreReport {
        written_bytes: restore.written_bytes,
        unstored: unstored(manifest.content()),
        duration: started.elapsed(),
    })
}

/// The backup table comes first, so that a disk with a primary table has both.
fn tables_in_write_order(content: &ManifestContent) -> Result<[&RawExtent; 2], Error> {
    let of_role = |role| content.raw_extents.iter().find(|it| it.role == role);
    let tables = of_role(ExtentRole::Backup).zip(of_role(ExtentRole::Primary));
    // A valid manifest of a disk has both.
    let (backup, primary) = tables.ok_or(Error::Unsupported {
        what: "restoring the backup of a single volume",
    })?;
    Ok([backup, primary])
}

/// A restore whose target was discarded.
struct Restore<'a> {
    blobs: &'a BlobReader<'a>,
    manifest: &'a Manifest,
    chunk_size: ChunkSize,
    target: &'a mut dyn BlockTarget,
    written_bytes: u64,
}

impl Restore<'_> {
    fn write_all(&mut self, tables: [&RawExtent; 2]) -> Result<(), Error> {
        // The manifest is valid, so neither this nor the position of a stream overflows.
        let len = self.manifest.content().disk.total_sectors * self.sector_size();
        self.target.set_len(len).map_err(target_failed)?;

        for stream in &self.manifest.content().streams {
            self.write_stream(stream)?;
        }
        self.target.flush().map_err(target_failed)?;
        for table in tables {
            self.write(table.offset, &table.bytes)?;
        }
        self.target.flush().map_err(target_failed)
    }

    fn write_stream(&mut self, stream: &Stream) -> Result<(), Error> {
        for (region, map_id) in stream.map_ids.iter().enumerate() {
            self.write_region(stream, region, map_id)?;
        }
        Ok(())
    }

    fn write_region(
        &mut self,
        stream: &Stream,
        region: usize,
        map_id: &BlobId,
    ) -> Result<(), Error> {
        let shape = stream
            .region_shape(region, self.chunk_size)
            .expect("a valid manifest has one map for each region of a stream");
        let map = self.blobs.read_blob(map_id)?;
        let map = RegionMap::parse(&map, &shape).map_err(|error| self.unfit_map(error))?;

        let first_chunk = region as u64 * u64::from(CHUNKS_PER_REGION);
        let chunks = (first_chunk..).zip(map.chunks());
        let stored = chunks.filter_map(|(position, chunk)| match chunk {
            Chunk::Data(id) => Some((position, id)),
            // Read as zeros without having been written.
            Chunk::Unused | Chunk::Zero => None,
        });
        for (position, id) in stored {
            self.write_chunk(stream, position, id)?;
        }
        Ok(())
    }

    fn sector_size(&self) -> u64 {
        self.manifest.content().disk.logical_sector_size.into()
    }

    /// `position` counts the chunks of the stream.
    fn write_chunk(&mut self, stream: &Stream, position: u64, id: &BlobId) -> Result<(), Error> {
        let content = self.blobs.read_blob(id)?;
        let chunk_size = u64::from(self.chunk_size.bytes());
        // The map fits the stream, so the chunk starts before the end of the stream.
        let offset = position * chunk_size;
        // A longer blob would overwrite what follows the chunk.
        if content.len() as u64 != chunk_size.min(stream.len - offset) {
            return Err(self.damaged("the length of a data blob differs from that of its chunk"));
        }
        self.write(stream.first_lba * self.sector_size() + offset, &content)
    }

    fn write(&mut self, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        self.target
            .write_at(offset, bytes)
            .map_err(|source| Error::Target { offset, source })?;
        self.written_bytes += bytes.len() as u64;
        Ok(())
    }

    /// The bytes of the map match its id, so the backup refers to a wrong one.
    fn unfit_map(&self, error: FormatError) -> Error {
        match error {
            FormatError::InvalidArgument { detail } | FormatError::Corrupt { detail } => {
                self.damaged(detail)
            }
            FormatError::Unsupported { what } => Error::UnsupportedFormat { what },
        }
    }

    const fn damaged(&self, detail: &'static str) -> Error {
        Error::Corrupt {
            object: ObjectName::Manifest(self.manifest.backup_id()),
            detail,
        }
    }
}

/// For everything but writing at an offset.
const fn target_failed(source: std::io::Error) -> Error {
    Error::Target { offset: 0, source }
}

fn unstored(content: &ManifestContent) -> Vec<UnstoredPartition> {
    let streams = content.streams.iter();
    streams
        .filter(|stream| stream.content == StreamContent::NotStored)
        .map(|stream| UnstoredPartition {
            number: stream.partition_number,
            name: partition_name(&stream.name),
        })
        .collect()
}

/// The UTF-16LE text before the first zero. What is not valid text is replaced.
fn partition_name(name: &[u8; 72]) -> String {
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
