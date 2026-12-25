//! Storing blobs that worker threads have hashed and compressed (architecture section 5).

mod common;

use std::collections::BTreeMap;
use std::sync::{Mutex, mpsc};
use std::thread;

use imgtool_format::blob::{Blob, BlobId, BlobType, CompressedBlob};
use imgtool_format::config::ChunkSize;
use imgtool_format::region_map::Chunk;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::session::{Session, SessionOptions, SessionReport};
use imgtool_repo::storage::ObjectName;
use imgtool_repo::{Error, Repository};

use common::fault_storage::{FaultStorage, Op};
use common::fixture::{
    CHUNK_SIZE, back_up, backup_ids, chunk_size, content, create, noise, noise_chunks, packs,
    read_chunks, region_map,
};

const PACK_SIZE: u32 = 256 << 10;

fn start(repository: &Repository) -> Session<'_> {
    repository
        .start_session(&SessionOptions::default())
        .unwrap()
}

fn compressed(raw: &[u8]) -> CompressedBlob {
    let blob = Blob::new(BlobType::Data, raw, chunk_size()).unwrap();
    blob.compress_owned()
}

#[test]
fn compressed_blobs_and_sessions_can_change_threads() {
    fn assert_send<T: Send + 'static>() {}
    fn assert_scoped_send<T: Send>() {}
    assert_send::<CompressedBlob>();
    assert_scoped_send::<Session<'_>>();
}

/// The slot and id of a chunk, and its record unless the session has it already.
type Work = (usize, BlobId, Option<CompressedBlob>);

/// Hashes and compresses the chunk in a slot, as a worker does.
fn prepare(session: &Mutex<Session<'_>>, slot: usize, raw: &[u8]) -> Work {
    let blob = Blob::new(BlobType::Data, raw, chunk_size()).unwrap();
    let is_known = session.lock().unwrap().contains(&blob.id()).unwrap();
    let new = (!is_known).then(|| blob.compress_owned());
    (slot, blob.id(), new)
}

/// Stores the chunks with several workers and one writer, and returns their ids.
fn store_in_parallel(session: &Mutex<Session<'_>>, chunks: &[Vec<u8>]) -> Vec<BlobId> {
    const WORKERS: usize = 4;
    let mut ids = BTreeMap::new();
    thread::scope(|scope| {
        let (sender, results) = mpsc::sync_channel(2);
        for worker in 0..WORKERS {
            let sender = sender.clone();
            let mine = chunks.iter().enumerate().skip(worker).step_by(WORKERS);
            let mut work = mine.map(|(slot, raw)| prepare(session, slot, raw));
            scope.spawn(move || work.try_for_each(|result| sender.send(result)));
        }
        drop(sender);
        for (slot, id, new) in results {
            let cancel = CancelToken::default();
            let put = |blob| session.lock().unwrap().put_record(blob, &cancel);
            assert!(new.map(put).is_none_or(|stored| stored.unwrap() == id));
            ids.insert(slot, id);
        }
    });
    ids.into_values().collect()
}

#[test]
fn workers_can_compress_what_the_session_stores() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let mut chunks = noise_chunks(0..12);
    chunks.extend((0..12).map(|byte| vec![byte; CHUNK_SIZE as usize]));
    back_up(&repository, "", &chunks[..5]).unwrap();
    let session = Mutex::new(start(&repository));

    let ids = store_in_parallel(&session, &chunks);

    let mut session = session.into_inner().unwrap();
    assert_eq!(session.report().new_data_blobs, chunks.len() as u64 - 5);
    let cancel = CancelToken::default();
    let map = region_map(ids.into_iter().map(Chunk::Data).collect()).encode();
    let map_id = session.put(BlobType::Map, &map, &cancel).unwrap();
    let content = content("", chunks.len(), map_id);
    let id = session.commit(content, &cancel).unwrap();
    assert_eq!(read_chunks(&repository, &id).unwrap(), chunks);
}

#[test]
fn put_and_put_record_store_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let cancel = CancelToken::default();
    let mut session = start(&repository);
    for raw in [noise(1, 1000), vec![7; 50_000]] {
        let before = session.report();
        let record = compressed(&raw);
        let id = record.info().id;
        assert!(!session.contains(&id).unwrap());

        assert_eq!(session.put_record(record.clone(), &cancel).unwrap(), id);
        assert!(session.contains(&id).unwrap());
        let after = session.report();
        assert_eq!(after.new_data_blobs, before.new_data_blobs + 1);
        assert_eq!(after.raw_bytes - before.raw_bytes, raw.len() as u64);

        assert_eq!(session.put(BlobType::Data, &raw, &cancel).unwrap(), id);
        assert_eq!(session.put_record(record, &cancel).unwrap(), id);
        let expected = SessionReport {
            blobs_seen: after.blobs_seen + 2,
            ..after
        };
        assert_eq!(session.report(), expected);
    }
    drop(session);
    // Nothing was committed, and the open pack is not published.
    assert_eq!(packs(dir.path()).len(), 0);
}

/// The caller chooses the chunk size a record is checked against, so the session checks again.
#[test]
fn record_above_the_chunk_size_of_the_repository_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let cancel = CancelToken::default();
    let mut session = start(&repository);
    let larger = ChunkSize::new(2 * CHUNK_SIZE).unwrap();
    let blob = |len: u32| {
        let raw = vec![1; len as usize];
        let blob = Blob::new(BlobType::Data, &raw, larger).unwrap();
        blob.compress_owned()
    };

    let result = session.put_record(blob(CHUNK_SIZE + 1), &cancel);

    let refused = matches!(result, Err(Error::InvalidArgument { .. }));
    assert!(refused, "{result:?}");
    session.put_record(blob(CHUNK_SIZE), &cancel).unwrap();
}

#[test]
fn cancelled_or_failed_put_record_ends_the_session() {
    let dir = tempfile::tempdir().unwrap();
    create(dir.path(), PACK_SIZE);
    let storage = FaultStorage::new(dir.path());
    let faults = storage.faults();
    let repository = Repository::open_in(Box::new(storage)).unwrap();
    let ended = |mut session: Session<'_>| {
        let result = session.put_record(compressed(b"more"), &CancelToken::default());
        assert!(matches!(result, Err(Error::SessionEnded)), "{result:?}");
    };

    let cancel = CancelToken::default();
    cancel.cancel();
    let mut session = start(&repository);
    let before = faults.log().len();
    let result = session.put_record(compressed(b"new"), &cancel);
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(faults.log().len(), before);
    ended(session);

    let mut session = start(&repository);
    faults.stop_after(faults.log().len());
    let result = session.put_record(compressed(b"new"), &CancelToken::default());
    assert!(matches!(result, Err(Error::Storage { .. })), "{result:?}");
    faults.recover();
    ended(session);

    let is_manifest = |op: &Op| matches!(op, Op::Publish(_, ObjectName::Manifest(_)));
    assert!(!faults.log().iter().any(is_manifest));
    assert_eq!(backup_ids(&repository), []);
}
