//! The threads of a backup (`docs/architecture.md` section 5): the calling thread plans what to
//! read, a few readers read it, workers hash and compress, and one writer stores.
//!
//! Threads stop when a channel they use is disconnected, so each end of a channel is dropped by
//! the last thread that uses it.

use std::num::NonZeroUsize;
use std::sync::{Arc, OnceLock};
use std::thread;

use crossbeam_channel::{Receiver, Sender, bounded};
use skugga_format::blob::{Blob, BlobType};
use skugga_format::config::ChunkSize;
use skugga_format::region_map::Chunk;
use skugga_repo::cancel::CancelToken;
use skugga_repo::session::Session;

use super::reader::{Job, Planner, READERS, Reader, Reads, Request, max_request_len};
use super::region::Region;
use super::store::{Action, ChunkStore, Claim, Finished, Stored, Writer};
use crate::Error;
use crate::progress::Reporter;
use crate::source::BlockSource;

/// So that workers find the next chunks while the readers wait for the source. Each reader has one
/// more.
const BUFFERS_PER_WORKER: usize = 2;
/// One that the worker has finished, and one in the queue to the writer.
const RESULTS_PER_WORKER: usize = 2;

/// Requests that wait for a reader, so that readers find the next one while the calling thread
/// reads what is used in the next region.
const QUEUED_REQUESTS: usize = READERS;

/// Memory for the readers and everything that grows with the number of workers. Of the 512 MiB that
/// a backup may use besides the index, this leaves 64 MiB to the calling thread and the writer.
/// With the largest chunks they need up to 25 MiB for the chunk and the region map at hand, and
/// the session needs up to 20 MiB for the lists of the blobs that are in no index file yet.
const MAX_THREAD_BYTES: usize = 448 << 20;
/// More than zstd allocates to compress a chunk of the largest size (1.3 MB, measured).
const COMPRESSOR_BYTES: usize = 3 << 19;
/// For each chunk or request in flight: the list of the chunks of its region (33 KiB), and what the buffer
/// for a compressed chunk has in addition to the chunk size (up to 16 KiB).
const CHUNK_OVERHEAD: usize = 64 << 10;

pub(super) struct Pipeline<'a> {
    pub(super) source: &'a dyn BlockSource,
    pub(super) cancel: &'a CancelToken,
    pub(super) progress: &'a Reporter<'a>,
    pub(super) chunk_size: ChunkSize,
    pub(super) workers: NonZeroUsize,
}

/// What the threads before the workers use to reach them and the writer.
struct Inlet {
    jobs: Sender<Job>,
    free_buffers: Receiver<Vec<u8>>,
    results: Sender<Finished>,
}

impl Pipeline<'_> {
    /// Stores all chunks and the maps of the regions. All threads have ended when this returns.
    ///
    /// Of several errors, the first one is returned; one of the source counts once all reads that
    /// come before it are done. It ends the session.
    pub(super) fn run<'r>(
        &self,
        session: Session<'r>,
        regions: impl Iterator<Item = Result<Region, Error>>,
    ) -> Result<(Session<'r>, Stored), Error> {
        let store = ChunkStore::new(session);
        let failure = FirstError::default();
        let reads = Reads::new(self.cancel, &failure);
        let writer = Writer::new(&store, self.cancel, self.progress.counts());
        let stored = thread::scope(|scope| {
            let (inlet, results) = self.start_workers(scope, &store);
            let writer = scope.spawn(|| write(writer, results, &failure));
            let (requests, request_queue) = bounded(QUEUED_REQUESTS);
            let reader = Reader {
                source: self.source,
                reads: &reads,
                requests: request_queue,
                free_buffers: inlet.free_buffers,
                jobs: inlet.jobs,
            };
            let readers = vec![reader; READERS].into_iter();
            readers.for_each(|reader| drop(scope.spawn(|| reader.run())));
            // The readers end after the planner, the workers after all of them, and the writer
            // after all workers.
            self.planner(&reads, requests, inlet.results).run(regions);
            writer.join().expect("the writer does not panic")
        });
        match failure.0.into_inner() {
            Some(error) => Err(error),
            None => Ok((store.into_session(), stored)),
        }
    }

    /// Returns what leads to the workers, and the results for the writer.
    fn start_workers<'scope>(
        &self,
        scope: &'scope thread::Scope<'scope, '_>,
        store: &'scope ChunkStore<'_>,
    ) -> (Inlet, Receiver<Finished>) {
        let workers = worker_count(self.workers, self.chunk_size);
        let buffer_count = workers * BUFFERS_PER_WORKER + READERS;
        // There is room for all buffers in both queues, so only their number stops the readers.
        let (jobs, job_queue) = bounded(buffer_count);
        let (free, free_buffers) = bounded(buffer_count);
        let (results, result_queue) = bounded(workers);
        for _ in 0..buffer_count {
            let buffer = vec![0; max_request_len(self.chunk_size)];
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
        let inlet = Inlet {
            jobs,
            free_buffers,
            results,
        };
        (inlet, result_queue)
    }

    fn planner<'a>(
        &'a self,
        reads: &'a Reads<'a>,
        requests: Sender<Request>,
        results: Sender<Finished>,
    ) -> Planner<'a> {
        Planner {
            reads,
            progress: self.progress,
            chunks_per_request: max_request_len(self.chunk_size) / self.chunk_size.bytes() as usize,
            requests,
            results,
            next: 0,
        }
    }
}

/// As many workers as wanted, if there is memory for what they have in flight.
fn worker_count(wanted: NonZeroUsize, chunk_size: ChunkSize) -> usize {
    let chunk_len = chunk_size.bytes() as usize;
    // Each chunk or request can keep another region alive, whose bitmap has a bit for each 512
    // bytes of 1024 chunks.
    let bitmap_len = chunk_len / 4;
    let request_bytes = max_request_len(chunk_size) + bitmap_len + CHUNK_OVERHEAD;
    // A compressed chunk has a buffer as large as an uncompressed one.
    let result_bytes = chunk_len + bitmap_len + CHUNK_OVERHEAD;
    let worker_bytes =
        BUFFERS_PER_WORKER * request_bytes + RESULTS_PER_WORKER * result_bytes + COMPRESSOR_BYTES;
    let reader_bytes = READERS * request_bytes + QUEUED_REQUESTS * (bitmap_len + CHUNK_OVERHEAD);
    // There is room for 19 workers with the largest chunks.
    wanted
        .get()
        .min((MAX_THREAD_BYTES - reader_bytes) / worker_bytes)
}

/// The first of the errors of all threads.
#[derive(Default)]
pub(super) struct FirstError(OnceLock<Error>);

impl FirstError {
    /// Returns whether there was no error.
    pub(super) fn keep(&self, result: Result<(), Error>) -> bool {
        result
            .map_err(|error| {
                // An earlier error stays.
                let _ = self.0.set(error);
            })
            .is_ok()
    }

    pub(super) fn is_set(&self) -> bool {
        self.get().is_some()
    }

    pub(super) fn get(&self) -> Option<&Error> {
        self.0.get()
    }
}

struct Worker<'a, 'r> {
    store: &'a ChunkStore<'r>,
    chunk_size: ChunkSize,
    jobs: Receiver<Job>,
    /// Back to the readers.
    free: Sender<Vec<u8>>,
    results: Sender<Finished>,
}

impl Worker<'_, '_> {
    /// Ends when the readers or the writer have ended.
    fn run(self) {
        // The writer only ends early after an error, which it has kept.
        let _ = self.jobs.iter().try_for_each(|mut job| {
            let sent = self.finish(&mut job);
            // The readers may have ended.
            let _ = self.free.send(job.buffer);
            sent
        });
    }

    /// Fails if the writer has ended.
    fn finish(&self, job: &mut Job) -> Result<(), ()> {
        let Job { request, buffer } = job;
        let chunks = buffer.chunks_mut(self.chunk_size.bytes() as usize);
        for (slot, bytes) in request.slots.clone().zip(chunks) {
            let chunk = request.region.chunk(slot);
            let len = chunk.end - chunk.start;
            // It is not longer than a chunk can be.
            let bytes = &mut bytes[..len as usize];
            request.region.units().clear_unused(&chunk, bytes);
            let (chunk, action) = self.examine(bytes);
            let finished = Finished {
                region: Arc::clone(&request.region),
                slot,
                len,
                chunk,
                action,
            };
            self.results.send(finished).map_err(drop)?;
        }
        Ok(())
    }

    fn examine(&self, bytes: &[u8]) -> (Chunk, Action) {
        if bytes.iter().all(|&byte| byte == 0) {
            return (Chunk::Zero, Action::Nothing);
        }
        let blob = Blob::new(BlobType::Data, bytes, self.chunk_size)
            .expect("a chunk is neither empty nor longer than the chunk size");
        let id = blob.id();
        let action = match self.store.claim(id) {
            Claim::Store => Action::Store(blob.compress_owned()),
            Claim::Reused => Action::CountReused,
            Claim::Duplicate => Action::Nothing,
            Claim::Failed => Action::Fail,
        };
        (Chunk::Data(id), action)
    }
}

/// Stores the results until the workers have ended or something has failed.
fn write(mut writer: Writer<'_, '_>, results: Receiver<Finished>, failure: &FirstError) -> Stored {
    for finished in results {
        // After an error of the source, the rest is of no use.
        if failure.is_set() || !failure.keep(writer.add(finished)) {
            break;
        }
    }
    writer.into_stored()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_chunks_limit_the_number_of_workers() {
        // Chunk size in KiB, wanted workers, actual workers.
        for (chunk_kib, wanted, expected) in [
            (64, 1, 1),
            (64, 16, 16),
            (64, 1000, 112),
            (128, 1000, 107),
            (256, 16, 16),
            (256, 1000, 98),
            (512, 1000, 84),
            (1024, 1000, 65),
            (2048, 1000, 37),
            (4096, 1, 1),
            (4096, 16, 16),
            (4096, 19, 19),
            (4096, 20, 19),
            (4096, 1000, 19),
        ] {
            let chunk_size = ChunkSize::new(chunk_kib << 10).unwrap();
            let count = worker_count(NonZeroUsize::new(wanted).unwrap(), chunk_size);
            assert_eq!(count, expected, "{chunk_kib} KiB, {wanted} workers");
        }
    }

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
