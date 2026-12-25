use std::fs;

use imgtool_format::blob::BlobType;
use imgtool_format::index::EMPTY_INDEX_LEN;

use super::*;
use crate::CreateOptions;
use crate::session::SessionOptions;

/// An index file above a limit is split, and only the last part supersedes.
#[test]
fn splits_large_indexes_and_supersedes_in_the_last_one() {
    check_split(|writer| writer.max_len = EMPTY_INDEX_LEN);
    check_split(|writer| writer.max_blobs = 1);
}

fn check_split(limit: impl Fn(&mut IndexWriter<'_>)) {
    let dir = tempfile::tempdir().unwrap();
    // One pack per blob.
    let options = CreateOptions {
        target_pack_size: 0,
        ..CreateOptions::default()
    };
    let repository = Repository::create(dir.path(), &options).unwrap();
    let cancel = CancelToken::default();
    let mut session = repository
        .start_session(&SessionOptions::default())
        .unwrap();
    let ids = [1, 2, 3].map(|byte| session.put(BlobType::Data, &[byte; 8], &cancel).unwrap());
    drop(session);
    let damaged = ObjectId::from_bytes([7; 16]);
    let damaged_name = ObjectName::Index(damaged).to_string();
    fs::create_dir_all(dir.path().join("index")).unwrap();
    fs::write(dir.path().join(damaged_name), b"damaged").unwrap();

    let report = rebuild(&repository, &cancel, |repository, damaged| {
        let mut writer = IndexWriter::new(repository, damaged);
        limit(&mut writer);
        writer
    });
    let report = report.unwrap();

    assert_eq!(report.indexed_packs, 3);
    let superseded = superseded_by_others(&repository, damaged);
    assert_eq!(superseded, [vec![], vec![], vec![damaged]]);
    let reader = repository.reader().unwrap();
    for id in ids {
        reader.read_blob(&id).unwrap();
    }
}

/// What each index file but the damaged one supersedes, sorted. Each must list one pack.
fn superseded_by_others(repository: &Repository, damaged: ObjectId) -> Vec<Vec<ObjectId>> {
    let listed = files::list_files(repository.storage(), ObjectKind::Index).unwrap();
    let others = listed.iter().filter(|(id, _)| *id != damaged);
    let superseded = others.map(|(id, _)| {
        let index = read_index(repository, *id).unwrap().unwrap();
        assert_eq!(index.packs().len(), 1);
        index.superseded().to_vec()
    });
    let mut superseded: Vec<_> = superseded.collect();
    superseded.sort();
    superseded
}
