//! The thread of a session. Nothing can stop a call that blocks, so whoever asks for a step waits
//! only for a limited time (vss-backup FR-11).

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::{Clock, HResult, SnapshotSession};

/// How long a step may take, and the release.
pub(super) const STEP_LIMIT: Duration = Duration::from_secs(120);

/// How long to wait for the release after a step took too long. The provider may have the same
/// limit, and be about to return.
const GRACE: Duration = Duration::from_secs(3);

/// How often to look at the clock, which need not be the one of the system.
const POLL: Duration = Duration::from_millis(10);

type Step = Box<dyn FnOnce(&mut dyn SnapshotSession) + Send>;

/// A session in its own thread. When this is dropped, the session was released, unless it blocks.
/// It is then released as soon as it returns.
pub(super) struct Worker<'a> {
    clock: &'a dyn Clock,
    /// The thread releases the session and ends when this is gone.
    steps: Option<Sender<Step>>,
    thread: JoinHandle<()>,
    is_stuck: bool,
}

impl<'a> Worker<'a> {
    pub(super) fn start(mut session: Box<dyn SnapshotSession>, clock: &'a dyn Clock) -> Self {
        let (steps, requests) = mpsc::channel::<Step>();
        let run = move |step: Step| step(&mut *session);
        let thread = thread::spawn(move || requests.into_iter().for_each(run));
        Self {
            clock,
            steps: Some(steps),
            thread,
            is_stuck: false,
        }
    }

    /// After [`HResult::TIMED_OUT`], no other step may follow.
    pub(super) fn run<T: Send + 'static>(
        &mut self,
        step: impl FnOnce(&mut dyn SnapshotSession) -> Result<T, HResult> + Send + 'static,
    ) -> Result<T, HResult> {
        let (sender, answer) = mpsc::channel();
        if let Some(steps) = &self.steps {
            // Each fails only if the other side is gone. What was opened too late is dropped here,
            // before the session.
            let step = move |session: &mut dyn SnapshotSession| drop(sender.send(step(session)));
            drop(steps.send(Box::new(step)));
        }
        self.wait_for(&answer)
    }

    fn wait_for<T>(&mut self, answer: &Receiver<Result<T, HResult>>) -> Result<T, HResult> {
        let started = self.clock.now();
        while self.clock.now().duration_since(started) < STEP_LIMIT {
            match answer.recv_timeout(POLL) {
                Ok(answer) => return answer,
                // The step panicked.
                Err(RecvTimeoutError::Disconnected) => return Err(HResult::UNEXPECTED),
                Err(RecvTimeoutError::Timeout) => continue,
            }
        }
        self.is_stuck = true;
        Err(HResult::TIMED_OUT)
    }
}

impl Drop for Worker<'_> {
    fn drop(&mut self) {
        self.steps = None;
        let limit = if self.is_stuck { GRACE } else { STEP_LIMIT };
        let started = self.clock.now();
        while !self.thread.is_finished() && self.clock.now().duration_since(started) < limit {
            thread::sleep(POLL);
        }
    }
}
