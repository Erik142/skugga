//! The threads of a backup (`docs/architecture.md` section 5): the calling thread reads, workers
//! hash and compress, and one writer stores.
//!
//! Threads stop when a channel they use is disconnected, so each end of a channel is dropped by
//! the last thread that uses it.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::{Arc, OnceLock};
use std::thread;

use crossbeam_channel::{Receiver, Sender, bounded};
use imgtool_format::blob::{Blob, BlobId, BlobType};
use imgtool_format::config::ChunkSize;
use imgtool_format::region_map::Chunk;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::session::Session;

use super::region::{Region, RegionKey};
use super::store::{ChunkStore, Finished, Writer};
use crate::Error;
use crate::source::BlockSource;

/// So that workers find the next chunk while the reader waits for the source.
const BUFFERS_PER_WORKER: usize = 2;
/// More than this gains nothing, and the queues would not fit in memory.
const MAX_WORKERS: usize = 256;

pub(super) struct Pipeline<'a> {
    pub(super) source: &'a dyn BlockSource,
    pub(super) cancel: &'a CancelToken,
    pub(super) chunk_size: ChunkSize,
    pub(super) workers: NonZeroUsize,
}

/// A chunk that was read.
struct Job {
    region: Arc<Region>,
    slot: usize,
    /// From the pool, and as long as a full chunk. The content is in the first `len` bytes.
    buffer: Vec<u8>,
    len: usize,
}

impl Pipeline<'_> {
    /// Stores all chunks and the maps of the regions, and returns the session and the map ids
    /// sorted by region. All threads have ended when this returns.
    ///
    /// Of several errors, the first one is returned. It ends the session.
    pub(super) fn run<'r>(
        &self,
        session: Session<'r>,
        regions: impl Iterator<Item = Region>,
    ) -> Result<(Session<'r>, BTreeMap<RegionKey, BlobId>), Error> {
        let store = ChunkStore::new(session);
        let failure = FirstError::default();
        let writer = Writer::new(&store, self.cancel);
        let map_ids = thread::scope(|scope| {
            let (reader, results) = self.start_workers(scope, &store);
            let writer = scope.spawn(|| write(writer, results, &failure));
            // The workers end after the reader, and the writer after the last worker.
            failure.keep(read(reader, regions));
            writer.join().expect("the writer does not panic")
        });
        match failure.0.into_inner() {
            Some(error) => Err(error),
            None => Ok((store.into_session(), map_ids)),
        }
    }

    /// Returns the reader, and the results for the writer.
    fn start_workers<'scope>(
        &self,
        scope: &'scope thread::Scope<'scope, '_>,
        store: &'scope ChunkStore<'_>,
    ) -> (Reader<'_>, Receiver<Finished>) {
        let workers = self.workers.get().min(MAX_WORKERS);
        let buffer_count = workers * BUFFERS_PER_WORKER;
        // There is room for all buffers in both queues, so only their number stops the reader.
        let (jobs, job_queue) = bounded(buffer_count);
        let (free, free_buffers) = bounded(buffer_count);
        let (results, result_queue) = bounded(workers);
        for _ in 0..buffer_count {
            let buffer = vec![0; self.chunk_size.bytes() as usize];
            free.send(buffer).expect("the receiver exists");
        }
        for _ in 0..workers {
            let worker = Worker {
                store,
                chunk_size: self.chunk_size,
                jobs: job_queue.clone(),
                free: free.clone(),
                results: results.clone(),
            };
            scope.spawn(move || worker.run());
        }
        let reader = Reader {
            source: self.source,
            cancel: self.cancel,
            jobs,
            free_buffers,
        };
        (reader, result_queue)
    }
}

struct Reader<'a> {
    source: &'a dyn BlockSource,
    cancel: &'a CancelToken,
    jobs: Sender<Job>,
    free_buffers: Receiver<Vec<u8>>,
}

/// Reads all chunks. Ends early without an error if the workers have ended.
fn read(reader: Reader<'_>, regions: impl Iterator<Item = Region>) -> Result<(), Error> {
    for (region, slot, range) in regions.flat_map(chunks) {
        if reader.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let Ok(mut buffer) = reader.free_buffers.recv() else {
            break;
        };
        // Not longer than a chunk.
        let len = (range.end - range.start) as usize;
        let read = reader.source.read_at(range.start, &mut buffer[..len]);
        read.map_err(|source| Error::Source {
            offset: range.start,
            source,
        })?;
        let job = Job {
            region,
            slot,
            buffer,
            len,
        };
        if reader.jobs.send(job).is_err() {
            break;
        }
    }
    Ok(())
}

/// The chunks of a region with their slots and positions in the source.
fn chunks(region: Region) -> impl Iterator<Item = (Arc<Region>, usize, Range<u64>)> {
    let region = Arc::new(region);
    let ranges: Vec<_> = region.chunks().collect();
    let slots = ranges.into_iter().enumerate();
    slots.map(move |(slot, range)| (Arc::clone(&region), slot, range))
}

/// The first of the errors of all threads.
#[derive(Default)]
struct FirstError(OnceLock<Error>);

impl FirstError {
    /// Returns whether there was no error.
    fn keep(&self, result: Result<(), Error>) -> bool {
        // An earlier error stays.
        result.map_err(|error| self.0.set(error)).is_ok()
    }

    fn is_set(&self) -> bool {
        self.0.get().is_some()
    }
}

struct Worker<'a, 'r> {
    store: &'a ChunkStore<'r>,
    chunk_size: ChunkSize,
    jobs: Receiver<Job>,
    /// Back to the reader.
    free: Sender<Vec<u8>>,
    results: Sender<Finished>,
}

impl Worker<'_, '_> {
    /// Ends when the reader or the writer has ended.
    fn run(self) {
        // The writer only ends early after an error, which it has kept.
        let _ = self.jobs.iter().try_for_each(|job| {
            let finished = self.finish(&job);
            // The reader may have ended.
            let _ = self.free.send(job.buffer);
            self.results.send(finished)
        });
    }

    fn finish(&self, job: &Job) -> Finished {
        let bytes = &job.buffer[..job.len];
        let (chunk, new) = if bytes.iter().all(|&byte| byte == 0) {
            (Chunk::Zero, None)
        } else {
            let blob = Blob::new(BlobType::Data, bytes, self.chunk_size)
                .expect("a chunk is neither empty nor longer than the chunk size");
            let is_new = self.store.claim(blob.id());
            (
                Chunk::Data(blob.id()),
                is_new.then(|| blob.compress_owned()),
            )
        };
        Finished {
            region: Arc::clone(&job.region),
            slot: job.slot,
            chunk,
            new,
        }
    }
}

/// Stores the results until the workers have ended or something has failed.
fn write(
    mut writer: Writer<'_, '_>,
    results: Receiver<Finished>,
    failure: &FirstError,
) -> BTreeMap<RegionKey, BlobId> {
    for finished in results {
        // After an error of the reader, the rest is of no use.
        if failure.is_set() || !failure.keep(writer.add(finished)) {
            break;
        }
    }
    writer.into_map_ids()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_error_stays() {
        let failure = FirstError::default();
        assert!(failure.keep(Ok(())));
        assert!(!failure.is_set());

        assert!(!failure.keep(Err(Error::StorageFull)));
        assert!(!failure.keep(Err(Error::Cancelled)));
        assert!(failure.is_set());
        assert!(matches!(failure.0.into_inner(), Some(Error::StorageFull)));
    }
}
