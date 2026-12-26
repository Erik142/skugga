//! The threads of a backup (`docs/architecture.md` section 5): the calling thread reads, workers
//! hash and compress, and one writer stores.
//!
//! Threads stop when a channel they use is disconnected, so each end of a channel is dropped by
//! the last thread that uses it.

use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::{Arc, OnceLock};
use std::thread;

use crossbeam_channel::{Receiver, Sender, bounded};
use skugga_format::blob::{Blob, BlobType};
use skugga_format::config::ChunkSize;
use skugga_format::region_map::Chunk;
use skugga_repo::cancel::CancelToken;
use skugga_repo::session::Session;

use super::region::Region;
use super::store::{Action, ChunkStore, Claim, Finished, Stored, Writer};
use crate::Error;
use crate::progress::Reporter;
use crate::source::BlockSource;

/// So that workers find the next chunk while the reader waits for the source.
const BUFFERS_PER_WORKER: usize = 2;
/// One that the worker has finished, and one in the queue to the writer.
const RESULTS_PER_WORKER: usize = 2;

/// Memory for everything that grows with the number of workers. Of the 512 MiB that a backup may
/// use besides the index, this leaves 64 MiB to the reader and the writer. With the largest chunks
/// they need up to 25 MiB for the chunk and the region map at hand, and the session needs up to
/// 20 MiB for the lists of the blobs that are in no index file yet.
const MAX_WORKER_BYTES: usize = 448 << 20;
/// More than zstd allocates to compress a chunk of the largest size (1.3 MB, measured).
const COMPRESSOR_BYTES: usize = 3 << 19;
/// For each chunk in flight: the list of the chunks of its region (33 KiB), and what the buffer
/// for a compressed chunk has in addition to the chunk size (up to 16 KiB).
const CHUNK_OVERHEAD: usize = 64 << 10;

pub(super) struct Pipeline<'a> {
    pub(super) source: &'a dyn BlockSource,
    pub(super) cancel: &'a CancelToken,
    pub(super) progress: &'a Reporter<'a>,
    pub(super) chunk_size: ChunkSize,
    pub(super) workers: NonZeroUsize,
}

/// A chunk that was read.
struct Job {
    region: Arc<Region>,
    slot: usize,
    /// Its position in the source.
    range: Range<u64>,
    /// From the pool, and as long as a full chunk. It starts with the content.
    buffer: Vec<u8>,
}

impl Pipeline<'_> {
    /// Stores all chunks and the maps of the regions. All threads have ended when this returns.
    ///
    /// Of several errors, the first one is returned. It ends the session.
    pub(super) fn run<'r>(
        &self,
        session: Session<'r>,
        regions: impl Iterator<Item = Result<Region, Error>>,
    ) -> Result<(Session<'r>, Stored), Error> {
        let store = ChunkStore::new(session);
        let failure = FirstError::default();
        let writer = Writer::new(&store, self.cancel, self.progress.counts());
        let stored = thread::scope(|scope| {
            let (reader, results) = self.start_workers(scope, &store);
            let writer = scope.spawn(|| write(writer, results, &failure));
            // The workers end after the reader, and the writer after all of them.
            failure.keep(read(reader, regions));
            writer.join().expect("the writer does not panic")
        });
        match failure.0.into_inner() {
            Some(error) => Err(error),
            None => Ok((store.into_session(), stored)),
        }
    }

    /// Returns the reader, and the results for the writer.
    fn start_workers<'scope>(
        &self,
        scope: &'scope thread::Scope<'scope, '_>,
        store: &'scope ChunkStore<'_>,
    ) -> (Reader<'_>, Receiver<Finished>) {
        let workers = worker_count(self.workers, self.chunk_size);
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
            progress: self.progress,
            jobs,
            free_buffers,
            results,
        };
        (reader, result_queue)
    }
}

/// As many workers as wanted, if there is memory for what they have in flight.
fn worker_count(wanted: NonZeroUsize, chunk_size: ChunkSize) -> usize {
    let chunk_len = chunk_size.bytes() as usize;
    // Each chunk can keep another region alive, whose bitmap has a bit for each 512 bytes of
    // 1024 chunks. A compressed chunk has a buffer as large as an uncompressed one.
    let chunk_bytes = chunk_len + chunk_len / 4 + CHUNK_OVERHEAD;
    let worker_bytes = (BUFFERS_PER_WORKER + RESULTS_PER_WORKER) * chunk_bytes + COMPRESSOR_BYTES;
    // There is room for 20 workers with the largest chunks.
    wanted.get().min(MAX_WORKER_BYTES / worker_bytes)
}

struct Reader<'a> {
    source: &'a dyn BlockSource,
    cancel: &'a CancelToken,
    progress: &'a Reporter<'a>,
    jobs: Sender<Job>,
    free_buffers: Receiver<Vec<u8>>,
    /// For chunks that no worker has to see.
    results: Sender<Finished>,
}

/// Reads all chunks with used units. Ends early without an error if the other threads have ended.
fn read(
    reader: Reader<'_>,
    regions: impl Iterator<Item = Result<Region, Error>>,
) -> Result<(), Error> {
    for region in regions {
        if !read_region(&reader, &Arc::new(region?))? {
            break;
        }
    }
    Ok(())
}

/// Returns whether the other threads still run.
fn read_region(reader: &Reader<'_>, region: &Arc<Region>) -> Result<bool, Error> {
    for (slot, range) in region.chunks().enumerate() {
        if reader.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        reader.progress.report_if_due();
        let is_sent = if region.units().any_used(&range) {
            reader.read_chunk(region, slot, range)?
        } else {
            let unused = Finished {
                region: Arc::clone(region),
                slot,
                len: range.end - range.start,
                chunk: Chunk::Unused,
                action: Action::Nothing,
            };
            reader.results.send(unused).is_ok()
        };
        if !is_sent {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Reader<'_> {
    /// Returns whether the workers still run.
    fn read_chunk(
        &self,
        region: &Arc<Region>,
        slot: usize,
        range: Range<u64>,
    ) -> Result<bool, Error> {
        let Ok(mut buffer) = self.free_buffers.recv() else {
            return Ok(false);
        };
        let read = self.source.read_at(range.start, &mut buffer[..len(&range)]);
        read.map_err(|source| Error::Source {
            offset: range.start,
            source,
        })?;
        let job = Job {
            region: Arc::clone(region),
            slot,
            range,
            buffer,
        };
        Ok(self.jobs.send(job).is_ok())
    }
}

/// `chunk` is not longer than a chunk can be.
const fn len(chunk: &Range<u64>) -> usize {
    (chunk.end - chunk.start) as usize
}

/// The first of the errors of all threads.
#[derive(Default)]
struct FirstError(OnceLock<Error>);

impl FirstError {
    /// Returns whether there was no error.
    fn keep(&self, result: Result<(), Error>) -> bool {
        result
            .map_err(|error| {
                // An earlier error stays.
                let _ = self.0.set(error);
            })
            .is_ok()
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
        let _ = self.jobs.iter().try_for_each(|mut job| {
            let finished = self.finish(&mut job);
            // The reader may have ended.
            let _ = self.free.send(job.buffer);
            self.results.send(finished).map_err(drop)
        });
    }

    fn finish(&self, job: &mut Job) -> Finished {
        let bytes = &mut job.buffer[..len(&job.range)];
        job.region.units().clear_unused(&job.range, bytes);
        let (chunk, action) = if bytes.iter().all(|&byte| byte == 0) {
            (Chunk::Zero, Action::Nothing)
        } else {
            let blob = Blob::new(BlobType::Data, &*bytes, self.chunk_size)
                .expect("a chunk is neither empty nor longer than the chunk size");
            let id = blob.id();
            let action = match self.store.claim(id) {
                Claim::Store => Action::Store(blob.compress_owned()),
                Claim::Reused => Action::CountReused,
                Claim::Duplicate => Action::Nothing,
                Claim::Failed => Action::Fail,
            };
            (Chunk::Data(id), action)
        };
        Finished {
            region: Arc::clone(&job.region),
            slot: job.slot,
            len: job.range.end - job.range.start,
            chunk,
            action,
        }
    }
}

/// Stores the results until the workers have ended or something has failed.
fn write(mut writer: Writer<'_, '_>, results: Receiver<Finished>, failure: &FirstError) -> Stored {
    for finished in results {
        // After an error of the reader, the rest is of no use.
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
            (64, 1000, 217),
            (256, 16, 16),
            (256, 1000, 149),
            (4096, 1, 1),
            (4096, 16, 16),
            (4096, 20, 20),
            (4096, 21, 20),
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
