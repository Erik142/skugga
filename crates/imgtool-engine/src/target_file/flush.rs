//! The only flush of a target, so that the tests see each one.

use std::fs::File;
use std::io;

/// What is flushed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Flushed {
    Target,
    Directory,
}

pub(super) fn flush(file: &File, what: Flushed) -> io::Result<()> {
    #[cfg(test)]
    log::record(what)?;
    #[cfg(not(test))]
    let _ = what;
    imgtool_os::flush(file)
}

/// The flushes of this thread, and a fault to inject into one of them.
#[cfg(test)]
pub(super) mod log {
    use std::cell::{Cell, RefCell};
    use std::io;

    use super::Flushed;

    thread_local! {
        pub(crate) static FLUSHES: RefCell<Vec<Flushed>> = const { RefCell::new(Vec::new()) };
        /// Flushes of this fail, as on a file system that does not support them.
        pub(crate) static UNSUPPORTED: Cell<Option<Flushed>> = const { Cell::new(None) };
    }

    pub(super) fn record(what: Flushed) -> io::Result<()> {
        if UNSUPPORTED.get() == Some(what) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        FLUSHES.with_borrow_mut(|it| it.push(what));
        Ok(())
    }
}
