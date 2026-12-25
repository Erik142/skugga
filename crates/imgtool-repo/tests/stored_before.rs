//! Which blobs were in the repository before a session started (image-backup FR-12).

mod common;

use imgtool_format::blob::{BlobId, BlobType};
use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::session::{Session, SessionOptions};
use imgtool_repo::storage::{LocalStorage, ObjectKind, Storage};

use common::fixture::{back_up, create, noise_chunks};

/// Two blobs to a pack.
const PACK_SIZE: u32 = 128 << 10;

fn start(repository: &Repository) -> Session<'_> {
    // An index after every pack.
    let options = SessionOptions { index_interval: 1 };
    repository.start_session(&options).unwrap()
}

fn put(session: &mut Session<'_>, raw: &[u8]) -> BlobId {
    let cancel = CancelToken::default();
    session.put(BlobType::Data, raw, &cancel).unwrap()
}

#[test]
fn stored_before_is_false_for_blobs_of_the_running_session() {
    let directory = tempfile::tempdir().unwrap();
    let repository = create(directory.path(), PACK_SIZE);
    let chunks = noise_chunks(0..6);
    back_up(&repository, "earlier", &chunks[..1]).unwrap();
    let indexes = || {
        let storage = LocalStorage::new(directory.path());
        storage.list(ObjectKind::Index).unwrap().len()
    };
    let earlier_indexes = indexes();
    let mut session = start(&repository);
    let old = put(&mut session, &chunks[0]);
    let new: Vec<_> = chunks[1..].iter().map(|it| put(&mut session, it)).collect();
    // Some blobs are in packs that are finished and indexed, the last one maybe not.
    assert!(indexes() > earlier_indexes);

    assert!(session.contains(&old).unwrap());
    assert!(session.stored_before(&old).unwrap());
    for id in &new {
        assert!(session.contains(id).unwrap());
        assert!(!session.stored_before(id).unwrap());
    }
    drop(session);

    // For the next session, what was indexed was there before.
    let mut session = start(&repository);
    assert!(session.stored_before(&old).unwrap());
    assert!(session.stored_before(&new[0]).unwrap());
}

#[test]
fn unknown_blob_was_not_stored_before() {
    let directory = tempfile::tempdir().unwrap();
    let repository = create(directory.path(), PACK_SIZE);
    let mut session = start(&repository);
    let id = put(&mut session, b"gone with the session");
    drop(session);

    assert!(!start(&repository).stored_before(&id).unwrap());
}
