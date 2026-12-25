//! Prune beside tombstones that cannot be used (repository-maintenance FR-29, FR-30, BR-03).

mod common;

use std::path::Path;

use imgtool_format::header::ObjectId;
use imgtool_format::tombstone::Tombstone;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::storage::{ObjectKind, ObjectName};
use tempfile::TempDir;

use common::fixture::{
    back_up, copies_of, create, data_id, flip, names, noise_chunks, read_chunks, store, write_file,
};
use common::pruned::{age_tombstones, pack_ids, packs_of_chunk, prune};
use common::tombstoned::{damage, retire};
use common::verified::{open_logged, sorted};

/// A repository with one blob in each pack.
struct BadPacks {
    dir: TempDir,
    /// Those of chunk 0 and 1, which are damaged.
    packs: [ObjectId; 2],
    /// The tombstone for the first is damaged. That for the second is to be unreadable.
    tombstones: [ObjectName; 2],
}

impl BadPacks {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repository = create(root, 0);
        back_up(&repository, "", &noise_chunks(0..3)).unwrap();
        let packs = [0, 1].map(|seed| packs_of_chunk(root, seed)[0]);
        let tombstones = [(1, packs[0]), (2, packs[1])].map(|(byte, pack)| {
            let id = ObjectId::from_bytes([byte; 16]);
            let tombstone = Tombstone::new(repository.id(), id, vec![pack]).unwrap();
            write_file(root, ObjectName::Tombstone(id), &tombstone.encode());
            ObjectName::Tombstone(id)
        });
        let bad = noise_chunks(0..2);
        bad.iter().for_each(|chunk| damage(root, data_id(chunk)));
        flip(root, tombstones[0], 70);
        age_tombstones(root);
        Self {
            dir,
            packs,
            tombstones,
        }
    }
}

#[test]
fn damaged_tombstone_does_not_revive_a_bad_pack() {
    let bad = BadPacks::new();
    let root = bad.dir.path();
    let chunks = noise_chunks(0..3);
    let packs = sorted(bad.packs.to_vec());
    let [damaged, unreadable] = bad.tombstones;
    let (repository, faults) = open_logged(root);
    faults.fail_reads_of(unreadable);
    let before = pack_ids(root);

    let report = prune(&repository).unwrap();

    assert_eq!(report.unusable_tombstones.len(), 2);
    assert_eq!(pack_ids(root), before);
    assert_eq!(sorted_names(root), bad.tombstones);

    let mut session = repository.start_session(&Default::default()).unwrap();
    // The warning.
    assert_eq!(session.unusable_tombstones().len(), 2);
    let content = store(&mut session, "", &chunks).unwrap();
    let new = session.commit(content, &CancelToken::default()).unwrap();
    let copies = [0, 1, 2].map(|chunk: usize| copies_of(root, data_id(&chunks[chunk])).len());
    assert_eq!(copies, [2, 2, 1]);
    assert!(read_chunks(&repository, &new).unwrap() == chunks);

    assert_eq!(sorted(retire(&repository).unwrap().retired), packs);
    let left = sorted_names(root);
    assert!(!left.contains(&damaged));
    // It may be intact, which nobody can tell.
    assert!(left.contains(&unreadable));

    age_tombstones(root);
    assert_eq!(prune(&repository).unwrap().deleted, packs);
    assert!(read_chunks(&repository, &new).unwrap() == chunks);
}

fn sorted_names(root: &Path) -> Vec<ObjectName> {
    let mut names = names(root, ObjectKind::Tombstone);
    names.sort();
    names
}
