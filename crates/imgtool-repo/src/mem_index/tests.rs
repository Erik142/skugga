use std::convert::Infallible;

use imgtool_format::blob::{Blob, BlobType};
use imgtool_format::config::ChunkSize;
use imgtool_format::header::FileHeader;
use imgtool_format::pack::PackBuilder;

use super::*;

const REPOSITORY: ObjectId = id(0xff);

const fn id(byte: u8) -> ObjectId {
    ObjectId::from_bytes([byte; 16])
}

/// A pack that holds one blob for each byte of `blobs`.
fn pack(pack_id: ObjectId, blobs: &[u8]) -> IndexedPack {
    let mut out = Vec::new();
    let mut builder = PackBuilder::start(FileHeader::new(REPOSITORY, pack_id), &mut out);
    for blob in blobs {
        let raw = [*blob];
        let blob = Blob::new(BlobType::Data, &raw, ChunkSize::DEFAULT).unwrap();
        builder.append(&blob.compress(), &mut out).unwrap();
    }
    let entries = builder.finish(&mut out);
    IndexedPack::new(pack_id, entries, ChunkSize::DEFAULT).unwrap()
}

fn blob_id(blob: u8) -> BlobId {
    let raw = [blob];
    let blob = Blob::new(BlobType::Data, &raw, ChunkSize::DEFAULT).unwrap();
    blob.id()
}

/// An index file: its id, the indexes it supersedes and its packs. `None` is a damaged file.
type File<'a> = (u8, Option<(&'a [u8], Vec<IndexedPack>)>);

fn load(files: &[File<'_>]) -> MemIndex {
    let ids: Vec<_> = files.iter().map(|(number, _)| id(*number)).collect();
    let read = |wanted| {
        let (_, content) = files.iter().find(|(n, _)| id(*n) == wanted).unwrap();
        Ok::<_, Infallible>(content.as_ref().map(|(superseded, packs)| {
            let superseded = superseded.iter().copied().map(id).collect();
            Index::new(REPOSITORY, wanted, superseded, packs.clone()).unwrap()
        }))
    };
    MemIndex::load(&ids, read).unwrap()
}

fn packs_with(index: &MemIndex, blob: u8) -> Vec<ObjectId> {
    index.locations(&blob_id(blob)).map(|l| l.pack).collect()
}

#[test]
fn blob_in_two_packs_has_both_locations() {
    let (first, second) = (pack(id(1), b"ab"), pack(id(2), b"cb"));
    let index = load(&[
        (11, Some((&[], vec![first.clone()]))),
        (12, Some((&[], vec![second.clone()]))),
    ]);
    let locations: Vec<_> = index.locations(&blob_id(b'b')).collect();
    let expected = [&first, &second].map(|pack| BlobLocation {
        pack: pack.id(),
        pack_len: Some(pack.file_len()),
        is_retired: false,
        entry: pack.entries()[1],
    });
    assert_eq!(locations, expected);
    assert_eq!(packs_with(&index, b'a'), [id(1)]);
    assert_eq!(packs_with(&index, b'x'), []);
}

#[test]
fn pack_listed_by_several_indexes_is_added_once() {
    let shared = pack(id(1), b"a");
    let index = load(&[
        (11, Some((&[], vec![shared.clone()]))),
        (12, Some((&[], vec![shared]))),
    ]);
    assert_eq!(packs_with(&index, b'a'), [id(1)]);
}

#[test]
fn superseded_indexes_are_ignored_in_any_order() {
    // 13 replaces 12, which replaced 11. Pack 3 is in the oldest and in the newest index.
    let files: [File<'_>; 3] = [
        (11, Some((&[], vec![pack(id(1), b"a"), pack(id(3), b"c")]))),
        (12, Some((&[11], vec![pack(id(2), b"a")]))),
        (13, Some((&[12], vec![pack(id(3), b"c")]))),
    ];
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let index = load(&order.map(|position| files[position].clone()));
        assert_eq!(packs_with(&index, b'a'), [], "{order:?}");
        assert_eq!(packs_with(&index, b'c'), [id(3)], "{order:?}");
    }
}

#[test]
fn damaged_indexes_are_reported_unless_superseded() {
    let index = load(&[
        (11, None),
        (12, Some((&[11], vec![pack(id(1), b"a")]))),
        (13, None),
    ]);
    assert_eq!(index.damaged(), [id(13)]);
    assert_eq!(packs_with(&index, b'a'), [id(1)]);
}

#[test]
fn read_error_ends_loading() {
    let result = MemIndex::load(&[id(1)], |_| Err::<Option<Index>, _>("lost"));
    assert_eq!(result.err(), Some("lost"));
}

#[test]
fn only_blobs_in_confirmed_packs_are_stored() {
    let packs = [b"a", b"b", b"c"].map(|blobs| pack(id(blobs[0]), blobs));
    let len = packs[0].file_len();
    let mut index = load(&[(11, Some((&[], packs.to_vec())))]);
    let stored = |index: &MemIndex| b"abc".map(|blob| index.is_stored(&blob_id(blob)));
    assert_eq!(stored(&index), [false; 3], "before any confirmation");

    // Pack b has another length and pack c is absent.
    index.confirm_packs([(id(b'a'), len), (id(b'b'), len + 8), (id(9), len)]);
    assert_eq!(stored(&index), [true, false, false]);
    // They can still be found, so that a reader can name the pack.
    assert_eq!(packs_with(&index, b'c'), [id(b'c')]);

    index.confirm_packs([]);
    assert_eq!(stored(&index), [false; 3], "a later confirmation counts");
}

#[test]
fn one_confirmed_copy_is_enough() {
    let packs = vec![pack(id(1), b"a"), pack(id(2), b"a")];
    let len = packs[1].file_len();
    let mut index = load(&[(11, Some((&[], packs)))]);
    index.confirm_packs([(id(2), len)]);
    assert!(index.is_stored(&blob_id(b'a')));
}

#[test]
fn blobs_in_retired_packs_exist_but_are_not_stored() {
    // Blob b is in both packs.
    let packs = vec![pack(id(1), b"ab"), pack(id(2), b"b")];
    let existing: Vec<_> = packs.iter().map(|p| (p.id(), p.file_len())).collect();
    let mut index = load(&[(11, Some((&[], packs)))]);
    index.retire_packs(&HashSet::from([id(1), id(9)]));
    index.confirm_packs(existing);

    assert!(!index.is_stored(&blob_id(b'a')));
    assert!(!index.is_stored_in_loaded_pack(&blob_id(b'a')));
    assert!(index.is_stored(&blob_id(b'b')));
    assert_eq!(index.reusable_copies(&blob_id(b'a')), []);
    let [copy] = index.reusable_copies(&blob_id(b'b'))[..] else {
        panic!("one copy may be used");
    };
    assert_eq!(index.location(copy).pack, id(2));
    // Readers still find both.
    assert_eq!(packs_with(&index, b'a'), [id(1)]);

    // A tombstone says nothing about whether a pack exists.
    index.confirm_packs([]);
    assert!(!index.is_stored(&blob_id(b'b')));
}

#[test]
fn session_blobs_are_stored_before_their_pack_is_finished() {
    let written = pack(id(1), b"ab");
    let mut index = load(&[]);
    let key = index.start_pack(id(1));
    index.insert(key, &written.entries()[0]);
    assert!(index.is_stored(&blob_id(b'a')));
    assert!(!index.is_stored(&blob_id(b'b')));
    let pack_len = |index: &MemIndex| index.locations(&blob_id(b'a')).next().unwrap().pack_len;
    assert_eq!(pack_len(&index), None);

    index.finish_pack(key, written.file_len());
    assert_eq!(pack_len(&index), Some(written.file_len()));
    assert!(index.is_stored(&blob_id(b'a')));
}

#[test]
fn copies_are_in_pack_order_and_can_be_marked() {
    // 70 blobs, so that a set needs two words. The first is in both packs.
    let many: Vec<u8> = (0..69).collect();
    let packs = vec![pack(id(1), &many), pack(id(2), b"\0")];
    let index = load(&[(11, Some((&[], packs.clone())))]);

    let entries = packs.iter().flat_map(|pack| {
        let entries = pack.entries().iter();
        entries.map(|entry| (pack.id(), *entry))
    });
    let located = index.keys().map(|key| index.location(key));
    let located = located.map(|location| (location.pack, location.entry));
    assert!(located.eq(entries));
    let lens = packs.iter().map(|pack| (pack.id(), Some(pack.file_len())));
    assert!(index.packs().eq(lens));

    let copies = index.copies(&blob_id(0), BlobType::Data);
    let in_packs: Vec<_> = copies.iter().map(|&key| index.location(key).pack).collect();
    assert_eq!(in_packs, [id(1), id(2)]);
    assert_eq!(index.copies(&blob_id(0), BlobType::Map), []);

    let mut set = EntrySet::new(&index);
    assert!(copies.iter().all(|&key| set.insert(key)), "new");
    assert!(!set.insert(copies[1]), "known");
    let marked: Vec<_> = index.keys().filter(|&key| set.contains(key)).collect();
    assert_eq!(marked, copies);
}
