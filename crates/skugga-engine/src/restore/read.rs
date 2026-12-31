//! The threads of a restore (`docs/architecture.md` section 5): one reads the packs, others
//! decode and check what it read, and the calling thread gets the results in the order of the
//! requests.
//!
//! Threads stop when a channel they use is disconnected, so each end of a channel is dropped by
//! the last thread that uses it.

use std::num::NonZeroUsize;
use std::thread;

use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use skugga_format::config::ChunkSize;
use skugga_format::header::ObjectId;
use skugga_repo::cancel::CancelToken;
use skugga_repo::reader::{BlobReader, PackReader};

use super::plan::{Record, Request};
use crate::Error;

/// Four decode much faster than a hard disk delivers.
const MAX_DECODERS: usize = 4;
/// For all requests from the one that is being written to the one that is being read. Only a
/// request that is larger by itself exceeds it, and is then the only one.
const MAX_MEMORY: u64 = 128 << 20;

#[derive(Clone, Copy)]
pub(super) struct Packs<'a> {
    pub(super) blobs: &'a BlobReader<'a>,
    pub(super) chunk_size: ChunkSize,
    pub(super) cancel: &'a CancelToken,
}

/// What was read for a request, or `None` if that failed.
struct Job {
    request: Request,
    bytes: Option<Vec<u8>>,
    result: Sender<Loaded>,
}

/// A request with the content of each record. `None` stands for one that could not be read,
/// decoded, or does not have its id.
struct Loaded {
    request: Request,
    contents: Vec<Option<Vec<u8>>>,
}

impl<'a> Packs<'a> {
    /// Calls `use_record` for all records of all requests, in order, until it fails. Its content
    /// has the right id. Without content, the caller has to look for the chunk itself.
    ///
    /// Ends early without an error after a cancel, which the caller has to notice. All threads
    /// have ended when this returns. It panics if one of them did.
    pub(super) fn load(
        self,
        requests: Vec<Request>,
        use_record: impl FnMut(&Record, Option<Vec<u8>>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        thread::scope(|scope| self.start(scope, requests).use_all(use_record))
    }

    fn start<'scope>(
        self,
        scope: &'scope thread::Scope<'scope, '_>,
        requests: Vec<Request>,
    ) -> Results
    where
        'a: 'scope,
    {
        // How much is in memory limits all three queues.
        let (jobs, job_queue) = unbounded();
        let (order, results) = unbounded();
        let (free, freed) = unbounded();
        let mut reader = Reader {
            packs: self,
            open: None,
            room: Room { used: 0, freed },
            order,
            jobs,
        };
        scope.spawn(move || reader.run(requests));
        for _ in 0..decoder_count() {
            let jobs = job_queue.clone();
            scope.spawn(move || decode(&jobs, self.chunk_size));
        }
        Results { results, free }
    }
}

/// The end of the calling thread. The threads stop when it is dropped.
struct Results {
    /// In the order of the requests.
    results: Receiver<Receiver<Loaded>>,
    /// Back to the reader.
    free: Sender<u64>,
}

impl Results {
    fn use_all(
        self,
        mut use_record: impl FnMut(&Record, Option<Vec<u8>>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        // A result that never comes means that a thread panicked, and then the scope does, too.
        for loaded in self.results.iter().map_while(|result| result.recv().ok()) {
            let mut records = loaded.request.records.iter().zip(loaded.contents);
            records.try_for_each(|(record, content)| use_record(record, content))?;
            // The reader may have ended.
            let _ = self.free.send(loaded.request.memory());
        }
        Ok(())
    }
}

fn decoder_count() -> usize {
    let processors = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    processors.min(MAX_DECODERS)
}

struct Reader<'a> {
    packs: Packs<'a>,
    /// Kept for the next request.
    open: Option<(ObjectId, PackReader)>,
    room: Room,
    /// Where the result of each request will arrive.
    order: Sender<Receiver<Loaded>>,
    jobs: Sender<Job>,
}

impl Reader<'_> {
    fn run(&mut self, requests: Vec<Request>) {
        // It does not matter whether all were read: the caller counts what it writes.
        let _ = requests.into_iter().all(|request| self.read(request));
    }

    /// Returns whether to go on.
    fn read(&mut self, request: Request) -> bool {
        if !self.room.take(request.memory()) || self.packs.cancel.is_cancelled() {
            return false;
        }
        let (result, receiver) = bounded(1);
        if self.order.send(receiver).is_err() {
            return false;
        }
        let bytes = self.bytes_of(&request);
        let job = Job {
            request,
            bytes,
            result,
        };
        self.jobs.send(job).is_ok()
    }

    /// The error is not kept: each chunk is then read alone, which finds its own.
    fn bytes_of(&mut self, request: &Request) -> Option<Vec<u8>> {
        let open = self.open.take().filter(|(pack, _)| *pack == request.pack);
        let mut pack = match open {
            Some((_, pack)) => pack,
            None => self.packs.blobs.open_pack(request.pack).ok()?,
        };
        let bytes = pack.read(request.start..request.end).ok()?;
        self.open = Some((request.pack, pack));
        Some(bytes)
    }
}

/// Memory that the reader may still fill.
struct Room {
    used: u64,
    /// What was given back.
    freed: Receiver<u64>,
}

impl Room {
    /// Waits until there is room. Returns `false` if nobody can give any back.
    ///
    /// The requests in memory are those before this one, so the caller of [`Packs::load`] can
    /// always go on.
    fn take(&mut self, len: u64) -> bool {
        let mut is_open = true;
        while is_open && self.is_full_for(len) {
            is_open = self.wait();
        }
        self.used += len;
        is_open
    }

    /// Whatever its size, a request that is alone in memory has room.
    const fn is_full_for(&self, len: u64) -> bool {
        self.used > 0 && self.used + len > MAX_MEMORY
    }

    fn wait(&mut self) -> bool {
        let freed = self.freed.recv();
        self.used -= freed.unwrap_or(0);
        freed.is_ok()
    }
}

/// Ends when the reader has ended.
fn decode(jobs: &Receiver<Job>, chunk_size: ChunkSize) {
    for job in jobs {
        let start = job.request.start;
        let content_of = |record: &Record| {
            let position = u64::from(record.entry.offset) - start;
            let bytes = job.bytes.as_ref()?.get(usize::try_from(position).ok()?..)?;
            record.entry.decode_blob(bytes, chunk_size).ok()
        };
        let contents = job.request.records.iter().map(content_of).collect();
        // After an error, nobody waits for it.
        let _ = job.result.send(Loaded {
            request: job.request,
            contents,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A result that never comes is that of a thread that panicked.
    #[test]
    fn nothing_is_used_after_a_missing_result() {
        let (order, results) = unbounded();
        let (free, freed) = unbounded();
        for is_there in [true, false, true] {
            let (result, receiver) = bounded(1);
            order.send(receiver).unwrap();
            let loaded = Loaded {
                request: Request::of_one_record(),
                contents: vec![None],
            };
            let _ = is_there.then(|| result.send(loaded).unwrap());
        }
        let mut used = 0;

        let result = Results { results, free }.use_all(|_, _| {
            used += 1;
            Ok(())
        });

        assert!(result.is_ok());
        assert_eq!((used, freed.len()), (1, 1));
    }

    #[test]
    fn room_is_limited_but_never_refused_to_the_first() {
        let (free, freed) = unbounded();
        let mut room = Room { used: 0, freed };
        assert!(room.take(MAX_MEMORY + 1));
        free.send(MAX_MEMORY + 1).unwrap();
        assert!(room.take(MAX_MEMORY - 1));
        assert!(room.take(1));
        assert_eq!(room.used, MAX_MEMORY);

        free.send(1).unwrap();
        free.send(MAX_MEMORY - 1).unwrap();
        assert!(room.take(2));
        assert_eq!(room.used, 2);

        drop(free);
        assert!(room.take(MAX_MEMORY - 2));
        assert!(!room.take(1));
    }
}
