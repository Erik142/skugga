//! Making names durable, by flushing the directories that hold them (`docs/architecture.md`
//! section 7). Not every file system offers that.

use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use super::flush::{flush, name_path};
use super::{LocalStorage, is_directory, platform};
use crate::storage::ObjectName;

/// The kinds of volume that differ in which errors mean that a directory cannot be flushed there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeKind {
    /// Reached through a network, even if the server is this computer.
    Share,
    LocalNtfs,
    OtherLocal,
}

/// Why a directory was not flushed.
#[derive(Debug)]
pub struct FlushError {
    pub source: io::Error,
    /// Where the directory is. `None` if that is not known, if the directory could not even be
    /// opened, and on other systems than Windows. The error is then a failure, whatever its code.
    pub volume: Option<VolumeKind>,
}

impl FlushError {
    /// Whether the file system does not offer flushing a directory, as opposed to failing at it
    /// (windows-storage BR-02).
    fn is_not_offered(&self) -> bool {
        const INVALID_FUNCTION: i32 = 1;
        const NOT_SUPPORTED: i32 = 50;
        const INVALID_PARAMETER: i32 = 87;
        let Some(code) = self.source.raw_os_error() else {
            return false;
        };
        match self.volume {
            Some(VolumeKind::Share) => {
                [INVALID_FUNCTION, NOT_SUPPORTED, INVALID_PARAMETER].contains(&code)
            }
            Some(VolumeKind::OtherLocal) => [INVALID_FUNCTION, NOT_SUPPORTED].contains(&code),
            Some(VolumeKind::LocalNtfs) | None => false,
        }
    }
}

/// Makes the names in a directory durable. Tests replace it to act like other file systems.
pub trait DirectoryFlush: fmt::Debug + Send + Sync {
    fn flush(&self, directory: &Path) -> Result<(), FlushError>;
}

/// Asks the operating system.
#[derive(Debug, Clone, Copy)]
pub struct SystemFlush;

impl DirectoryFlush for SystemFlush {
    fn flush(&self, directory: &Path) -> Result<(), FlushError> {
        let not_opened = |source| FlushError {
            source,
            volume: None,
        };
        let file = platform::open_directory(directory).map_err(not_opened)?;
        flush(&file).map_err(|source| FlushError {
            source,
            volume: platform::volume_kind(&file),
        })
    }
}

impl LocalStorage {
    /// Flushes the directory that holds the repository directory. Whoever creates a repository may
    /// lack the rights for that, so then its own name is not durable either, which is no failure.
    pub(crate) fn sync_own_name(&self) -> io::Result<()> {
        let parent = match self.root.parent() {
            // The root of a drive or a share has no name.
            None => return Ok(()),
            Some(parent) if parent.as_os_str().is_empty() => Path::new("."),
            Some(parent) => parent,
        };
        match self.flush_directory(parent) {
            Err(error) if error.kind() == ErrorKind::PermissionDenied => {
                self.lacks_durable_names.store(true, Ordering::Relaxed);
                Ok(())
            }
            result => result,
        }
    }

    /// See [`Storage::sync_names`](crate::storage::Storage::sync_names).
    pub(super) fn flush_names(&self, names: &[ObjectName]) -> io::Result<()> {
        let directories = self.directories_above(names);
        // The repository directory itself may be a link.
        let mut inside = directories.iter().filter(|dir| **dir != self.root);
        inside.try_for_each(|dir| is_directory(dir).map(drop))?;
        // A directory sorts before what is in it, so the repository directory comes last.
        let mut directories = directories.iter().rev();
        directories.try_for_each(|dir| self.flush_directory(dir))
    }

    /// The directories that lead to these files, from the repository directory on.
    pub(super) fn directories_above(&self, names: &[ObjectName]) -> BTreeSet<PathBuf> {
        let mut directories = BTreeSet::new();
        for path in names.iter().map(|name| self.path(name)) {
            let above = path.ancestors().skip(1);
            let inside = above.take_while(|dir| dir.starts_with(&self.root));
            directories.extend(inside.map(Path::to_owned));
        }
        directories
    }

    /// Goes on if the file system does not offer this, but remembers it.
    fn flush_directory(&self, directory: &Path) -> io::Result<()> {
        match self.directory_flush.flush(directory) {
            Err(error) if error.is_not_offered() => {
                self.lacks_durable_names.store(true, Ordering::Relaxed);
                Ok(())
            }
            result => name_path(result.map_err(|error| error.source), directory),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use skugga_format::header::ObjectId;

    use super::super::tests::storage;
    use super::*;
    use crate::storage::Storage;

    const ID: ObjectId = ObjectId::from_bytes([0xab; 16]);

    fn is_not_offered(code: i32, volume: Option<VolumeKind>) -> bool {
        let source = io::Error::from_raw_os_error(code);
        FlushError { source, volume }.is_not_offered()
    }

    #[test]
    fn only_some_errors_mean_that_flushing_is_not_offered() {
        use VolumeKind::{LocalNtfs, OtherLocal, Share};
        // The last two are "access denied" and "input/output device error".
        let codes = [1, 50, 87, 5, 1117];
        let cases = [
            (Some(Share), [true, true, true, false, false]),
            (Some(OtherLocal), [true, true, false, false, false]),
            (Some(LocalNtfs), [false; 5]),
            (None, [false; 5]),
        ];
        for (volume, expected) in cases {
            let answers = codes.map(|code| is_not_offered(code, volume));
            assert_eq!(answers, expected, "{volume:?}: {codes:?}");
        }
        // Without a code, it is not known what the system answered.
        let source = ErrorKind::Unsupported.into();
        let volume = Some(Share);
        assert!(!FlushError { source, volume }.is_not_offered());
    }

    type Failure = fn() -> FlushError;

    /// Records what is to be flushed, and then fails if it is told how.
    #[derive(Debug, Clone, Default)]
    struct FakeFlush {
        flushed: Arc<Mutex<Vec<PathBuf>>>,
        error: Option<Failure>,
    }

    impl DirectoryFlush for FakeFlush {
        fn flush(&self, directory: &Path) -> Result<(), FlushError> {
            self.flushed.lock().unwrap().push(directory.to_owned());
            self.error.map_or(Ok(()), |error| Err(error()))
        }
    }

    fn not_opened(kind: ErrorKind) -> FlushError {
        FlushError {
            source: kind.into(),
            volume: None,
        }
    }

    fn share_answers(code: i32) -> FlushError {
        FlushError {
            source: io::Error::from_raw_os_error(code),
            volume: Some(VolumeKind::Share),
        }
    }

    #[test]
    fn directories_are_flushed_from_the_inner_to_the_outer_one() {
        let (dir, storage) = storage();
        let flush = FakeFlush::default();
        let storage = storage.with_directory_flush(Box::new(flush.clone()));

        storage
            .sync_names(&[ObjectName::Pack(ID), ObjectName::Index(ID)])
            .unwrap();

        let expected = ["packs/ab", "packs", "index", ""].map(|path| dir.path().join(path));
        assert_eq!(*flush.flushed.lock().unwrap(), expected);
        assert!(!storage.lacks_durable_names());
    }

    /// Whoever creates a repository may not have the rights to flush the directory that holds it.
    #[test]
    fn own_name_need_not_be_durable_if_access_is_denied() {
        let cases: [(&str, Option<Failure>, bool, bool); 5] = [
            ("flushed", None, true, false),
            (
                "denied",
                Some(|| not_opened(ErrorKind::PermissionDenied)),
                true,
                true,
            ),
            ("not offered", Some(|| share_answers(50)), true, true),
            ("failed", Some(|| share_answers(1117)), false, false),
            (
                "missing",
                Some(|| not_opened(ErrorKind::NotFound)),
                false,
                false,
            ),
        ];
        for (case, error, succeeds, is_lacking) in cases {
            let (dir, storage) = storage();
            let flush = FakeFlush {
                error,
                ..FakeFlush::default()
            };
            let storage = storage.with_directory_flush(Box::new(flush.clone()));

            let result = storage.sync_own_name();

            assert_eq!(result.is_ok(), succeeds, "{case}: {result:?}");
            assert_eq!(storage.lacks_durable_names(), is_lacking, "{case}");
            let parent = dir.path().parent().unwrap();
            assert_eq!(*flush.flushed.lock().unwrap(), [parent]);
        }
    }

    #[test]
    fn only_a_repository_with_a_name_has_one_to_make_durable() {
        let root = Path::new(if cfg!(windows) { "C:\\" } else { "/" });
        for (path, expected) in [(root, &[][..]), (Path::new("repo"), &[Path::new(".")])] {
            let flush = FakeFlush::default();
            let storage = LocalStorage::new(path).with_directory_flush(Box::new(flush.clone()));
            storage.sync_own_name().unwrap();
            assert_eq!(*flush.flushed.lock().unwrap(), expected, "{path:?}");
        }
    }

    /// Rights to the repository directory itself are needed for everything else too.
    #[test]
    fn denied_access_inside_the_repository_is_a_failure() {
        let (_dir, storage) = storage();
        let flush = FakeFlush {
            error: Some(|| not_opened(ErrorKind::PermissionDenied)),
            ..FakeFlush::default()
        };
        let storage = storage.with_directory_flush(Box::new(flush));
        let error = storage.sync_names(&[ObjectName::Config]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert!(!storage.lacks_durable_names());
    }
}
