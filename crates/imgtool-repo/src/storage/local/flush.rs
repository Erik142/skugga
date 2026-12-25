//! Every flush of the repository goes through here, so that tests can see that it happens. Also
//! the text of errors, which would otherwise not say which file they are about.

use std::fs::File;
use std::io;
use std::path::Path;

/// Flushes a file or a directory to stable storage.
pub(super) fn flush(file: &File) -> io::Result<()> {
    #[cfg(all(test, unix))]
    log::record(file);
    imgtool_os::flush(file)
}

/// Adds the path to the message of an error. Its kind stays.
pub(super) fn name_path<T>(result: io::Result<T>, path: &Path) -> io::Result<T> {
    result.map_err(|error| {
        let message = format!("{}: {error}", path.display());
        io::Error::new(error.kind(), message)
    })
}

/// What the current thread has flushed, told apart by inode number.
#[cfg(all(test, unix))]
pub(super) mod log {
    use std::cell::RefCell;
    use std::fs::{self, File};
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    thread_local!(static FLUSHED: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) });

    pub(super) fn record(file: &File) {
        let inode = file.metadata().map_or(0, |it| it.ino());
        FLUSHED.with_borrow_mut(|flushed| flushed.push(inode));
    }

    /// Whether `path` was flushed since the last call of [`clear`].
    pub(in super::super) fn contains(path: &Path) -> bool {
        let inode = fs::metadata(path).unwrap().ino();
        FLUSHED.with_borrow(|flushed| flushed.contains(&inode))
    }

    pub(in super::super) fn clear() {
        FLUSHED.with_borrow_mut(Vec::clear);
    }
}
