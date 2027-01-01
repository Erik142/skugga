//! A clock that a test controls.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use skugga_engine::disk::Clock;
use skugga_repo::cancel::CancelToken;

/// A time that passes only when somebody sleeps, when a test says so, and while a step hangs.
#[derive(Clone)]
pub struct FakeClock {
    start: Instant,
    passed: Arc<Mutex<Duration>>,
    /// Each look at the clock then takes a second.
    is_hanging: Arc<AtomicBool>,
    /// Cancelled once so much time has passed.
    pub cancel_at: Option<(Duration, CancelToken)>,
}

impl FakeClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            passed: Arc::default(),
            is_hanging: Arc::default(),
            cancel_at: None,
        }
    }

    pub fn passed(&self) -> Duration {
        *self.passed.lock().unwrap()
    }

    pub fn advance(&self, duration: Duration) {
        let mut passed = self.passed.lock().unwrap();
        *passed += duration;
        if let Some((time, cancel)) = &self.cancel_at
            && *passed >= *time
        {
            cancel.cancel();
        }
    }

    /// Returns when the test ends it.
    pub fn hang(&self) {
        self.is_hanging.store(true, Ordering::SeqCst);
        while self.is_hanging.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn end_hanging(&self) {
        self.is_hanging.store(false, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        if self.is_hanging.load(Ordering::SeqCst) {
            self.advance(Duration::from_millis(500));
        }
        self.start + self.passed()
    }

    fn sleep(&self, duration: Duration) {
        self.advance(duration);
    }
}
