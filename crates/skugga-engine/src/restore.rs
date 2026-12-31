//! Restoring a backup to an image of the original disk (`docs/architecture.md` section 4).

use std::time::Instant;

use skugga_format::config::ChunkSize;
use skugga_format::header::ObjectId;
use skugga_format::manifest::{
    ExtentRole, Manifest, ManifestContent, RawExtent, StreamContent, UnreadableRanges,
};
use skugga_format::region_map::Chunk;
use skugga_repo::cancel::CancelToken;
use skugga_repo::reader::BlobReader;
use skugga_repo::storage::ObjectName;
use skugga_repo::{Region, Repository};

use crate::Error;
use crate::backup::Control;
use crate::error::TargetOp;
use crate::progress::{Phase, Reporter};
use crate::report::{RestoreReport, UnreadablePartition, UnstoredPartition};
use crate::target::{BlockTarget, DiskGeometry};

/// Writes a backup to a target, which gets the size of the original disk.
///
/// Before the target is modified, the whole backup is checked, except for the content of its data
/// blobs. Each of those is checked before it is written.
///
/// The partition tables are written last, after everything else was flushed. Success means that
/// they were flushed too. After [`Error::IncompleteTarget`] the target is not usable; after any
/// other error it is as it was. Once the first table is being written, a cancel has no effect.
pub fn restore(
    repository: &Repository,
    backup: &ObjectId,
    target: &mut dyn BlockTarget,
    control: &Control<'_>,
) -> Result<RestoreReport, Error> {
    let started = Instant::now();
    // Its lock keeps everything that the manifest refers to from being removed.
    let blobs = repository.reader()?;
    let manifest = repository.manifest(backup)?;
    let content = manifest.content();
    let tables = tables_in_write_order(content)?;

    let progress = Reporter::new(control.progress, Phase::Check, stored_len(content));
    blobs.check_backup(&manifest, control.cancel, |len| {
        progress.counts().update(len, 0);
        progress.report_if_due();
    })?;
    progress.report();
    expect_not_cancelled(control.cancel)?;

    if let Some(directory) = repository.directory() {
        target.expect_outside(directory)?;
    }
    // The checks can take long. From here on a lost lock no longer matters, because each chunk is
    // checked before it is written.
    blobs.check_lock()?;
    target.prepare(geometry(content))?;
    let mut restore = Restore {
        blobs: &blobs,
        manifest: &manifest,
        chunk_size: ChunkSize::new(repository.chunk_size())
            .expect("the configuration of an open repository has a valid chunk size"),
        target,
        cancel: control.cancel,
        progress: progress.next_phase(Phase::Write),
        written_bytes: 0,
    };
    restore
        .write_all(tables)
        .map_err(|error| Error::IncompleteTarget {
            source: Box::new(error),
        })?;
    Ok(RestoreReport {
        written_bytes: restore.written_bytes,
        unstored: unstored(content),
        unreadable: unreadable(content),
        duration: started.elapsed(),
    })
}

/// Size of all partitions whose content is stored.
fn stored_len(content: &ManifestContent) -> u64 {
    let streams = content.streams.iter();
    streams
        .filter(|stream| stream.content != StreamContent::NotStored)
        .map(|stream| stream.len)
        .sum()
}

fn geometry(content: &ManifestContent) -> DiskGeometry {
    let sector_size = content.disk.logical_sector_size;
    DiskGeometry {
        // The manifest is valid, so neither this nor the position of a stream overflows.
        len: content.disk.total_sectors * u64::from(sector_size),
        sector_size,
    }
}

fn expect_not_cancelled(cancel: &CancelToken) -> Result<(), Error> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(())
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

/// A restore whose target was prepared.
struct Restore<'a> {
    blobs: &'a BlobReader<'a>,
    manifest: &'a Manifest,
    chunk_size: ChunkSize,
    target: &'a mut dyn BlockTarget,
    cancel: &'a CancelToken,
    progress: Reporter<'a>,
    written_bytes: u64,
}

impl Restore<'_> {
    fn write_all(&mut self, tables: [&RawExtent; 2]) -> Result<(), Error> {
        for region in Region::all_of(self.manifest, self.chunk_size) {
            self.write_region(&region)?;
        }
        // Flushing can take long.
        expect_not_cancelled(self.cancel)?;
        self.target
            .flush()
            .map_err(Error::target(TargetOp::Flush))?;
        self.progress.report();
        expect_not_cancelled(self.cancel)?;
        let [backup, primary] = tables;
        self.write(backup.offset, &backup.bytes)?;
        // Otherwise a power failure could keep the primary table and lose this one.
        self.target
            .flush()
            .map_err(Error::target(TargetOp::Flush))?;
        self.write(primary.offset, &primary.bytes)?;
        self.target.flush().map_err(Error::target(TargetOp::Flush))
    }

    fn write_region(&mut self, region: &Region<'_>) -> Result<(), Error> {
        let map = region.parse_map(&self.blobs.read_blob(region.map_id)?)?;
        let mut offset = region.stream.first_lba * self.sector_size() + region.start();
        for (chunk, len) in region.chunks(&map) {
            expect_not_cancelled(self.cancel)?;
            self.progress.report_if_due();
            self.write_chunk(offset, chunk, len)?;
            self.progress.counts().update(len, 0);
            offset += len;
        }
        Ok(())
    }

    fn sector_size(&self) -> u64 {
        self.manifest.content().disk.logical_sector_size.into()
    }

    fn write_chunk(&mut self, offset: u64, chunk: &Chunk, len: u64) -> Result<(), Error> {
        let id = match chunk {
            Chunk::Data(id) => id,
            // Holds nothing that anyone reads.
            Chunk::Unused => return Ok(()),
            Chunk::Zero => return self.write_zeros(offset, len),
        };
        let content = self.blobs.read_blob(id)?;
        // A longer blob would overwrite what follows the chunk.
        if content.len() as u64 != len {
            return Err(Error::Corrupt {
                object: ObjectName::Manifest(self.manifest.backup_id()),
                detail: "the length of a data blob differs from that of its chunk",
            });
        }
        self.write(offset, &content)
    }

    fn write_zeros(&mut self, offset: u64, len: u64) -> Result<(), Error> {
        self.target
            .write_zeros(offset, len)
            .map_err(Error::target(TargetOp::Write { offset }))
    }

    fn write(&mut self, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        self.target
            .write_at(offset, bytes)
            .map_err(Error::target(TargetOp::Write { offset }))?;
        self.written_bytes += bytes.len() as u64;
        Ok(())
    }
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

fn unreadable(content: &ManifestContent) -> Vec<UnreadablePartition> {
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
