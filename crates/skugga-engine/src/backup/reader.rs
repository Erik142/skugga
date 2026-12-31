//! Reading the source with several requests in flight. The calling thread plans the requests,
//! and a few readers carry them out.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};

use crossbeam_channel::{Receiver, Sender};
use skugga_format::config::ChunkSize;
use skugga_format::region_map::Chunk;
use skugga_repo::cancel::CancelToken;

use super::pipeline::FirstError;
use super::region::Region;
use super::store::{Action, Finished};
use crate::Error;
use crate::progress::Reporter;
use crate::source::BlockSource;

/// Requests in flight. An SSD needs several to be busy, and more than this gained little.
pub(super) const READERS: usize = 4;
/// Longer ones are not faster, and this is what the buffers need for each request.
const MAX_REQUEST_LEN: usize = 1 << 20;

/// The length of the longest request: as many chunks as fit, but at least one.
pub(super) fn max_request_len(chunk_size: ChunkSize) -> usize {
    let chunk_len = chunk_size.bytes() as usize;
    chunk_len * (MAX_REQUEST_LEN / chunk_len).max(1)
}

/// Consecutive chunks of a region that all have used units.
pub(super) struct Request {
    /// Its position in the order of all requests.
    index: u64,
    pub(super) region: Arc<Region>,
    pub(super) slots: Range<usize>,
}

impl Request {
    /// Its position in the source.
    fn range(&self) -> Range<u64> {
        self.region.chunk(self.slots.start).start..self.region.chunk(self.slots.end - 1).end
    }
}

/// A request whose content was read.
pub(super) struct Job {
    pub(super) request: Request,
    /// From the pool, and as long as the longest request. It starts with the content.
    pub(super) buffer: Vec<u8>,
}

/// Which reads are not done yet, and the error that comes first in the order of the requests, not
/// in time.
pub(super) struct Reads<'a> {
    cancel: &'a CancelToken,
    /// Gets the error once it is settled: no earlier request can still fail.
    failure: &'a FirstError,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    unfinished: BTreeSet<u64>,
    /// The first request that failed.
    failed: Option<u64>,
    /// Its error, from when it is finished until the error is settled.
    error: Option<Error>,
}

impl State {
    /// The failure of a request replaces that of later ones.
    fn keep(&mut self, index: u64, error: Option<Error>) {
        if self.failed.is_none_or(|failed| index <= failed) {
            self.failed = Some(index);
            self.error = error;
        }
    }

    fn take_settled(&mut self) -> Option<Error> {
        let failed = self.failed?;
        let is_settled = self.unfinished.first().is_none_or(|&first| first > failed);
        self.error.take_if(|_| is_settled)
    }
}

impl<'a> Reads<'a> {
    pub(super) fn new(cancel: &'a CancelToken, failure: &'a FirstError) -> Self {
        Self {
            cancel,
            failure,
            state: Mutex::default(),
        }
    }

    fn start(&self, index: u64) {
        self.lock().unfinished.insert(index);
    }

    /// To be called before the search for the position of an error, so that no later request
    /// starts in the meantime.
    fn fail(&self, index: u64) {
        self.lock().keep(index, None);
    }

    fn finish(&self, index: u64, result: Result<(), Error>) {
        let mut state = self.lock();
        if let Err(error) = result {
            state.keep(index, Some(error));
        }
        state.unfinished.remove(&index);
        if let Some(error) = state.take_settled() {
            self.settle(error);
        }
    }

    /// A cancel that came before is what the caller gets.
    fn settle(&self, error: Error) {
        let is_cancelled = self.cancel.is_cancelled();
        let error = if is_cancelled {
            Error::Cancelled
        } else {
            error
        };
        self.failure.keep(Err(error));
    }

    fn has_failed(&self) -> bool {
        self.lock().failed.is_some()
    }

    /// Whether the result of this request would not be used, whatever it is. The backup already
    /// has an error then that comes before one of this request.
    fn is_pointless(&self, index: u64) -> bool {
        self.cancel.is_cancelled()
            || self.failure.is_set()
            || self.lock().failed.is_some_and(|failed| failed < index)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect(NOT_POISONED)
    }
}

const NOT_POISONED: &str = "no thread panics while it holds the lock";

/// Cuts the regions into requests.
pub(super) struct Planner<'a> {
    pub(super) reads: &'a Reads<'a>,
    pub(super) progress: &'a Reporter<'a>,
    pub(super) chunks_per_request: usize,
    pub(super) requests: Sender<Request>,
    /// For chunks that nobody has to read.
    pub(super) results: Sender<Finished>,
    /// The index of the next request.
    pub(super) next: u64,
}

impl Planner<'_> {
    /// Requests all chunks with used units. Ends early if a reader has failed or the other
    /// threads have ended.
    pub(super) fn run(mut self, mut regions: impl Iterator<Item = Result<Region, Error>>) {
        let planned = regions.try_for_each(|region| self.plan(&Arc::new(region?)));
        if let Err(error) = planned {
            // What was requested before comes first.
            self.reads.finish(self.next, Err(error));
        }
    }

    fn plan(&mut self, region: &Arc<Region>) -> Result<(), Error> {
        for (slots, is_used) in region.runs(self.chunks_per_request) {
            self.expect_going_on()?;
            self.progress.report_if_due();
            self.send(Arc::clone(region), slots, is_used)?;
        }
        Ok(())
    }

    /// After a failure, the backup already has an error that comes before this one.
    fn expect_going_on(&self) -> Result<(), Error> {
        if self.reads.cancel.is_cancelled() || self.reads.has_failed() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    /// Fails if the other threads have ended, which they only do after an error of the writer.
    fn send(
        &mut self,
        region: Arc<Region>,
        slots: Range<usize>,
        is_used: bool,
    ) -> Result<(), Error> {
        if is_used {
            let request = Request {
                index: self.next,
                region,
                slots,
            };
            self.reads.start(self.next);
            self.next += 1;
            return self.requests.send(request).map_err(|_| Error::Cancelled);
        }
        for slot in slots {
            let chunk = region.chunk(slot);
            let unused = Finished {
                region: Arc::clone(&region),
                slot,
                len: chunk.end - chunk.start,
                chunk: Chunk::Unused,
                action: Action::Nothing,
            };
            self.results.send(unused).map_err(|_| Error::Cancelled)?;
        }
        Ok(())
    }
}

/// Reads what is requested, one request at a time.
#[derive(Clone)]
pub(super) struct Reader<'a> {
    pub(super) source: &'a dyn BlockSource,
    pub(super) reads: &'a Reads<'a>,
    pub(super) requests: Receiver<Request>,
    pub(super) free_buffers: Receiver<Vec<u8>>,
    pub(super) jobs: Sender<Job>,
}

impl Reader<'_> {
    /// Ends when nothing more is requested, or when the workers have ended.
    pub(super) fn run(self) {
        let mut unused = None;
        while let Some(buffer) = self.serve(unused) {
            unused = buffer;
        }
    }

    /// Serves one request, with the buffer that the one before did not need. Returns the buffer
    /// if this one does not need it either, and `None` if there is nothing more to do.
    ///
    /// The buffer comes before the request. A reader that took a request and then waited for a
    /// buffer could wait forever, if readers whose requests come later and fail hold all of them.
    fn serve(&self, unused: Option<Vec<u8>>) -> Option<Option<Vec<u8>>> {
        let mut buffer = unused.or_else(|| self.free_buffers.recv().ok())?;
        let request = self.requests.recv().ok()?;
        if !self.read(&request, &mut buffer) {
            // The reader goes on to empty the queue, so that the planner does not wait.
            return Some(Some(buffer));
        }
        self.jobs.send(Job { request, buffer }).ok()?;
        Some(None)
    }

    /// Returns whether it was read. If not, the failure is kept.
    fn read(&self, request: &Request, buffer: &mut [u8]) -> bool {
        let result = self.try_read(request, buffer);
        let is_read = result.is_ok();
        self.reads.finish(request.index, result);
        is_read
    }

    fn try_read(&self, request: &Request, buffer: &mut [u8]) -> Result<(), Error> {
        self.expect_useful(request)?;
        let Err(error) = self.read_range(&request.range(), buffer) else {
            return Ok(());
        };
        self.reads.fail(request.index);
        self.find_bad_chunk(request, buffer)?;
        Err(error)
    }

    fn expect_useful(&self, request: &Request) -> Result<(), Error> {
        if self.reads.is_pointless(request.index) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    /// Fails with the error that reading chunk by chunk gives, if there still is one.
    fn find_bad_chunk(&self, request: &Request, buffer: &mut [u8]) -> Result<(), Error> {
        if request.slots.len() == 1 {
            return Ok(());
        }
        for slot in request.slots.clone() {
            self.expect_useful(request)?;
            self.read_range(&request.region.chunk(slot), buffer)?;
        }
        Ok(())
    }
    /// `range` is not longer than the buffer.
    fn read_range(&self, range: &Range<u64>, buffer: &mut [u8]) -> Result<(), Error> {
        let bytes = &mut buffer[..(range.end - range.start) as usize];
        let read = self.source.read_at(range.start, bytes);
        read.map_err(|source| Error::Source {
            offset: range.start,
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed_at(offset: u64) -> Error {
        let source = std::io::ErrorKind::TimedOut.into();
        Error::Source { offset, source }
    }

    #[test]
    fn requests_have_as_many_chunks_as_fit() {
        for (chunk_kib, expected_kib) in [(64, 1024), (512, 1024), (1024, 1024), (4096, 4096)] {
            let chunk_size = ChunkSize::new(chunk_kib << 10).unwrap();
            let len = max_request_len(chunk_size);
            assert_eq!(len, expected_kib << 10, "{chunk_kib} KiB");
        }
    }

    /// The offset of the error that the backup returns so far.
    fn settled(failure: &FirstError) -> Option<u64> {
        failure.get().map(|error| match error {
            Error::Source { offset, .. } => *offset,
            error => panic!("{error:?}"),
        })
    }

    #[test]
    fn first_failure_counts_once_all_earlier_requests_are_finished() {
        let (cancel, failure) = <(CancelToken, FirstError)>::default();
        let reads = Reads::new(&cancel, &failure);
        (0..5).for_each(|index| reads.start(index));

        reads.finish(3, Err(failed_at(30)));
        reads.finish(4, Err(failed_at(40)));
        assert!(reads.has_failed() && reads.is_pointless(4) && !reads.is_pointless(2));
        reads.finish(0, Ok(()));
        reads.fail(1);
        reads.finish(2, Err(failed_at(20)));
        assert_eq!(settled(&failure), None, "request 1 is not finished");

        reads.finish(1, Err(failed_at(10)));
        assert_eq!(settled(&failure), Some(10));
    }

    #[test]
    fn failure_does_not_wait_for_later_requests() {
        let (cancel, failure) = <(CancelToken, FirstError)>::default();
        let reads = Reads::new(&cancel, &failure);
        (0..2).for_each(|index| reads.start(index));

        reads.finish(0, Err(failed_at(10)));
        cancel.cancel();
        reads.finish(1, Err(Error::Cancelled));

        assert_eq!(settled(&failure), Some(10));
    }

    #[test]
    fn cancel_counts_until_the_failure_is_settled() {
        let (cancel, failure) = <(CancelToken, FirstError)>::default();
        let reads = Reads::new(&cancel, &failure);
        (0..2).for_each(|index| reads.start(index));

        reads.finish(1, Err(failed_at(10)));
        cancel.cancel();
        reads.finish(0, Ok(()));

        assert!(matches!(failure.get(), Some(Error::Cancelled)));
    }
}
