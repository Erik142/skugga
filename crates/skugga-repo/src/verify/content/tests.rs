use super::*;
use crate::cancel::CancelToken;
use crate::session::SessionOptions;
use crate::verify::load_blobs;
use crate::{CreateOptions, Repository};

/// Reads all copies of three blobs but the last `missing` ones.
fn read_without(missing: usize) -> u64 {
    let dir = tempfile::tempdir().unwrap();
    // One pack per blob, and so one request.
    let options = CreateOptions {
        target_pack_size: 0,
        ..CreateOptions::default()
    };
    let repository = Repository::create(dir.path(), &options).unwrap();
    let cancel = CancelToken::default();
    let mut session = repository
        .start_session(&SessionOptions::default())
        .unwrap();
    for byte in [1, 2, 3] {
        session.put(BlobType::Data, &[byte; 8], &cancel).unwrap();
    }
    drop(session);
    repository.rebuild_index(&cancel).unwrap();

    let blobs = load_blobs(&repository).unwrap();
    let mut verifier = Verifier::new(&repository, blobs, &cancel);
    let index = Arc::clone(&verifier.index);
    let copies = index.keys().take(3 - missing).map(|key| Stored {
        pack: index.location(key).pack,
        entry: index.location(key).entry,
        needed_for: key,
    });
    verifier.read_all(requests(copies), 3).unwrap();
    verifier.blobs_read
}

#[test]
fn all_copies_are_counted() {
    assert_eq!(read_without(0), 3);
}

#[test]
#[should_panic(expected = "each copy is read")]
fn missing_result_never_gives_a_report() {
    read_without(1);
}
