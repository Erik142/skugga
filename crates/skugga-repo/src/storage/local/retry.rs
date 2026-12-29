//! Waiting out programs that block a rename, a deletion or the flush of a published file, such as a
//! virus scanner that opened a new file (windows-storage FR-01, FR-02, BR-01).

use std::fmt;
use std::io;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// How long one rename, flush or deletion is repeated.
const PER_FILE: Duration = Duration::from_secs(10);
/// How long all repetitions of deletions take together in one operation.
const PER_OPERATION: Duration = Duration::from_secs(60);
const PAUSE: Duration = Duration::from_millis(100);
/// "Access denied", "sharing violation" and "lock violation". Elsewhere nothing is blocked.
const BLOCKING: &[i32] = if cfg!(windows) { &[5, 32, 33] } else { &[] };

/// Time as the retries see it, so that tests need not wait.
trait Clock: fmt::Debug + Send + Sync {
    /// The time since some fixed moment.
    fn now(&self) -> Duration;

    fn pause(&self, pause: Duration);
}

#[derive(Debug)]
struct SystemClock(Instant);

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }

    fn pause(&self, pause: Duration) {
        thread::sleep(pause);
    }
}

#[derive(Debug)]
pub(super) struct Retry {
    clock: Box<dyn Clock>,
    /// The error codes that mean "blocked by another program".
    blocking: &'static [i32],
    /// What the current operation has left for repeating deletions.
    left: Mutex<Duration>,
}

impl Default for Retry {
    fn default() -> Self {
        Self::new(Box::new(SystemClock(Instant::now())), BLOCKING)
    }
}

impl Retry {
    fn new(clock: Box<dyn Clock>, blocking: &'static [i32]) -> Self {
        Self {
            clock,
            blocking,
            left: Mutex::new(PER_OPERATION),
        }
    }

    /// Gives the next operation the full time for its deletions.
    pub(super) fn start_operation(&self) {
        *self.left() = PER_OPERATION;
    }

    /// Repeats a blocked step of publishing, which is the rename or the flush after it, for up to
    /// 10 s.
    pub(super) fn publish(&self, step: impl FnMut() -> io::Result<()>) -> io::Result<()> {
        self.repeat(PER_FILE, step).0
    }

    /// Repeats a blocked deletion for up to 10 s, but not longer than what the operation has
    /// left. After that, each blocked deletion gets one attempt.
    pub(super) fn delete(&self, remove: impl FnMut() -> io::Result<()>) -> io::Result<()> {
        let limit = PER_FILE.min(*self.left());
        let (result, waited) = self.repeat(limit, remove);
        let mut left = self.left();
        *left = left.saturating_sub(waited);
        result
    }

    fn left(&self) -> MutexGuard<'_, Duration> {
        // A duration is never left half written.
        self.left.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Also returns how long it repeated, which is nothing if the first attempt was not blocked.
    fn repeat(
        &self,
        limit: Duration,
        mut attempt: impl FnMut() -> io::Result<()>,
    ) -> (io::Result<()>, Duration) {
        let mut result = attempt();
        if !self.is_blocked(&result) {
            return (result, Duration::ZERO);
        }
        let start = self.clock.now();
        let mut waited = Duration::ZERO;
        while self.is_blocked(&result) && waited < limit {
            self.clock.pause(PAUSE.min(limit - waited));
            result = attempt();
            waited = self.clock.now().saturating_sub(start);
        }
        if self.is_blocked(&result) {
            result = result.map_err(|error| held_elsewhere(&error));
        }
        (result, waited)
    }

    fn is_blocked(&self, result: &io::Result<()>) -> bool {
        let code = result.as_ref().err().and_then(io::Error::raw_os_error);
        code.is_some_and(|code| self.blocking.contains(&code))
    }
}

/// The answer of the system stays in the message, because "access denied" can also mean a missing
/// permission.
fn held_elsewhere(error: &io::Error) -> io::Error {
    let message = format!("another program has it open: {error}");
    io::Error::new(error.kind(), message)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    const BLOCKED: &[i32] = &[5, 32, 33];

    /// Moves only when it is paused.
    #[derive(Debug, Clone, Default)]
    struct FakeClock(Arc<Mutex<(Duration, usize)>>);

    impl FakeClock {
        fn elapsed(&self) -> Duration {
            self.0.lock().unwrap().0
        }

        fn pauses(&self) -> usize {
            self.0.lock().unwrap().1
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Duration {
            self.elapsed()
        }

        fn pause(&self, pause: Duration) {
            let mut state = self.0.lock().unwrap();
            state.0 += pause;
            state.1 += 1;
        }
    }

    fn retry(blocking: &'static [i32]) -> (Retry, FakeClock) {
        let clock = FakeClock::default();
        (Retry::new(Box::new(clock.clone()), blocking), clock)
    }

    /// An attempt that fails `failures` times with this code, and counts the attempts.
    fn failing(code: i32, failures: usize, attempts: &mut usize) -> impl FnMut() -> io::Result<()> {
        move || {
            *attempts += 1;
            match *attempts <= failures {
                true => Err(io::Error::from_raw_os_error(code)),
                false => Ok(()),
            }
        }
    }

    fn seconds(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    #[test]
    fn only_blocked_calls_are_repeated() {
        let cases = [
            ("no block", BLOCKED, 0, 0, 1),
            ("missing", BLOCKED, 2, 1, 1),
            ("full", BLOCKED, 112, 1, 1),
            ("access denied", BLOCKED, 5, 1, 2),
            ("sharing violation", BLOCKED, 32, 1, 2),
            ("lock violation", BLOCKED, 33, 1, 2),
            ("other system", &[], 32, 1, 1),
        ];
        let cases = cases.into_iter();
        let cases = cases.flat_map(|case| [false, true].map(|is_deletion| (case, is_deletion)));
        for ((case, blocking, code, failures, expected), is_deletion) in cases {
            let (retry, clock) = retry(blocking);
            let mut attempts = 0;
            let attempt = failing(code, failures, &mut attempts);

            let result = match is_deletion {
                true => retry.delete(attempt),
                false => retry.publish(attempt),
            };

            assert_eq!(result.is_ok(), expected > failures, "{case}: {result:?}");
            assert_eq!(attempts, expected, "{case}");
            assert_eq!(clock.pauses(), expected - 1, "{case}");
        }
    }

    #[test]
    fn only_windows_has_blocking_programs() {
        let expected: &[i32] = if cfg!(windows) { BLOCKED } else { &[] };
        assert_eq!(Retry::default().blocking, expected);
    }

    #[test]
    fn blocked_file_is_given_up_after_ten_seconds() {
        let (retry, clock) = retry(BLOCKED);
        let mut attempts = 0;

        let error = retry.publish(failing(32, usize::MAX, &mut attempts));

        let error = error.unwrap_err();
        let expected = io::Error::from_raw_os_error(32);
        assert_eq!(error.kind(), expected.kind());
        assert_eq!(
            error.to_string(),
            format!("another program has it open: {expected}")
        );
        assert_eq!(clock.elapsed(), seconds(10));
    }

    #[test]
    fn deletions_share_one_minute_per_operation() {
        let (retry, clock) = retry(BLOCKED);
        let delete = || {
            let (before, mut attempts) = (clock.elapsed(), 0);
            let result = retry.delete(failing(32, usize::MAX, &mut attempts));
            let message = result.unwrap_err().to_string();
            assert!(message.starts_with("another program"), "{message}");
            (clock.elapsed() - before, attempts)
        };
        for round in 0..2 {
            let waits: Vec<_> = (0..6).map(|_| delete().0).collect();
            assert_eq!(waits, [seconds(10); 6], "{round}");
            assert_eq!(delete(), (Duration::ZERO, 1), "{round}");
            assert_eq!(delete(), (Duration::ZERO, 1), "{round}");
            // Publishing has its own limit only.
            let before = clock.elapsed();
            let mut attempts = 0;
            assert!(retry.publish(failing(32, 3, &mut attempts)).is_ok());
            assert!(clock.elapsed() > before, "{round}");
            retry.start_operation();
        }
    }

    /// The calls of the storage are the ones that are repeated. A directory in which no file can
    /// be renamed or deleted stands for the other program.
    #[test]
    fn storage_waits_for_renames_and_deletions() {
        use skugga_format::header::ObjectId;

        use super::super::tests::denied::Denied;
        use super::super::tests::storage;
        use crate::storage::{ObjectName, Storage};

        /// `ERROR_SHARING_VIOLATION` and `EACCES`.
        const DENIED: &[i32] = if cfg!(windows) { &[32] } else { &[13] };
        const ID: ObjectId = ObjectId::from_bytes([1; 16]);

        let (dir, mut storage) = storage();
        let (retry, clock) = retry(DENIED);
        storage.retry = retry;
        drop(storage.create_tmp(&ID).unwrap());
        let tmp = dir.path().join("tmp");
        let denied = Denied::deleting(&tmp);

        let published = storage.publish(&ID, &ObjectName::Manifest(ID));
        let removed = storage.remove(&ObjectName::Tmp(ID));
        drop(denied);

        for (result, file) in [(published, ".man"), (removed, "tmp")] {
            let message = result.unwrap_err().to_string();
            assert!(message.contains(file), "{message}");
            assert!(message.contains("another program has it open"), "{message}");
        }
        assert_eq!(clock.elapsed(), seconds(20));
    }

    /// An absent file stands for one that cannot be opened.
    #[test]
    fn storage_waits_for_the_flush_of_a_published_file() {
        use super::super::tests::storage;
        use crate::storage::{ObjectName, Storage};

        /// `ENOENT` and `ERROR_FILE_NOT_FOUND`.
        const ABSENT: &[i32] = &[2];

        let (_dir, mut storage) = storage();
        let (retry, clock) = retry(ABSENT);
        storage.retry = retry;

        let name = ObjectName::Config;
        let message = storage.sync_published(&name).unwrap_err().to_string();

        assert_eq!(clock.elapsed(), seconds(10));
        assert!(message.contains("repo.cfg: another program"), "{message}");
    }
}
