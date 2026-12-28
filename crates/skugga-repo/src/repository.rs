//! Creating and opening a repository.

pub(crate) mod files;

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use skugga_format::config::{ChunkSize, Config, DEFAULT_PACK_SIZE, MAX_CONFIG_LEN};
use skugga_format::header::ObjectId;

use crate::error::{Error, StorageOp};
use crate::storage::{LocalStorage, LockMode, LockName, ObjectName, Storage};

/// Settings fixed when a repository is created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreateOptions {
    /// Bytes per chunk: a power of two from 64 KiB to 4 MiB.
    pub chunk_size: u32,
    /// A pack file is closed once it reaches this many bytes, or earlier if it has many small
    /// blobs; at most 1 GiB.
    pub target_pack_size: u32,
    /// On Unix, gives nobody but the owner access: directories are created with mode 0700 and
    /// files with 0600. If false, the umask decides. Later sessions follow the mode of
    /// `repo.cfg`. Has no effect on Windows, or if the caller supplies the storage.
    pub owner_only: bool,
}

impl Default for CreateOptions {
    fn default() -> Self {
        Self {
            chunk_size: ChunkSize::DEFAULT.bytes(),
            target_pack_size: DEFAULT_PACK_SIZE,
            owner_only: true,
        }
    }
}

/// An open repository.
#[derive(Debug)]
pub struct Repository {
    storage: Box<dyn Storage>,
    config: Config,
    /// `None` if the caller supplied the storage.
    directory: Option<PathBuf>,
}

impl Repository {
    /// Creates a repository in an empty directory, which is created if absent.
    ///
    /// If several callers create one in the same directory at once, one succeeds and the others
    /// get [`Error::NotEmpty`] or [`Error::Locked`].
    pub fn create(path: &Path, options: &CreateOptions) -> Result<Self, Error> {
        // The options are checked before the directory is touched.
        let config = new_config(options)?;
        let storage = LocalStorage::new_empty(path, options.owner_only)?;
        // The directory may be new, so its own name has to become durable too. Before anything
        // is written, so that a failure leaves nothing behind.
        storage
            .sync_own_name()
            .map_err(|source| Error::storage(StorageOp::Flush, source))?;
        let repository = Self::publish_config(Box::new(storage), config)?;
        Ok(repository.in_directory(path))
    }

    /// Creates a repository in storage that the caller knows to be empty.
    pub fn create_in(storage: Box<dyn Storage>, options: &CreateOptions) -> Result<Self, Error> {
        Self::publish_config(storage, new_config(options)?)
    }

    fn publish_config(storage: Box<dyn Storage>, config: Config) -> Result<Self, Error> {
        // Without the lock, two creators could both find the directory empty, and the second
        // would replace the configuration of the first.
        let lock = storage
            .lock(LockName::Writer, LockMode::Exclusive)
            .map_err(|source| Error::storage(StorageOp::Lock, source))?
            .ok_or(Error::Locked)?;
        ensure_no_config(storage.as_ref())?;

        let id = config.repository_id();
        files::publish_file(storage.as_ref(), &id, &ObjectName::Config, &config.encode())?;
        files::sync_published(storage.as_ref(), &ObjectName::Config)?;
        files::sync_names(storage.as_ref(), &[ObjectName::Config])?;
        drop(lock);
        Ok(Self {
            storage,
            config,
            directory: None,
        })
    }

    /// Opens the repository in a directory.
    pub fn open(path: &Path) -> Result<Self, Error> {
        let repository = Self::open_in(Box::new(LocalStorage::new(path)))?;
        Ok(repository.in_directory(path))
    }

    /// Opens the repository in the given storage.
    pub fn open_in(storage: Box<dyn Storage>) -> Result<Self, Error> {
        let config = parse_config(&read_config(storage.as_ref())?)?;
        Ok(Self {
            storage,
            config,
            directory: None,
        })
    }

    fn in_directory(mut self, path: &Path) -> Self {
        self.directory = Some(path.to_owned());
        self
    }

    /// The directory that holds the repository, unless the caller supplied its storage.
    pub fn directory(&self) -> Option<&Path> {
        self.directory.as_deref()
    }

    pub const fn id(&self) -> ObjectId {
        self.config.repository_id()
    }

    /// Bytes per chunk.
    pub const fn chunk_size(&self) -> u32 {
        self.config.chunk_size().bytes()
    }

    /// Whether something that was done through this value can be undone by a power cut, because
    /// the storage does not offer to flush directories, or the one that holds a new repository
    /// may not be flushed. The user should be told once.
    pub fn lacks_durable_names(&self) -> bool {
        self.storage.lacks_durable_names()
    }

    /// Checks that the storage still holds this repository.
    ///
    /// A share that is unmounted can leave an empty directory at its path. Without this check
    /// it would look like a repository without backups, and new ones would go to the local disk.
    pub(crate) fn expect_present(&self) -> Result<(), Error> {
        let gone = |source| Error::storage(StorageOp::OpenRead, source);
        let file = read_config(self.storage()).map_err(|error| match error {
            Error::NotARepository => gone(ErrorKind::NotFound.into()),
            error => error,
        })?;
        let config = parse_config(&file)?;
        if config.repository_id() != self.id() {
            let detail = "another repository is in its place";
            return Err(gone(io::Error::new(ErrorKind::NotFound, detail)));
        }
        Ok(())
    }

    pub(crate) const fn config(&self) -> &Config {
        &self.config
    }

    pub(crate) fn storage(&self) -> &dyn Storage {
        self.storage.as_ref()
    }
}

fn new_config(options: &CreateOptions) -> Result<Config, Error> {
    let invalid = |error| Error::format(ObjectName::Config, error);
    let chunk_size = ChunkSize::new(options.chunk_size).map_err(invalid)?;
    // A clock before 1970 is recorded as 1970; the time is informational.
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    Config::new(random_id()?, chunk_size, created, options.target_pack_size).map_err(invalid)
}

/// Refuses storage in which another creator has finished since it was found to be empty.
fn ensure_no_config(storage: &dyn Storage) -> Result<(), Error> {
    match storage.len(&ObjectName::Config) {
        Ok(_) => Err(Error::NotEmpty),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::storage(StorageOp::Len, source)),
    }
}

/// A new identity for a repository or one of its files.
pub(crate) fn random_id() -> Result<ObjectId, Error> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| Error::RandomSource {
        source: error.into(),
    })?;
    Ok(ObjectId::from_bytes(bytes))
}

fn parse_config(file: &[u8]) -> Result<Config, Error> {
    Config::parse(file).map_err(|error| Error::format(ObjectName::Config, error))
}

fn read_config(storage: &dyn Storage) -> Result<Vec<u8>, Error> {
    files::read_file(storage, &ObjectName::Config, MAX_CONFIG_LEN).map_err(|error| match error {
        Error::Missing { .. } => Error::NotARepository,
        // The path leads to a file.
        Error::Storage {
            op: StorageOp::OpenRead,
            source,
        } if source.kind() == ErrorKind::NotADirectory => Error::NotARepository,
        error => error,
    })
}
