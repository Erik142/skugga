//! Every flush of the repository goes through here, so that tests can see that it happens. Also
//! the text of errors, which would otherwise not say which file they are about.

use std::fs::File;
use std::io;
use std::path::Path;

/// Flushes a file or a directory to stable storage.
pub(super) fn flush(file: &File) -> io::Result<()> {
    #[cfg(test)]
    log::record(file);
    skugga_os::flush(file)
}

/// Adds the path to the message of an error. Its kind stays.
pub(super) fn name_path<T>(result: io::Result<T>, path: &Path) -> io::Result<T> {
    result.map_err(|error| {
        let message = format!("{}: {error}", path.display());
        io::Error::new(error.kind(), message)
    })
}

/// What the current thread has flushed, told apart by inode number or file id.
#[cfg(test)]
pub(super) mod log {
    use std::cell::RefCell;
    use std::fs::File;
    use std::path::Path;

    #[cfg(unix)]
    type Identity = u64;
    #[cfg(windows)]
    type Identity = skugga_os::FileId;

    thread_local!(static FLUSHED: RefCell<Vec<Identity>> = const { RefCell::new(Vec::new()) });

    pub(super) fn record(file: &File) {
        // What has no identity is not found by [`contains`], which fails the test.
        if let Ok(identity) = identity(file) {
            FLUSHED.with_borrow_mut(|flushed| flushed.push(identity));
        }
    }

    /// Whether `path` was flushed since the last call of [`clear`].
    pub(in super::super) fn contains(path: &Path) -> bool {
        #[cfg(unix)]
        let file = File::open(path);
        // Opens directories too.
        #[cfg(windows)]
        let file = super::super::platform::open_directory(path);
        let identity = identity(&file.unwrap()).unwrap();
        FLUSHED.with_borrow(|flushed| flushed.contains(&identity))
    }

    pub(in super::super) fn clear() {
        FLUSHED.with_borrow_mut(Vec::clear);
    }

    fn identity(file: &File) -> std::io::Result<Identity> {
        #[cfg(unix)]
        return Ok(std::os::unix::fs::MetadataExt::ino(&file.metadata()?));
        #[cfg(windows)]
        skugga_os::file_id(file)
    }
}
