//! The steps of a snapshot, in their order, and what is tried again.

use std::io;
use std::mem;
use std::time::{Duration, Instant};

use skugga_repo::cancel::CancelToken;

use super::source::Part;
use super::worker::{STEP_LIMIT, Worker};
use super::{
    Clock, FailedWriter, HResult, SnapshotProvider, SnapshotSession, SnapshotStage, Volume,
};
use crate::Error;

/// How long to wait before the next try while another snapshot is being created (BR-03).
const RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// From the first try on. After this time there is no other.
const RETRY_LIMIT: Duration = STEP_LIMIT;

/// How often to look for a cancel while waiting.
const POLL: Duration = Duration::from_millis(100);

/// What is needed to take snapshots.
#[derive(Clone, Copy)]
pub(super) struct SnapshotRequest<'a> {
    pub(super) provider: &'a dyn SnapshotProvider,
    pub(super) volumes: &'a [Volume],
    pub(super) cancel: &'a CancelToken,
    pub(super) clock: &'a dyn Clock,
}

/// A set of snapshots. It is released on drop.
pub(super) struct SnapshotSet<'a> {
    request: SnapshotRequest<'a>,
    worker: Worker<'a>,
    pub(super) failed_writers: Vec<FailedWriter>,
    /// From the request to the creation.
    pub(super) time: Duration,
}

impl<'a> SnapshotRequest<'a> {
    /// If a writer fails, everything is released and tried once more. If one fails again, the
    /// snapshots are taken all the same (vss-backup BR-02).
    pub(super) fn create(self) -> Result<SnapshotSet<'a>, Error> {
        let requested = self.clock.now();
        let mut set = self.prepare()?;
        if set.failed_writers.is_empty() {
            set.create(requested)?;
        }
        if set.failed_writers.is_empty() {
            return Ok(set);
        }
        drop(set);
        let mut set = self.prepare()?;
        set.create(requested)?;
        Ok(set)
    }

    /// Takes all steps before the creation.
    fn prepare(self) -> Result<SnapshotSet<'a>, Error> {
        let mut set = SnapshotSet {
            request: self,
            worker: Worker::start(self.provider.session(), self.clock),
            failed_writers: Vec::new(),
            time: Duration::ZERO,
        };
        set.step(SnapshotStage::Initialize, |it| it.initialize())?;
        set.step(SnapshotStage::GatherMetadata, |it| it.gather_metadata())?;
        set.start()?;
        let volumes = self.volumes.to_vec();
        set.step(SnapshotStage::AddVolumes, move |it| {
            it.add_volumes(&volumes)
        })?;
        set.step(SnapshotStage::Prepare, |it| it.prepare())?;
        set.ask_writers()?;
        Ok(set)
    }

    fn wait(self, duration: Duration) -> Result<(), Error> {
        let end = self.clock.now() + duration;
        while self.clock.now() < end {
            self.expect_wanted()?;
            let left = end.saturating_duration_since(self.clock.now());
            self.clock.sleep(left.min(POLL));
        }
        self.expect_wanted()
    }

    fn expect_wanted(self) -> Result<(), Error> {
        match self.cancel.is_cancelled() {
            true => Err(Error::Cancelled),
            false => Ok(()),
        }
    }
}

impl SnapshotSet<'_> {
    /// A cancel does not end a step, because the snapshot could not be released before it ends.
    fn step<T: Send + 'static>(
        &mut self,
        stage: SnapshotStage,
        step: impl FnOnce(&mut dyn SnapshotSession) -> Result<T, HResult> + Send + 'static,
    ) -> Result<T, Error> {
        let result = self.worker.run(step);
        self.request.expect_wanted()?;
        result.map_err(|code| Error::Snapshot { stage, code })
    }

    fn start(&mut self) -> Result<(), Error> {
        let clock = self.request.clock;
        let started = clock.now();
        loop {
            let result = self.step(SnapshotStage::StartSet, |it| it.start_set());
            let has_time = clock.now().duration_since(started) < RETRY_LIMIT;
            match result {
                Err(Error::Snapshot {
                    code: HResult::SNAPSHOT_IN_PROGRESS,
                    ..
                }) if has_time => self.request.wait(RETRY_INTERVAL)?,
                result => return result,
            }
        }
    }

    fn create(&mut self, requested: Instant) -> Result<(), Error> {
        self.step(SnapshotStage::Create, |it| it.create())?;
        self.time = self.request.clock.now().duration_since(requested);
        self.ask_writers()
    }

    /// Keeps those that failed earlier. An application can have several equal writers.
    fn ask_writers(&mut self) -> Result<(), Error> {
        let mut failed = self.step(SnapshotStage::WriterStatus, |it| it.failed_writers())?;
        // A manifest cannot record a failure without a code.
        for writer in failed.iter_mut().filter(|it| it.code == HResult(0)) {
            writer.code = HResult::UNEXPECTED;
        }
        let mut earlier = mem::take(&mut self.failed_writers);
        earlier.retain(|writer| !failed.contains(writer));
        failed.append(&mut earlier);
        self.failed_writers = failed;
        Ok(())
    }

    /// `volumes` are those of the request, each with the number of its partition. A snapshot of
    /// another length than its volume is refused (vss-backup BR-05).
    pub(super) fn open(&mut self, volumes: Vec<(u32, Volume)>) -> Result<Vec<Part>, Error> {
        let open = |(partition, volume)| self.open_one(partition, volume);
        volumes.into_iter().map(open).collect()
    }

    fn open_one(&mut self, partition: u32, volume: Volume) -> Result<Part, Error> {
        let name = volume.clone();
        let device = self.step(SnapshotStage::Open, move |it| it.open(&name))?;
        if device.size() != volume.len {
            return Err(Error::UnsupportedPartition {
                partition,
                what: "its snapshot has another length; --exclude leaves it out",
            });
        }
        Ok(Part { device, volume })
    }

    /// Windows can remove a snapshot by itself, and what was read from it cannot be trusted then
    /// (vss-backup FR-14). `volumes` are those of the request.
    pub(super) fn expect_present(&mut self, volumes: &[Volume]) -> Result<(), Error> {
        volumes
            .iter()
            .try_for_each(|volume| self.expect_one_present(volume))
    }

    fn expect_one_present(&mut self, volume: &Volume) -> Result<(), Error> {
        let name = volume.clone();
        let ask = move |it: &mut dyn SnapshotSession| it.expect_present(&name);
        match self.step(SnapshotStage::StillExists, ask) {
            Err(Error::Snapshot {
                code: HResult::SNAPSHOT_NOT_FOUND,
                ..
            }) => Err(Error::Source {
                offset: volume.offset,
                source: io::Error::new(io::ErrorKind::NotFound, "the snapshot is gone"),
            }),
            result => result,
        }
    }

    pub(super) fn complete(&mut self) -> Result<(), Error> {
        self.step(SnapshotStage::Complete, |it| it.complete())
    }
}
