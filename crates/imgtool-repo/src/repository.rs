//! Creating and opening a repository.

use std::io::ErrorKind;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use imgtool_format::config::{ChunkSize, Config, DEFAULT_PACK_SIZE, MAX_CONFIG_LEN};
use imgtool_format::header::ObjectId;

use crate::error::{Error, StorageOp};
use crate::storage::{LocalStorage, LockMode, LockName, ObjectName, Storage};

/// Settings fixed when a repository is created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreateOptions {
    /// Bytes per chunk: a power of two from 64 KiB to 4 MiB.
    pub chunk_size: u32,
    /// A pack file is closed once it reaches this many bytes; at most 1 GiB.
    pub target_pack_size: u32,
}

impl Default for CreateOptions {
    fn default() -> Self {
        Self {
            chunk_size: ChunkSize::DEFAULT.bytes(),
            target_pack_size: DEFAULT_PACK_SIZE,
        }
    }
}

/// An open repository.
#[derive(Debug)]
pub struct Repository {
    #[expect(dead_code, reason = "the first users are sessions and readers (T-06)")]
    storage: Box<dyn Storage>,
    config: Config,
}

impl Repository {
    /// Creates a repository in an empty directory, which is created if absent.
    ///
    /// If several callers create one in the same directory at once, one succeeds and the others
    /// get [`Error::NotEmpty`] or [`Error::Locked`].
    pub fn create(path: &Path, options: &CreateOptions) -> Result<Self, Error> {
        // The options are checked before the directory is touched.
        let config = new_config(options)?;
        let storage = LocalStorage::new_empty(path)?;
        Self::publish_config(Box::new(storage), config)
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
        let mut tmp = storage
            .create_tmp(&id)
            .map_err(|source| Error::storage(StorageOp::CreateTmp, source))?;
        tmp.write_all(&config.encode())
            .map_err(|source| Error::storage(StorageOp::Write, source))?;
        tmp.sync()
            .map_err(|source| Error::storage(StorageOp::Flush, source))?;
        drop(tmp);
        storage
            .publish(&id, &ObjectName::Config)
            .map_err(|source| Error::storage(StorageOp::Publish, source))?;
        drop(lock);
        Ok(Self { storage, config })
    }

    /// Opens the repository in a directory.
    pub fn open(path: &Path) -> Result<Self, Error> {
        Self::open_in(Box::new(LocalStorage::new(path)))
    }

    /// Opens the repository in the given storage.
    pub fn open_in(storage: Box<dyn Storage>) -> Result<Self, Error> {
        let file = read_config(storage.as_ref())?;
        let config =
            Config::parse(&file).map_err(|error| Error::format(ObjectName::Config, error))?;
        Ok(Self { storage, config })
    }

    pub const fn id(&self) -> ObjectId {
        self.config.repository_id()
    }

    /// Bytes per chunk.
    pub const fn chunk_size(&self) -> u32 {
        self.config.chunk_size().bytes()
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

fn read_config(storage: &dyn Storage) -> Result<Vec<u8>, Error> {
    let mut file =
        storage
            .open_read(&ObjectName::Config)
            .map_err(|source| match source.kind() {
                // The second kind means that the path leads to a file.
                ErrorKind::NotFound | ErrorKind::NotADirectory => Error::NotARepository,
                _ => Error::storage(StorageOp::OpenRead, source),
            })?;
    let size = file
        .size()
        .map_err(|source| Error::storage(StorageOp::Len, source))?;
    let len = usize::try_from(size)
        .ok()
        .filter(|&len| len <= MAX_CONFIG_LEN)
        .ok_or(Error::Corrupt {
            object: ObjectName::Config,
            detail: "file is larger than the limit",
        })?;
    let mut bytes = vec![0; len];
    file.read_exact_at(0, &mut bytes)
        .map_err(|source| Error::storage(StorageOp::Read, source))?;
    Ok(bytes)
}
