use std::io;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use skugga_format::blob::{Blob, BlobType};
use skugga_format::pack::MAX_PACK_BLOBS;

use super::*;
use crate::CreateOptions;
use crate::storage::{ListedObject, LockHandle, LockMode, LockName, ObjectKind, ReadFile, Storage};

const GIB: u64 = 1 << 30;

/// Storage that forgets the content of files and records the length of the published ones.
#[derive(Debug, Clone, Default)]
struct Lengths {
    tmp: Arc<Mutex<u64>>,
    published: Arc<Mutex<Vec<(ObjectName, u64)>>>,
    steps: Arc<Mutex<Vec<(&'static str, ObjectName)>>>,
}

impl Lengths {
    fn of(&self, is_kind: fn(&ObjectName) -> bool) -> Vec<u64> {
        let published = self.published.lock().unwrap();
        let of_kind = published.iter().filter(|(name, _)| is_kind(name));
        of_kind.map(|&(_, len)| len).collect()
    }

    fn packs(&self) -> Vec<u64> {
        self.of(|name| matches!(name, ObjectName::Pack(_)))
    }

    fn indexes(&self) -> Vec<u64> {
        self.of(|name| matches!(name, ObjectName::Index(_)))
    }
}

impl io::Write for Lengths {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        *self.tmp.lock().unwrap() += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl TmpFile for Lengths {
    fn sync(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl LockHandle for () {
    fn confirm(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn check(&self) -> io::Result<()> {
        Ok(())
    }

    fn modified(&self) -> io::Result<SystemTime> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl Storage for Lengths {
    /// One file is written at a time.
    fn create_tmp(&self, _: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        *self.tmp.lock().unwrap() = 0;
        Ok(Box::new(self.clone()))
    }

    fn publish(&self, _: &ObjectId, name: &ObjectName) -> io::Result<()> {
        let len = *self.tmp.lock().unwrap();
        self.published.lock().unwrap().push((*name, len));
        self.steps.lock().unwrap().push(("publish", *name));
        Ok(())
    }

    fn sync_published(&self, name: &ObjectName) -> io::Result<()> {
        self.steps.lock().unwrap().push(("flush", *name));
        Ok(())
    }

    fn sync_names(&self, names: &[ObjectName]) -> io::Result<()> {
        let steps = names.iter().map(|name| ("flush name", *name));
        self.steps.lock().unwrap().extend(steps);
        Ok(())
    }

    fn open_read(&self, _: &ObjectName) -> io::Result<Box<dyn ReadFile>> {
        Err(io::ErrorKind::NotFound.into())
    }

    fn list(&self, _: ObjectKind) -> io::Result<Vec<ListedObject>> {
        Ok(vec![])
    }

    fn len(&self, _: &ObjectName) -> io::Result<u64> {
        Err(io::ErrorKind::NotFound.into())
    }

    fn modified(&self, _: &ObjectName) -> io::Result<SystemTime> {
        Err(io::ErrorKind::NotFound.into())
    }

    fn remove(&self, _: &ObjectName) -> io::Result<()> {
        Ok(())
    }

    fn lock(&self, _: LockName, _: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        Ok(Some(Box::new(())))
    }
}

/// A repository that closes packs only at the limits of the format.
fn repository() -> (Repository, Lengths) {
    let storage = Lengths::default();
    let options = CreateOptions {
        chunk_size: 4 << 20,
        target_pack_size: 1 << 30,
        ..CreateOptions::default()
    };
    let repository = Repository::create_in(Box::new(storage.clone()), &options).unwrap();
    (repository, storage)
}

/// Appends `count` records of the given raw length. The writer does not look at the ids, so
/// they need not match the content.
fn append(writer: &mut PackWriter<'_>, raw_len: usize, count: usize) {
    let index = &mut MemIndex::load(&[], |_| Ok::<_, Error>(None)).unwrap();
    let chunk_size = writer.repository.config().chunk_size();
    let raw: Vec<u8> = (0..).flat_map(scramble).take(raw_len).collect();
    let blob = Blob::new(BlobType::Data, &raw, chunk_size).unwrap();
    let mut bytes = Vec::new();
    blob.compress().write_to(&mut bytes);
    for number in 0..count as u64 {
        bytes[16..24].copy_from_slice(&number.wrapping_mul(0x9e37_79b9_7f4a_7c15).to_le_bytes());
        let record = BlobRecord::parse(&bytes, chunk_size).unwrap();
        writer.append(&record, index).unwrap();
    }
    writer.finish(index).unwrap();
}

/// Gives bytes that do not compress.
fn scramble(number: u32) -> [u8; 4] {
    let mut x = number.wrapping_mul(0x9e37_79b1);
    x = (x ^ (x >> 15)).wrapping_mul(0x85eb_ca77);
    x = (x ^ (x >> 13)).wrapping_mul(0xc2b2_ae3d);
    (x ^ (x >> 16)).to_le_bytes()
}

#[test]
fn starts_a_new_pack_before_one_gib_is_exceeded() {
    let (repository, storage) = repository();
    let mut writer = PackWriter::new(&repository, u64::MAX);
    append(&mut writer, 4 << 20, 257);

    let packs = storage.packs();
    let record_len = (4 << 20) + 48;
    // 255 records fit: the 256th would leave no room for headers and directory.
    assert_eq!(packs.len(), 2, "{packs:?}");
    assert!(packs[0] <= GIB && packs[0] + record_len > GIB, "{packs:?}");
    assert_eq!(packs[1] / record_len, 2, "{packs:?}");
}

#[test]
fn starts_a_new_pack_after_2_to_the_20_blobs() {
    let (repository, storage) = repository();
    let mut writer = PackWriter::new(&repository, u64::MAX);
    writer.max_unindexed_blobs = usize::MAX;
    append(&mut writer, 1, MAX_PACK_BLOBS + 1);

    // Each blob takes a record of 56 bytes and a directory entry of 48.
    let len = |blobs: u64| 64 + blobs * (56 + 48) + 64;
    assert_eq!(storage.packs(), [len(1 << 20), len(1)]);
    assert_eq!(storage.indexes().len(), 1);
}

/// Neither the target size of a pack nor the index interval is reached. The lists of blobs that
/// are not indexed take memory, so their length must not depend on how well blobs compress.
#[test]
fn publishes_an_index_after_2_to_the_17_blobs() {
    let (repository, storage) = repository();
    let mut writer = PackWriter::new(&repository, u64::MAX);
    append(&mut writer, 1, 2 * (1 << 17) + 1);

    let pack_len = |blobs: u64| 64 + blobs * (56 + 48) + 64;
    let packs = [pack_len(1 << 17), pack_len(1 << 17), pack_len(1)];
    assert_eq!(storage.packs(), packs);
    let index_len = |blobs: u64| EMPTY_INDEX_LEN as u64 + 32 + blobs * 48;
    let indexes = [index_len(1 << 17), index_len(1 << 17), index_len(1)];
    assert_eq!(storage.indexes(), indexes);
}

#[test]
fn splits_an_index_above_the_limit() {
    let (repository, storage) = repository();
    let mut writer = PackWriter::new(&repository, u64::MAX);
    assert_eq!(writer.max_index_len, 256 << 20);
    let pack_len = |blobs: usize| 32 + blobs * 48;

    // Five packs with one blob each, of which two fit into an index.
    writer.max_index_len = EMPTY_INDEX_LEN + 2 * pack_len(1);
    let index = &mut MemIndex::load(&[], |_| Ok::<_, Error>(None)).unwrap();
    let chunk_size = repository.config().chunk_size();
    for content in [[0], [1], [2], [3], [4]] {
        let blob = Blob::new(BlobType::Data, &content, chunk_size).unwrap();
        writer.append(&blob.compress(), index).unwrap();
        writer.close_pack(index).unwrap();
    }
    writer.finish(index).unwrap();

    let full = writer.max_index_len as u64;
    let last = (EMPTY_INDEX_LEN + pack_len(1)) as u64;
    assert_eq!(storage.packs().len(), 5);
    assert_eq!(storage.indexes(), [full, full, last]);
}

/// Also if an index is published before the last pack is written.
#[test]
fn packs_are_durable_before_their_index_on_request() {
    let (repository, storage) = repository();
    storage.steps.lock().unwrap().clear();
    let mut writer = PackWriter::new(&repository, u64::MAX).durable();
    writer.max_unindexed_blobs = 1;
    append(&mut writer, 1, 2);

    let published = storage.published.lock().unwrap();
    let names: Vec<_> = published.iter().map(|(name, _)| *name).collect();
    let [.., first_pack, first_index, second_pack, second_index] = names[..] else {
        panic!("{names:?}")
    };
    let steps = [first_pack, first_index, second_pack, second_index]
        .map(|name| ["publish", "flush", "flush name"].map(|step| (step, name)));
    assert_eq!(*storage.steps.lock().unwrap(), steps.concat());
}

/// The commit of a session makes its backup durable.
#[test]
fn nothing_is_flushed_again_without_a_request() {
    let (repository, storage) = repository();
    storage.steps.lock().unwrap().clear();
    append(&mut PackWriter::new(&repository, u64::MAX), 1, 2);

    let steps = storage.steps.lock().unwrap();
    assert!(
        steps.iter().all(|(step, _)| *step == "publish"),
        "{steps:?}"
    );
}
