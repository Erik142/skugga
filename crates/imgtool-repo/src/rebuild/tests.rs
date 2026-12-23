use std::fs;

use imgtool_format::blob::BlobType;

use super::*;
use crate::CreateOptions;
use crate::session::SessionOptions;
use crate::storage::{LocalStorage, Storage};

/// An index file above the size limit is split, and only the last part supersedes.
#[test]
fn splits_large_indexes_and_supersedes_in_the_last_one() {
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

    let report = rebuild(&repository, &cancel, EMPTY_INDEX_LEN).unwrap();

    assert_eq!(report.indexed_packs, 3);
    let listed = LocalStorage::new(dir.path())
        .list(ObjectKind::Index)
        .unwrap();
    let mut superseded: Vec<_> = listed
        .iter()
        .filter(|file| file.name != ObjectName::Index(damaged))
        .map(|file| {
            let ObjectName::Index(id) = file.name else {
                panic!("{}", file.name);
            };
            let index = read_index(&repository, id).unwrap().unwrap();
            assert_eq!(index.packs().len(), 1);
            index.superseded().to_vec()
        })
        .collect();
    superseded.sort();
    assert_eq!(superseded, [vec![], vec![], vec![damaged]]);
    let reader = repository.reader().unwrap();
    for id in ids {
        reader.read_blob(&id).unwrap();
    }
}
