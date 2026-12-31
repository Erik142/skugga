//! Reading many blobs with several threads (`docs/architecture.md` section 5): one reads the
//! packs, others decode and check what it read, and the calling thread gets the results in the
//! order of the requests. A restore and a verification use it.
//!
//! Threads stop when a channel they use is disconnected, so each end of a channel is dropped by
//! the last thread that uses it.

mod plan;

use std::num::NonZeroUsize;
use std::thread;

use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use skugga_format::header::ObjectId;

use crate::cancel::CancelToken;
use crate::error::Error;
use crate::reader::{BlobReader, read_at};
use crate::repository::{Repository, files};
use crate::storage::{ObjectName, ReadFile};

pub use plan::{Record, Request, Stored, requests};

/// Four decode much faster than a hard disk delivers.
const MAX_DECODERS: usize = 4;
/// For all requests from the one that is being used to the one that is being read. Only a
/// request that is larger by itself exceeds it, and is then the only one.
const MAX_MEMORY: u64 = 128 << 20;

/// Why there is no content of a record.
#[derive(Debug)]
pub enum Unusable {
    /// The request failed, for which another record or a gap can be the cause. The record may be
    /// intact, so it has to be read alone.
    NotRead,
    /// It was read, but cannot be decoded or does not have its id.
    Bad(Error),
}

type Content = Result<Vec<u8>, Unusable>;

/// What was read for a request, or `None` if that failed.
struct Job<T> {
    request: Request<T>,
    bytes: Option<Vec<u8>>,
    result: Sender<Loaded<T>>,
}

/// A request with the content of each record.
struct Loaded<T> {
    request: Request<T>,
    contents: Vec<Content>,
}

impl BlobReader<'_> {
    /// Calls `use_record` for all records of all requests, in order, until it fails. Its content
    /// has the right id.
    ///
    /// Ends early without an error after a cancel, which the caller has to notice. All threads
    /// have ended when this returns. It panics if one of them did.
    pub fn read_ahead<T: Send, E>(
        &self,
        requests: impl Iterator<Item = Request<T>> + Send,
        cancel: &CancelToken,
        use_record: impl FnMut(Record<T>, Result<Vec<u8>, Unusable>) -> Result<(), E>,
    ) -> Result<(), E> {
        let repository = self.repository;
        Packs { repository, cancel }.load(requests, use_record)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Packs<'a> {
    pub(crate) repository: &'a Repository,
    pub(crate) cancel: &'a CancelToken,
}

impl<'a> Packs<'a> {
    /// See [`BlobReader::read_ahead`]. Takes no lock.
    pub(crate) fn load<T: Send, E>(
        self,
        requests: impl Iterator<Item = Request<T>> + Send,
        use_record: impl FnMut(Record<T>, Content) -> Result<(), E>,
    ) -> Result<(), E> {
        thread::scope(|scope| self.start(scope, requests).use_all(use_record))
    }

    fn start<'scope, T: Send + 'scope>(
        self,
        scope: &'scope thread::Scope<'scope, '_>,
        requests: impl Iterator<Item = Request<T>> + Send + 'scope,
    ) -> Results<T>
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
            scope.spawn(move || decode(&jobs, self.repository));
        }
        Results { results, free }
    }
}

/// The end of the calling thread. The threads stop when it is dropped.
struct Results<T> {
    /// In the order of the requests.
    results: Receiver<Receiver<Loaded<T>>>,
    /// Back to the reader.
    free: Sender<u64>,
}

impl<T> Results<T> {
    fn use_all<E>(
        self,
        mut use_record: impl FnMut(Record<T>, Content) -> Result<(), E>,
    ) -> Result<(), E> {
        // A result that never comes means that a thread panicked, and then the scope does, too.
        for loaded in self.results.iter().map_while(|result| result.recv().ok()) {
            let memory = loaded.request.memory();
            let mut records = loaded.request.records.into_iter().zip(loaded.contents);
            records.try_for_each(|(record, content)| use_record(record, content))?;
            // The reader may have ended.
            let _ = self.free.send(memory);
        }
        Ok(())
    }
}

fn decoder_count() -> usize {
    let processors = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    processors.min(MAX_DECODERS)
}

struct Reader<'a, T> {
    packs: Packs<'a>,
    /// Kept for the next request.
    open: Option<(ObjectId, Box<dyn ReadFile>)>,
    room: Room,
    /// Where the result of each request will arrive.
    order: Sender<Receiver<Loaded<T>>>,
    jobs: Sender<Job<T>>,
}

impl<T> Reader<'_, T> {
    fn run(&mut self, mut requests: impl Iterator<Item = Request<T>>) {
        // It does not matter whether all were read: the caller counts what it uses.
        let _ = requests.all(|request| self.read(request));
    }

    /// Returns whether to go on.
    fn read(&mut self, request: Request<T>) -> bool {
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

    /// The error is not kept: each record is then read alone, which finds its own.
    fn bytes_of(&mut self, request: &Request<T>) -> Option<Vec<u8>> {
        let open = self.open.take().filter(|(pack, _)| *pack == request.pack);
        let name = ObjectName::Pack(request.pack);
        let mut file = match open {
            Some((_, file)) => file,
            None => files::open_file(self.packs.repository.storage(), &name).ok()?,
        };
        let len = usize::try_from(request.end - request.start).ok()?;
        let mut bytes = vec![0; len];
        read_at(file.as_mut(), name, request.start, &mut bytes).ok()?;
        self.open = Some((request.pack, file));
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
fn decode<T>(jobs: &Receiver<Job<T>>, repository: &Repository) {
    let chunk_size = repository.config().chunk_size();
    for job in jobs {
        let start = job.request.start;
        let name = ObjectName::Pack(job.request.pack);
        // Nothing after the record, so that the error is the same as when it is read alone.
        let record_bytes = |record: &Record<T>| {
            let position = usize::try_from(u64::from(record.entry.offset) - start).ok()?;
            let len = usize::try_from(record.entry.info.record_len()).ok()?;
            job.bytes.as_ref()?.get(position..)?.get(..len)
        };
        let content_of = |record: &Record<T>| {
            let bytes = record_bytes(record).ok_or(Unusable::NotRead)?;
            let content = record.entry.decode_blob(bytes, chunk_size);
            content.map_err(|error| Unusable::Bad(Error::format(name, error)))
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
                request: plan::tests::one_record(),
                contents: vec![Err(Unusable::NotRead)],
            };
            let _ = is_there.then(|| result.send(loaded).unwrap());
        }
        let mut used = 0;

        let result = Results { results, free }.use_all(|_, _| {
            used += 1;
            Ok::<_, Error>(())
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
