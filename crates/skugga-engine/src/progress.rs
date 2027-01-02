//! Progress of long operations.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// At most 10 events a second.
const MIN_INTERVAL: Duration = Duration::from_millis(100);

/// Receives progress on the thread that called the operation, at most 10 times a second. The
/// event at the end of a phase always comes, even if it exceeds that. It must not block.
pub trait ProgressSink {
    fn report(&self, progress: Progress);
}

impl<F: Fn(Progress)> ProgressSink for F {
    fn report(&self, progress: Progress) {
        self(progress);
    }
}

/// How far an operation has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    /// Bytes that need no more work, including those that need not be stored. Never decreases,
    /// and reaches `total` at the end of the phase.
    pub done: u64,
    /// Size of all partitions whose content is stored.
    pub total: u64,
    /// Bytes that were not stored before, including region maps, uncompressed. 0 in a restore.
    pub new_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Reading the source and storing what is new.
    Store,
    /// Checking that a backup is complete, before the target of a restore is modified.
    Check,
    /// Writing the content of all partitions to the target.
    Write,
    /// Reading what was written to a disk and comparing it, if that was asked for.
    ReadBack,
}

/// What has been done so far. One thread updates it while another one reads it.
#[derive(Default)]
pub(crate) struct Counts {
    done: AtomicU64,
    new_bytes: AtomicU64,
}

impl Counts {
    /// `len` more bytes are done, and `new_bytes` were stored in total.
    pub(crate) fn update(&self, len: u64, new_bytes: u64) {
        // The two numbers need not fit together exactly.
        self.new_bytes.store(new_bytes, Ordering::Relaxed);
        self.done.fetch_add(len, Ordering::Relaxed);
    }
}

/// Reports the progress of one phase.
pub(crate) struct Reporter<'a> {
    sink: &'a dyn ProgressSink,
    phase: Phase,
    total: u64,
    counts: Counts,
    /// When the sink returned from the last event.
    last: Cell<Option<Instant>>,
}

impl<'a> Reporter<'a> {
    pub(crate) fn new(sink: &'a dyn ProgressSink, phase: Phase, total: u64) -> Self {
        Self {
            sink,
            phase,
            total,
            counts: Counts::default(),
            last: Cell::new(None),
        }
    }

    /// Starts another phase with the same total. The limit of events applies to all phases
    /// together.
    pub(crate) fn start_phase(&mut self, phase: Phase) {
        self.phase = phase;
        self.counts = Counts::default();
    }

    pub(crate) const fn counts(&self) -> &Counts {
        &self.counts
    }

    /// Does nothing if the last event was less than [`MIN_INTERVAL`] ago.
    pub(crate) fn report_if_due(&self) {
        let last = self.last.get();
        if last.is_none_or(|last| last.elapsed() >= MIN_INTERVAL) {
            self.report();
            self.last.set(Some(Instant::now()));
        }
    }

    /// Reports even if the last event was just before. This is for the end of the phase.
    pub(crate) fn report(&self) {
        self.sink.report(Progress {
            phase: self.phase,
            done: self.counts.done.load(Ordering::Relaxed),
            total: self.total,
            new_bytes: self.counts.new_bytes.load(Ordering::Relaxed),
        });
    }
}
