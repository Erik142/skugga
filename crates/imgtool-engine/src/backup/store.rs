//! Storing chunks and region maps in the order in which workers finish them.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use imgtool_format::blob::{BlobId, BlobType, CompressedBlob};
use imgtool_format::region_map::{Chunk, RegionMap};
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::session::Session;

use super::region::{Region, RegionKey};
use crate::Error;
use crate::progress::Counts;

/// The session, shared by the writer and the workers, which ask it what is already stored.
pub(super) struct ChunkStore<'r>(Mutex<State<'r>>);

struct State<'r> {
    session: Session<'r>,
    /// Chunks that a worker has claimed and the writer has not stored yet.
    in_flight: HashSet<BlobId>,
    /// Why a claim failed, until the writer takes it. The session has ended then, and all that
    /// other threads get from it is that.
    failure: Option<Error>,
}

impl State<'_> {
    fn claim(&mut self, id: BlobId) -> Result<Claim, imgtool_repo::Error> {
        let claim = if self.session.stored_before(&id)? {
            Claim::Reused
        } else if !self.session.contains(&id)? && self.in_flight.insert(id) {
            Claim::Store
        } else {
            Claim::Duplicate
        };
        Ok(claim)
    }

    /// The error to report instead of one that the writer got from the session.
    fn first_failure(&mut self, error: imgtool_repo::Error) -> Error {
        self.failure.take().unwrap_or_else(|| error.into())
    }
}

impl<'r> ChunkStore<'r> {
    pub(super) fn new(session: Session<'r>) -> Self {
        Self(Mutex::new(State {
            session,
            in_flight: HashSet::new(),
            failure: None,
        }))
    }

    pub(super) fn into_session(self) -> Session<'r> {
        self.0.into_inner().expect(NOT_POISONED).session
    }

    /// What has to be done for this chunk. For each chunk that is not stored, only one caller
    /// gets [`Claim::Store`].
    pub(super) fn claim(&self, id: BlobId) -> Claim {
        let mut state = self.lock();
        state.claim(id).unwrap_or_else(|error| {
            state.failure.get_or_insert_with(|| error.into());
            Claim::Failed
        })
    }

    fn take_failure(&self) -> Error {
        let ended = imgtool_repo::Error::SessionEnded;
        self.lock().first_failure(ended)
    }

    fn put(&self, blob: CompressedBlob, cancel: &CancelToken) -> Result<(), Error> {
        let mut state = self.lock();
        let result = state.session.put_record(blob, cancel);
        let id = result.map_err(|error| state.first_failure(error))?;
        state.in_flight.remove(&id);
        Ok(())
    }

    fn put_map(&self, map: &RegionMap, cancel: &CancelToken) -> Result<BlobId, Error> {
        let map = map.encode();
        let mut state = self.lock();
        let result = state.session.put(BlobType::Map, &map, cancel);
        result.map_err(|error| state.first_failure(error))
    }

    /// Size of all blobs that this run has stored, uncompressed.
    fn new_bytes(&self) -> u64 {
        self.lock().session.report().raw_bytes
    }

    fn lock(&self) -> MutexGuard<'_, State<'r>> {
        self.0.lock().expect(NOT_POISONED)
    }
}

const NOT_POISONED: &str = "no thread panics while it uses the session";

/// The answer to [`ChunkStore::claim`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Claim {
    /// The caller has to compress the chunk and hand it to the writer.
    Store,
    /// It was stored before this run.
    Reused,
    /// This run has stored it or is about to.
    Duplicate,
    /// The session has ended. The writer has to be told, which knows why.
    Failed,
}

/// What the writer has to do for a chunk besides entering it in the region map.
pub(super) enum Action {
    Store(CompressedBlob),
    CountReused,
    Nothing,
    /// End with the error of the claim that failed.
    Fail,
}

/// How one chunk is stored.
pub(super) struct Finished {
    pub(super) region: Arc<Region>,
    /// Position in the region.
    pub(super) slot: usize,
    /// In bytes.
    pub(super) len: u64,
    pub(super) chunk: Chunk,
    pub(super) action: Action,
}

/// The only writer to the repository. Chunks may arrive in any order.
pub(super) struct Writer<'a, 'r> {
    store: &'a ChunkStore<'r>,
    cancel: &'a CancelToken,
    progress: &'a Counts,
    incomplete: BTreeMap<RegionKey, Incomplete>,
    stored: Stored,
}

/// The regions that are complete.
#[derive(Default)]
pub(super) struct Stored {
    /// In the order of the regions.
    pub(super) map_ids: BTreeMap<RegionKey, BlobId>,
    /// Size of their used units.
    pub(super) used_bytes: u64,
    /// References of the chunks to data blobs that were stored before this run.
    pub(super) reused_chunks: u64,
}

/// The chunks of a region of which not all have arrived.
struct Incomplete {
    chunks: Vec<Chunk>,
    missing: usize,
}

impl<'a, 'r> Writer<'a, 'r> {
    pub(super) fn new(
        store: &'a ChunkStore<'r>,
        cancel: &'a CancelToken,
        progress: &'a Counts,
    ) -> Self {
        Self {
            store,
            cancel,
            progress,
            incomplete: BTreeMap::new(),
            stored: Stored::default(),
        }
    }

    /// Stores a chunk, and the map of its region if this was the last one missing.
    pub(super) fn add(&mut self, finished: Finished) -> Result<(), Error> {
        let Finished {
            region,
            slot,
            len,
            chunk,
            action,
        } = finished;
        match action {
            Action::Store(blob) => self.store.put(blob, self.cancel)?,
            Action::CountReused => self.stored.reused_chunks += 1,
            Action::Nothing => {}
            Action::Fail => return Err(self.store.take_failure()),
        }
        self.enter(&region, slot, chunk)?;
        self.progress.update(len, self.store.new_bytes());
        Ok(())
    }

    /// Enters a chunk in the map of its region, and stores the map if it is complete.
    fn enter(&mut self, region: &Region, slot: usize, chunk: Chunk) -> Result<(), Error> {
        let incomplete = self.incomplete.entry(region.key).or_insert_with(|| {
            let missing = region.chunks().len();
            Incomplete {
                chunks: vec![Chunk::Unused; missing],
                missing,
            }
        });
        incomplete.chunks[slot] = chunk;
        incomplete.missing -= 1;
        if incomplete.missing > 0 {
            return Ok(());
        }

        let chunks = std::mem::take(&mut incomplete.chunks);
        self.incomplete.remove(&region.key);
        let map = RegionMap::new(&region.shape, chunks, region.units().bitmap().to_vec())
            .expect("the reader leaves out exactly the chunks without used units");
        let map_id = self.store.put_map(&map, self.cancel)?;
        self.stored.map_ids.insert(region.key, map_id);
        self.stored.used_bytes += region.units().used_bytes();
        Ok(())
    }

    pub(super) fn into_stored(self) -> Stored {
        self.stored
    }
}

#[cfg(test)]
mod tests {
    use imgtool_format::blob::Blob;
    use imgtool_format::config::ChunkSize;
    use imgtool_repo::session::SessionOptions;
    use imgtool_repo::{CreateOptions, Repository};

    use super::*;

    #[test]
    fn a_chunk_is_claimed_once() {
        let directory = tempfile::tempdir().unwrap();
        let repository = Repository::create(directory.path(), &CreateOptions::default()).unwrap();
        let session = repository.start_session(&SessionOptions::default());
        let store = ChunkStore::new(session.unwrap());
        let blob = |raw| Blob::new(BlobType::Data, raw, ChunkSize::DEFAULT).unwrap();
        let (first, second) = (blob(b"first"), blob(b"second"));

        assert_eq!(store.claim(first.id()), Claim::Store);
        assert_eq!(store.claim(first.id()), Claim::Duplicate, "in flight");
        assert_eq!(store.claim(second.id()), Claim::Store);

        let record = first.compress_owned();
        store.put(record, &CancelToken::default()).unwrap();
        assert_eq!(store.claim(first.id()), Claim::Duplicate, "stored");
        assert!(store.lock().in_flight.iter().eq([&second.id()]));
    }
}
