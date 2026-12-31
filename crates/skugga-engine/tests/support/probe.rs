//! A source that calls the test in every read, on the thread that reads.

use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use skugga_engine::Error;
use skugga_engine::source::{BlockSource, MemorySource, Provenance};

type Hook<'a> = Box<dyn Fn(&Range<usize>) -> io::Result<()> + Send + Sync + 'a>;

pub struct Probe<'a> {
    inner: MemorySource,
    /// Gets the range before it is read, and can delay the read or let it fail.
    hook: Hook<'a>,
    /// The thread that runs the backup.
    caller: ThreadId,
    /// The ranges of all reads, in the order in which they started, and who made them.
    reads: Mutex<Vec<(ThreadId, Range<usize>)>>,
}

impl<'a> Probe<'a> {
    pub fn new(
        bytes: Vec<u8>,
        hook: impl Fn(&Range<usize>) -> io::Result<()> + Send + Sync + 'a,
    ) -> Self {
        Self {
            inner: MemorySource::new(bytes),
            hook: Box::new(hook),
            caller: thread::current().id(),
            reads: Mutex::default(),
        }
    }

    pub fn reads(&self) -> Vec<Range<usize>> {
        let reads = self.reads.lock().unwrap();
        reads.iter().map(|(_, range)| range.clone()).collect()
    }

    /// The reads for the content of partitions. The tables and the metadata of file systems are
    /// read by the calling thread.
    pub fn requests(&self) -> Vec<Range<usize>> {
        let reads = self.reads.lock().unwrap();
        let requests = reads.iter().filter(|(thread, _)| *thread != self.caller);
        requests.map(|(_, range)| range.clone()).collect()
    }
}

impl BlockSource for Probe<'_> {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let start = offset as usize;
        let range = start..start + buf.len();
        let read = (thread::current().id(), range.clone());
        self.reads.lock().unwrap().push(read);
        (self.hook)(&range)?;
        self.inner.read_at(offset, buf)
    }

    fn check_unchanged(&self) -> io::Result<()> {
        Ok(())
    }

    fn provenance(&self) -> Provenance {
        self.inner.provenance()
    }

    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }
}

/// Something that one thread waits for and another one does.
#[derive(Default)]
pub struct Event(AtomicBool);

impl Event {
    pub fn set(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Gives up after 10 s, so that a test fails instead of hanging. The test then has to notice
    /// that the event was not set in time.
    pub fn wait(&self) -> bool {
        let start = Instant::now();
        while !self.is_set() && start.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(1));
        }
        self.is_set()
    }
}
