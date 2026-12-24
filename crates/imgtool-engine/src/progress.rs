//! Progress of long operations.

/// Receives progress. It must not block.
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
    /// Reaches `total` at the end of the phase.
    pub done: u64,
    pub total: u64,
    /// Bytes that were not stored before, uncompressed.
    pub new_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Reading the source and storing what is new.
    Store,
}
