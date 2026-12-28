//! When a fault happens, counted in operations.

use std::fmt;
use std::io;

use super::{Faults, Op};

/// Something that a test does in the middle of a run.
pub(super) struct Action(Box<dyn FnOnce() + Send>);

impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Action")
    }
}

impl Faults {
    /// Lets the first `operations` operations of this storage through and fails all later
    /// ones, without effect on the files. This is a crash, or a storage that disappeared.
    pub fn stop_after(&self, operations: usize) {
        self.state().stop_after = Some(operations);
    }

    /// Ends the effect of [`Faults::stop_after`].
    pub fn recover(&self) {
        self.state().stop_after = None;
    }

    /// Calls `action` when `operations` operations were let through, right before the next one.
    pub fn call_after(&self, operations: usize, action: impl FnOnce() + Send + 'static) {
        let action = (operations, Action(Box::new(action)));
        self.state().actions.push(action);
    }

    /// Logs an operation, or fails it if the storage has stopped.
    pub(super) fn begin(&self, op: Op) -> io::Result<()> {
        // They can use this storage, so it must not be locked.
        self.due_actions().into_iter().for_each(|it| (it.0)());
        let mut state = self.state();
        if state.stop_after.is_some_and(|n| state.log.len() >= n) {
            return Err(io::Error::other("injected fault: storage stopped"));
        }
        state.log.push(op);
        Ok(())
    }

    fn due_actions(&self) -> Vec<Action> {
        let mut state = self.state();
        let done = state.log.len();
        let due = state.actions.extract_if(.., |(after, _)| *after == done);
        due.map(|(_, action)| action).collect()
    }
}
