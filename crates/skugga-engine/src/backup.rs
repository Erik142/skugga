//! Backing up a disk image into a repository (`docs/architecture.md` sections 4 to 6), and what
//! the backup of a disk has in common with it.

pub(crate) mod partitions;
mod pipeline;
mod reader;
mod region;
mod store;

use std::mem;
use std::num::NonZeroUsize;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use skugga_format::config::ChunkSize;
use skugga_format::gpt::Gpt;
use skugga_format::header::ObjectId;
use skugga_format::manifest::{
    BackupInfo, Disk, FailedWriters, ManifestContent, PartitionStyle, SourceKind, Statistics,
    StreamContent,
};
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_repo::session::{Session, SessionOptions, SessionReport};

use crate::Error;
use crate::layout::DiskLayout;
use crate::progress::{Phase, ProgressSink, Reporter};
use crate::report::{Report, Warning};
use crate::source::BlockSource;
use partitions::{Planned, plan};
use pipeline::Pipeline;
use region::regions;
use store::Stored;

const MAX_LABEL_LEN: usize = 1024;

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
    /// Creates the backup. `workers` threads hash and compress, or fewer if their chunks would
    /// need too much memory; their number does not change what is stored.
    ///
    /// Everything about the options, the partition tables and the file systems that can be
    /// refused is refused before the repository is locked. The calling thread
    /// reads the metadata of the source, and up to 4 others the content of its partitions. All
    /// other threads have ended when the call returns. After an error there is no new backup,
    /// except after [`Error::Unverified`].
    pub fn run(&self, workers: NonZeroUsize) -> Result<Report, Error> {
        let started = Instant::now();
        // Before the session, which removes files in the repository.
        if let Some(directory) = self.repository.directory() {
            self.source.expect_outside(directory)?;
        }
        let provenance = self.source.provenance();
        // The disk need not come from the machine that reads the image.
        let info = backup_info(&self.options.label, provenance.kind, "")?;
        let layout = DiskLayout::read(self.source, self.options.sector_size)?;

        let (planned, warnings) = plan(self.source, &layout.gpt)?;
        let accepted = Accepted {
            source: self.source,
            repository: self.repository,
            control: self.control,
            started,
            info,
            physical_sector_size: layout.gpt.sector_size.bytes(),
            layout,
            planned,
            warnings,
            failed_writers: None,
        };
        accepted.store(workers, || Ok(()))
    }
}

/// A backup of which everything is known but the content. Nothing was stored yet.
pub(crate) struct Accepted<'a> {
    pub(crate) source: &'a dyn BlockSource,
    pub(crate) repository: &'a Repository,
    pub(crate) control: &'a Control<'a>,
    pub(crate) started: Instant,
    pub(crate) info: BackupInfo,
    pub(crate) layout: DiskLayout,
    pub(crate) physical_sector_size: u32,
    pub(crate) planned: Vec<Planned<'a>>,
    pub(crate) warnings: Vec<Warning>,
    /// For the manifest. The warnings have them too.
    pub(crate) failed_writers: Option<FailedWriters>,
}

impl<'a> Accepted<'a> {
    /// Stores the content and creates the backup. `before_commit` is called when everything was
    /// read; if it fails, there is no backup.
    pub(crate) fn store(
        mut self,
        workers: NonZeroUsize,
        before_commit: impl FnOnce() -> Result<(), Error>,
    ) -> Result<Report, Error> {
        let mut planned = mem::take(&mut self.planned);
        let (session, results) = self.store_content(&mut planned, workers)?;
        let mut warnings = self.warnings;
        warnings.extend(unusable_files(&session));
        let stored = session.report();
        self.source
            .check_unchanged()
            .map_err(|source| Error::Source { offset: 0, source })?;
        before_commit()?;

        let statistics = Statistics {
            used: results.used_bytes,
            new_raw: stored.raw_bytes,
            new_stored: stored.stored_bytes,
            duration_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
        };
        let outside = bytes_outside(&self.layout, self.source.size());
        let content = ManifestContent {
            info: self.info,
            disk: disk(
                &self.layout.gpt,
                self.source.size(),
                self.physical_sector_size,
            ),
            raw_extents: self.layout.raw_extents.into(),
            streams: planned.into_iter().map(|it| it.stream).collect(),
            omitted: Vec::new(),
            statistics: Some(statistics),
            failed_writers: self.failed_writers,
            unreadable: vec![],
        };
        let backup_id = session.commit(content, self.control.cancel)?;
        let is_lacking = self.repository.lacks_durable_names();
        warnings.extend(is_lacking.then_some(Warning::NamesNotDurable));
        Ok(Report {
            bytes_outside_partitions: outside,
            warnings,
            reused_chunks: results.reused_chunks,
            ..report(backup_id, &stored, &statistics)
        })
    }

    /// Stores the content of all streams and adds the ids of their region maps to them. Returns
    /// the session for the commit, and what the writer counted. All progress is reported here,
    /// so before the commit.
    fn store_content(
        &self,
        planned: &mut [Planned<'_>],
        workers: NonZeroUsize,
    ) -> Result<(Session<'a>, Stored), Error> {
        let chunk_size = ChunkSize::new(self.repository.chunk_size())
            .expect("the configuration of an open repository has a valid chunk size");
        let progress = Reporter::new(self.control.progress, Phase::Store, stored_len(planned));
        let pipeline = Pipeline {
            source: self.source,
            cancel: self.control.cancel,
            progress: &progress,
            chunk_size,
            workers,
        };
        let session = self.repository.start_session(&SessionOptions::default())?;
        let sector_size = self.layout.gpt.sector_size.bytes();
        let regions = regions(planned, sector_size, chunk_size);
        let (session, stored) = pipeline.run(session, regions)?;
        progress.report();
        for (region, map_id) in &stored.map_ids {
            planned[region.stream].stream.map_ids.push(*map_id);
        }
        Ok((session, stored))
    }
}

/// Size of all partitions whose content is stored.
fn stored_len(planned: &[Planned<'_>]) -> u64 {
    let streams = planned.iter().map(|it| &it.stream);
    streams
        .filter(|stream| stream.content != StreamContent::NotStored)
        .map(|stream| stream.len)
        .sum()
}

fn unusable_files<'a>(session: &'a Session<'_>) -> impl Iterator<Item = Warning> + 'a {
    let indexes = session.damaged_indexes().iter();
    let indexes = indexes.map(|index| Warning::DamagedIndex { file: index.file });
    let tombstones = session.unusable_tombstones().iter();
    indexes.chain(tombstones.map(|it| Warning::UnusableTombstone { file: it.file }))
}

/// Bytes of the source that are in no partition and no partition table.
fn bytes_outside(layout: &DiskLayout, source_len: u64) -> u64 {
    let tables = layout.raw_extents.iter().map(|it| it.bytes.len() as u64);
    let partitions = layout.gpt.partitions.iter().map(|it| it.len);
    // The parser has checked that they lie inside the source and do not overlap.
    source_len - tables.chain(partitions).sum::<u64>()
}

/// The report of the counts, without what is known only to the caller.
fn report(backup_id: ObjectId, stored: &SessionReport, statistics: &Statistics) -> Report {
    Report {
        backup_id,
        used_bytes: statistics.used,
        new_chunks: stored.new_data_blobs,
        reused_chunks: 0,
        new_raw_bytes: statistics.new_raw,
        new_stored_bytes: statistics.new_stored,
        duration: Duration::from_millis(statistics.duration_ms),
        snapshot_time: None,
        bytes_outside_partitions: 0,
        warnings: Vec::new(),
    }
}

/// `host` is the computer that the disk is in, or empty.
pub(crate) fn backup_info(
    label: &str,
    source: SourceKind,
    host: &str,
) -> Result<BackupInfo, Error> {
    if label.len() > MAX_LABEL_LEN {
        return Err(Error::InvalidArgument {
            detail: "label is longer than 1 KiB".into(),
        });
    }
    // A clock before 1970 is recorded as 1970; the time is informational.
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    Ok(BackupInfo {
        created,
        source,
        tool_version: env!("CARGO_PKG_VERSION").into(),
        host: host.into(),
        label: label.into(),
    })
}

/// `source_len` is in bytes. The parser has refused a source that ends within a sector.
fn disk(gpt: &Gpt, source_len: u64, physical_sector_size: u32) -> Disk {
    let sector_size = gpt.sector_size.bytes();
    Disk {
        logical_sector_size: sector_size,
        physical_sector_size,
        total_sectors: source_len / u64::from(sector_size),
        partition_style: PartitionStyle::Gpt,
        guid: gpt.disk_guid,
        // A partition table has at most 128.
        partition_count: gpt.partitions.len() as u32,
    }
}
