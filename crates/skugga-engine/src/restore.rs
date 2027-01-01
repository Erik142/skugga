//! Restoring a backup to an image of the original disk (`docs/architecture.md` section 4).

mod disk;
mod plan;

use std::time::Instant;

use skugga_format::blob::BlobId;
use skugga_format::config::ChunkSize;
use skugga_format::header::ObjectId;
use skugga_format::manifest::{
    ExtentRole, Manifest, ManifestContent, RawExtent, StreamContent, UnreadableRanges,
};
use skugga_format::region_map::Chunk;
use skugga_repo::cancel::CancelToken;
use skugga_repo::read_ahead::{Record, Stored};
use skugga_repo::reader::BlobReader;
use skugga_repo::storage::ObjectName;
use skugga_repo::{Region, Repository};

use crate::Error;
use crate::backup::Control;
use crate::error::TargetOp;
use crate::progress::{Phase, Reporter};
use crate::report::{RestoreReport, UnreadablePartition, UnstoredPartition};
use crate::target::{BlockTarget, DiskGeometry};
pub use disk::{DiskRestore, restore_to_disk};
use plan::Place;

/// How many region maps are planned together. The chunks of these, 4 GiB of the disk with the
/// default chunk size, are written in the order in which the packs hold them. This limits the
/// memory for the plan, whatever the size of the disk.
const MAPS_PER_WINDOW: usize = 16;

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
    Opened::new(repository, backup)?.restore_to(target, control)
}

/// A backup that is to be restored.
struct Opened<'a> {
    started: Instant,
    repository: &'a Repository,
    /// Its lock keeps everything that the manifest refers to from being removed.
    blobs: BlobReader<'a>,
    manifest: Manifest,
    /// In the order in which they are written.
    tables: [RawExtent; 2],
}

impl<'a> Opened<'a> {
    fn new(repository: &'a Repository, backup: &ObjectId) -> Result<Self, Error> {
        let started = Instant::now();
        let blobs = repository.reader()?;
        let manifest = repository.manifest(backup)?;
        let tables = tables_in_write_order(manifest.content())?.map(Clone::clone);
        Ok(Self {
            started,
            repository,
            blobs,
            manifest,
            tables,
        })
    }

    fn restore_to(
        &self,
        target: &mut dyn BlockTarget,
        control: &Control<'_>,
    ) -> Result<RestoreReport, Error> {
        let content = self.manifest.content();
        let progress = self.check(control)?;
        if let Some(directory) = self.repository.directory() {
            target.expect_outside(directory)?;
        }
        target.reserve()?;
        let prepared = self.prepare(target, control.cancel);
        prepared.map_err(|error| match error {
            Error::IncompleteTarget { .. } => error,
            _ => target.release(error),
        })?;
        let mut restore = Restore {
            blobs: &self.blobs,
            manifest: &self.manifest,
            chunk_size: self.chunk_size(),
            target,
            cancel: control.cancel,
            progress: progress.next_phase(Phase::Write),
            written_bytes: 0,
            unwritten_chunks: 0,
        };
        restore.write_all(&self.tables).map_err(Error::incomplete)?;
        Ok(RestoreReport {
            written_bytes: restore.written_bytes,
            unstored: unstored(content),
            unreadable: unreadable(content),
            duration: self.started.elapsed(),
        })
    }

    /// Checks the whole backup except for the content of its data blobs.
    fn check<'c>(&self, control: &Control<'c>) -> Result<Reporter<'c>, Error> {
        let total = stored_len(self.manifest.content());
        let progress = Reporter::new(control.progress, Phase::Check, total);
        let checked = |len| {
            progress.counts().update(len, 0);
            progress.report_if_due();
        };
        self.blobs
            .check_backup(&self.manifest, control.cancel, checked)?;
        progress.report();
        expect_not_cancelled(control.cancel)?;
        Ok(progress)
    }

    /// The last checks and the first change of the target.
    fn prepare(&self, target: &mut dyn BlockTarget, cancel: &CancelToken) -> Result<(), Error> {
        // The checks can take long. From here on a lost lock no longer matters, because each chunk
        // is checked before it is written.
        self.blobs.check_lock()?;
        expect_not_cancelled(cancel)?;
        target.prepare(self.geometry())
    }

    fn geometry(&self) -> DiskGeometry {
        let disk = &self.manifest.content().disk;
        let sector_size = disk.logical_sector_size;
        DiskGeometry {
            // The manifest is valid, so neither this nor the position of a stream overflows.
            len: disk.total_sectors * u64::from(sector_size),
            sector_size,
        }
    }

    fn chunk_size(&self) -> ChunkSize {
        ChunkSize::new(self.repository.chunk_size())
            .expect("the configuration of an open repository has a valid chunk size")
    }
}

/// Size of all partitions whose content is stored.
fn stored_len(content: &ManifestContent) -> u64 {
    let streams = content.streams.iter();
    streams
        .filter(|stream| stream.content != StreamContent::NotStored)
        .map(|stream| stream.len)
        .sum()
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
    /// Data and zero chunks of the maps read so far that are not in the target yet.
    unwritten_chunks: usize,
}

/// The chunks of some region maps that change the target.
#[derive(Default)]
struct Window {
    zeros: Vec<Place>,
    data: Vec<Stored<Place>>,
}

impl Restore<'_> {
    fn write_all(&mut self, tables: &[RawExtent; 2]) -> Result<(), Error> {
        let mut regions = Region::all_of(self.manifest, self.chunk_size).peekable();
        while regions.peek().is_some() {
            self.write_window(regions.by_ref().take(MAPS_PER_WINDOW))?;
        }
        assert_eq!(
            self.unwritten_chunks, 0,
            "each chunk is written or an error"
        );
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

    fn write_window<'r>(&mut self, regions: impl Iterator<Item = Region<'r>>) -> Result<(), Error> {
        let mut window = Window::default();
        for region in regions {
            expect_not_cancelled(self.cancel)?;
            self.progress.report_if_due();
            self.plan_region(&region, &mut window)?;
        }
        self.unwritten_chunks += window.zeros.len() + window.data.len();
        for place in window.zeros {
            self.before_chunk()?;
            self.write_zeros(place)?;
            self.chunk_is_written(place);
        }
        let (blobs, requests) = (self.blobs, plan::requests(window.data));
        blobs.read_ahead(requests, self.cancel, |record, content| {
            self.write_record(&record, content.ok())
        })?;
        // The reader stops at a cancel without an error.
        expect_not_cancelled(self.cancel)
    }

    fn plan_region(&self, region: &Region<'_>, window: &mut Window) -> Result<(), Error> {
        let map = region.parse_map(&self.blobs.read_blob(region.map_id)?)?;
        let mut offset = region.stream.first_lba * self.sector_size() + region.start();
        for (chunk, len) in region.chunks(&map) {
            let place = Place { offset, len };
            match chunk {
                // Holds nothing that anyone reads.
                Chunk::Unused => self.progress.counts().update(len, 0),
                Chunk::Zero => window.zeros.push(place),
                Chunk::Data(id) => window.data.push(self.locate(id, place)?),
            }
            offset += len;
        }
        Ok(())
    }

    fn locate(&self, id: &BlobId, place: Place) -> Result<Stored<Place>, Error> {
        let copy = self.blobs.first_copy(id)?;
        Ok(Stored {
            pack: copy.pack,
            entry: copy.entry,
            needed_for: place,
        })
    }

    fn sector_size(&self) -> u64 {
        self.manifest.content().disk.logical_sector_size.into()
    }

    fn before_chunk(&self) -> Result<(), Error> {
        expect_not_cancelled(self.cancel)?;
        self.progress.report_if_due();
        Ok(())
    }

    fn chunk_is_written(&mut self, place: Place) {
        self.unwritten_chunks -= 1;
        self.progress.counts().update(place.len, 0);
    }

    /// Writes a chunk to all its places. `content` was checked against the id of the chunk.
    fn write_record(
        &mut self,
        record: &Record<Place>,
        content: Option<Vec<u8>>,
    ) -> Result<(), Error> {
        expect_not_cancelled(self.cancel)?;
        let content = match content {
            Some(content) => content,
            // What was read together with the chunk may be the cause, or there is another copy.
            None => self.blobs.read_blob(&record.entry.info.id)?,
        };
        for &place in &record.needed_for {
            self.write_chunk(place, &content)?;
        }
        Ok(())
    }

    fn write_chunk(&mut self, place: Place, content: &[u8]) -> Result<(), Error> {
        self.before_chunk()?;
        // A longer blob would overwrite what follows the chunk.
        if content.len() as u64 != place.len {
            return Err(Error::Corrupt {
                object: ObjectName::Manifest(self.manifest.backup_id()),
                detail: "the length of a data blob differs from that of its chunk",
            });
        }
        self.write(place.offset, content)?;
        self.chunk_is_written(place);
        Ok(())
    }

    fn write_zeros(&mut self, place: Place) -> Result<(), Error> {
        self.target
            .write_zeros(place.offset, place.len)
            .map_err(Error::target(TargetOp::Write {
                offset: place.offset,
            }))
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
