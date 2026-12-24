//! Backing up a disk image into a repository (`docs/architecture.md` sections 4 to 6).

mod pipeline;
mod region;
mod store;

use std::num::NonZeroUsize;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use imgtool_format::config::ChunkSize;
use imgtool_format::gpt::{Gpt, Partition};
use imgtool_format::header::ObjectId;
use imgtool_format::manifest::{
    BackupInfo, Consistency, Disk, Encryption, FileSystem, ManifestContent, PartitionStyle,
    SourceKind, Statistics, Stream, StreamContent,
};
use imgtool_format::region_map::AllocationUnit;
use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::session::{Session, SessionOptions, SessionReport};

use crate::Error;
use crate::layout::DiskLayout;
use crate::progress::{Phase, Progress, ProgressSink};
use crate::report::Report;
use crate::source::BlockSource;
use pipeline::Pipeline;
use region::regions;

const MAX_LABEL_LEN: usize = 1024;
/// The unit of partitions whose allocation is not known.
const DEFAULT_UNIT: u32 = 4096;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupOptions {
    /// Shown when backups are listed. Up to 1 KiB.
    pub label: String,
    /// 512 or 4096. Only needed if the image has partition tables for both.
    pub sector_size: Option<u32>,
}

/// How the caller follows and stops a running operation.
#[derive(Clone, Copy)]
pub struct Control<'a> {
    pub progress: &'a dyn ProgressSink,
    pub cancel: &'a CancelToken,
}

/// Creates one backup of all partitions of a disk image with a GPT, with one worker thread per
/// available processor. See [`Backup::run`].
pub fn backup(
    source: &dyn BlockSource,
    repository: &Repository,
    options: &BackupOptions,
    control: &Control<'_>,
) -> Result<Report, Error> {
    let backup = Backup {
        source,
        repository,
        options,
        control,
    };
    backup.run(thread::available_parallelism().unwrap_or(NonZeroUsize::MIN))
}

/// The arguments of [`backup`], for callers that choose the number of threads.
#[derive(Clone, Copy)]
pub struct Backup<'a> {
    pub source: &'a dyn BlockSource,
    pub repository: &'a Repository,
    pub options: &'a BackupOptions,
    pub control: &'a Control<'a>,
}

impl Backup<'_> {
    /// Creates the backup. `workers` threads hash and compress; their number does not change
    /// what is stored.
    ///
    /// Everything about the options and the partition tables that can be refused is refused
    /// before the repository is locked. The source is only read by the calling thread, and all
    /// other threads have ended when the call returns. After an error there is no new backup,
    /// except if only the check of the finished backup failed
    /// ([`Session::commit`](imgtool_repo::session::Session::commit)).
    pub fn run(&self, workers: NonZeroUsize) -> Result<Report, Error> {
        let started = Instant::now();
        let info = backup_info(&self.options.label)?;
        let layout = DiskLayout::read(self.source, self.options.sector_size)?;

        let mut streams = unknown_streams(&layout.gpt);
        let session = self.store(&mut streams, &layout.gpt, workers)?;
        let stored = session.report();
        let used = streams.iter().map(|stream| stream.len).sum();
        self.control.progress.report(Progress {
            phase: Phase::Store,
            done: used,
            total: used,
            new_bytes: stored.raw_bytes,
        });
        self.source
            .check_unchanged()
            .map_err(|source| Error::Source { offset: 0, source })?;

        let statistics = Statistics {
            used,
            new_raw: stored.raw_bytes,
            new_stored: stored.stored_bytes,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        };
        let content = ManifestContent {
            info,
            disk: disk(&layout.gpt, self.source.size()),
            raw_extents: layout.raw_extents.into(),
            streams,
            omitted: Vec::new(),
            statistics: Some(statistics),
        };
        let backup_id = session.commit(content, self.control.cancel)?;
        Ok(report(backup_id, &stored, &statistics))
    }

    /// Stores the content of all streams, adds the ids of their region maps to them, and returns
    /// the session for the commit.
    fn store(
        &self,
        streams: &mut [Stream],
        gpt: &Gpt,
        workers: NonZeroUsize,
    ) -> Result<Session<'_>, Error> {
        let chunk_size = ChunkSize::new(self.repository.chunk_size())
            .expect("the configuration of an open repository has a valid chunk size");
        let pipeline = Pipeline {
            source: self.source,
            cancel: self.control.cancel,
            chunk_size,
            workers,
        };
        let session = self.repository.start_session(&SessionOptions::default())?;
        let regions = regions(streams, gpt.sector_size.bytes(), chunk_size);
        let (session, map_ids) = pipeline.run(session, regions)?;
        for (region, map_id) in map_ids {
            streams[region.stream].map_ids.push(map_id);
        }
        Ok(session)
    }
}

fn unknown_streams(gpt: &Gpt) -> Vec<Stream> {
    let partitions = (0..).zip(&gpt.partitions);
    partitions
        .map(|(index, partition)| unknown_stream(index, partition))
        .collect()
}

fn report(backup_id: ObjectId, stored: &SessionReport, statistics: &Statistics) -> Report {
    Report {
        backup_id,
        used_bytes: statistics.used,
        new_chunks: stored.new_data_blobs,
        reused_chunks: 0,
        new_raw_bytes: statistics.new_raw,
        new_stored_bytes: statistics.new_stored,
        duration: Duration::from_millis(statistics.duration_ms),
        bytes_outside_partitions: 0,
        warnings: Vec::new(),
    }
}

fn backup_info(label: &str) -> Result<BackupInfo, Error> {
    if label.len() > MAX_LABEL_LEN {
        return Err(Error::InvalidArgument {
            detail: "label is longer than 1 KiB",
        });
    }
    // A clock before 1970 is recorded as 1970; the time is informational.
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    Ok(BackupInfo {
        created,
        source: SourceKind::ImageFile,
        tool_version: env!("CARGO_PKG_VERSION").into(),
        // The disk need not come from the machine that reads the image.
        host: String::new(),
        label: label.into(),
    })
}

/// `source_len` is in bytes. An incomplete sector at the end does not belong to the disk.
fn disk(gpt: &Gpt, source_len: u64) -> Disk {
    let sector_size = gpt.sector_size.bytes();
    Disk {
        logical_sector_size: sector_size,
        physical_sector_size: sector_size,
        total_sectors: source_len / u64::from(sector_size),
        partition_style: PartitionStyle::Gpt,
        guid: gpt.disk_guid,
        // A partition table has at most 128.
        partition_count: gpt.partitions.len() as u32,
    }
}

/// A partition of which every sector is stored. Its maps are still missing.
fn unknown_stream(index: u32, partition: &Partition) -> Stream {
    Stream {
        index,
        partition_number: partition.number,
        type_guid: partition.type_guid,
        partition_guid: partition.guid,
        attributes: partition.attributes,
        first_lba: partition.first_lba,
        len: partition.len,
        allocation_unit: AllocationUnit::new(DEFAULT_UNIT)
            .expect("4096 is a valid allocation unit"),
        content: StreamContent::AllSectors,
        consistency: Consistency::UnchangedFile,
        encryption: Encryption::Unknown,
        file_system: FileSystem::Unknown,
        name: partition.name,
        volume_serial: 0,
        map_ids: Vec::new(),
    }
}
