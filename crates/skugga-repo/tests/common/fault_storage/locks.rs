//! Locks that a server gives up while their holder goes on.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::SystemTime;

use skugga_repo::storage::{LockHandle, LockName};

use super::{Faults, Op};

/// `None` once others can take the lock.
type Handle = Mutex<Option<Box<dyn LockHandle>>>;

/// What a test did to the locks of a storage.
#[derive(Debug, Default)]
pub(super) struct Locks {
    taken: Vec<(LockName, Weak<Handle>)>,
    lost: Vec<LockName>,
}

impl Faults {
    /// From now on, every request through the handle of the writer lock fails.
    pub fn fail_confirm(&self) {
        self.lose_lock(LockName::Writer);
    }

    /// From now on, every request through a handle of this lock fails. Others get the lock only
    /// once the handle is dropped, as on a share of the same computer.
    pub fn lose_lock(&self, name: LockName) {
        self.state().locks.lost.push(name);
    }

    /// Like [`lose_lock`](Self::lose_lock), but others get the lock at once, as on a server that
    /// closed the session.
    pub fn release_lock(&self, name: LockName) {
        self.lose_lock(name);
        let taken = std::mem::take(&mut self.state().locks.taken);
        let of_name = taken.iter().filter(|(taken, _)| *taken == name);
        for handle in of_name.filter_map(|(_, handle)| handle.upgrade()) {
            drop(handle.lock().unwrap().take());
        }
    }
}

pub(super) struct FaultLock {
    handle: Arc<Handle>,
    name: LockName,
    faults: Faults,
}

impl FaultLock {
    pub(super) fn new(inner: Box<dyn LockHandle>, name: LockName, faults: Faults) -> Self {
        let handle = Arc::new(Mutex::new(Some(inner)));
        let taken = (name, Arc::downgrade(&handle));
        faults.state().locks.taken.push(taken);
        Self {
            handle,
            name,
            faults,
        }
    }

    /// Calls `request` with the real handle, unless the lock is lost.
    fn request<T>(
        &self,
        op: Op,
        request: impl FnOnce(&mut dyn LockHandle) -> io::Result<T>,
    ) -> io::Result<T> {
        self.faults.begin(op)?;
        let is_lost = self.faults.state().locks.lost.contains(&self.name);
        let mut handle: MutexGuard<'_, _> = self.handle.lock().unwrap();
        match handle.as_mut() {
            Some(handle) if !is_lost => request(handle.as_mut()),
            _ => Err(io::Error::other("injected fault: lock lost")),
        }
    }
}

impl LockHandle for FaultLock {
    fn confirm(&mut self) -> io::Result<()> {
        self.request(Op::Confirm, |handle| handle.confirm())
    }

    fn check(&self) -> io::Result<()> {
        self.request(Op::Confirm, |handle| handle.check())
    }

    fn modified(&self) -> io::Result<SystemTime> {
        let modified = self.request(Op::LockModified, |handle| handle.modified())?;
        Ok(self.faults.by_storage_clock(modified))
    }
}
