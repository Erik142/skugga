//! Things of which each is used by one thread at a time, such as the handles of a disk.

use std::ops::Deref;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

pub(crate) struct Pool<T> {
    free: Mutex<Vec<T>>,
    returned: Condvar,
    size: usize,
    most_lent: Arc<AtomicUsize>,
}

const NOT_POISONED: &str = "no thread panics while it holds the lock";

impl<T> Pool<T> {
    /// `items` must not be empty. `most_lent` is raised to the number of those that are lent at
    /// once.
    pub(crate) fn new(items: Vec<T>, most_lent: Arc<AtomicUsize>) -> Self {
        Self {
            size: items.len(),
            free: Mutex::new(items),
            returned: Condvar::new(),
            most_lent,
        }
    }

    /// Waits until one is free.
    pub(crate) fn lend(&self) -> Lent<'_, T> {
        let free = self
            .returned
            .wait_while(self.lock(), |free| free.is_empty());
        let mut free = free.expect(NOT_POISONED);
        let item = free.pop();
        let lent = self.size - free.len();
        self.most_lent.fetch_max(lent, Ordering::Relaxed);
        Lent { pool: self, item }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<T>> {
        self.free.lock().expect(NOT_POISONED)
    }
}

/// Goes back to the pool when it is dropped.
pub(crate) struct Lent<'a, T> {
    pool: &'a Pool<T>,
    /// There until the drop.
    item: Option<T>,
}

impl<T> Deref for Lent<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.item.as_ref().expect("it is there until the drop")
    }
}

impl<T> Drop for Lent<'_, T> {
    fn drop(&mut self) {
        self.pool.lock().extend(self.item.take());
        self.pool.returned.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::thread;
    use std::time::Duration;

    use super::*;

    #[test]
    fn all_are_lent_at_once_and_the_next_borrower_waits() {
        let most_lent = Arc::<AtomicUsize>::default();
        let pool = Pool::new(vec![0, 1, 2, 3], Arc::clone(&most_lent));
        drop(pool.lend());
        assert_eq!(most_lent.load(Ordering::Relaxed), 1);

        let mut lent: Vec<_> = (0..4).map(|_| pool.lend()).collect();
        let mut items: Vec<_> = lent.iter().map(|it| **it).collect();
        items.sort_unstable();
        assert_eq!(items, [0, 1, 2, 3]);
        thread::scope(|scope| {
            let (sender, receiver) = mpsc::channel();
            let pool = &pool;
            scope.spawn(move || sender.send(*pool.lend()).unwrap());
            let early = receiver.recv_timeout(Duration::from_millis(50));
            assert_eq!(early, Err(RecvTimeoutError::Timeout));
            let returned = lent.pop().map(|it| *it).unwrap();
            let next = receiver.recv_timeout(Duration::from_secs(60));
            assert_eq!(next, Ok(returned));
        });
        assert_eq!(most_lent.load(Ordering::Relaxed), 4);
    }
}
