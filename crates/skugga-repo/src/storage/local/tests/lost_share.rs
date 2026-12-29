//! What Windows says about a share that is gone (windows-storage FR-12).

#[path = "../../../../tests/common/share.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod share;

use super::*;
use share::Share;

/// The one step of a listing that `tests/lost_share.rs` cannot reach from outside.
#[test]
fn share_lost_before_the_entries_are_described_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    put(&dir, &format!("manifests/{HEX}.man"));
    let share = Share::new(dir.path());
    let storage = LocalStorage::new(share.path());
    let candidates = storage.candidates(ObjectKind::Manifest).unwrap();
    assert_eq!(candidates.len(), 1);

    share.remove();

    let described = storage.described(candidates, ObjectKind::Manifest);
    assert!(described.is_err(), "{described:?}");
}

/// `Path::try_exists` says "no" for it.
#[test]
fn lost_share_is_not_one_without_a_directory_of_manifests() {
    for is_there in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        if is_there {
            fs::create_dir(dir.path().join("manifests")).unwrap();
        }
        let share = Share::new(dir.path());
        let storage = LocalStorage::new(share.path());
        assert_eq!(storage.has_manifest_directory().unwrap(), is_there);

        share.remove();

        let answer = storage.has_manifest_directory();
        assert!(answer.is_err(), "{is_there}: {answer:?}");
    }
}
