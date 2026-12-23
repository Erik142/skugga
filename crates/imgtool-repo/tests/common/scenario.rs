//! An earlier backup, and a second one whose session a test interrupts.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use imgtool_format::header::ObjectId;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::session::SessionOptions;
use imgtool_repo::storage::{LocalStorage, ObjectKind, ObjectName, Storage};
use imgtool_repo::{Error, Repository};
use tempfile::TempDir;

use super::fixture::{back_up, create, noise_chunks, read_chunks, store};

/// Two chunks to a pack.
const PACK_SIZE: u32 = 128 << 10;
/// Two packs to an index.
pub const OPTIONS: SessionOptions = SessionOptions {
    index_interval: 2 * PACK_SIZE as u64,
};
/// Chunks of the second backup that the earlier one does not have.
pub const NEW_CHUNKS: usize = 10;

/// The chunks of the second backup. The first is also in the earlier one.
pub fn second_chunks() -> Vec<Vec<u8>> {
    noise_chunks(2..3 + NEW_CHUNKS as u64)
}

pub fn back_up_second(repository: &Repository) -> Result<ObjectId, Error> {
    let mut session = repository.start_session(&OPTIONS)?;
    let content = store(&mut session, "second", &second_chunks())?;
    session.commit(content, &CancelToken::default())
}

/// A repository with one backup, of which each test run uses its own copy.
pub struct Scenario {
    template: TempDir,
    earlier: ObjectId,
    chunks: Vec<Vec<u8>>,
    published: BTreeMap<String, Vec<u8>>,
}

impl Scenario {
    pub fn new() -> Self {
        let template = tempfile::tempdir().unwrap();
        let repository = create(template.path(), PACK_SIZE);
        let chunks = noise_chunks(0..3);
        let earlier = back_up(&repository, "earlier", &chunks).unwrap();
        assert_eq!(read_chunks(&repository, &earlier).unwrap(), chunks);
        let published = published_files(template.path());
        // The next session starts by removing this.
        let leftover = ObjectId::from_bytes([9; 16]);
        let mut file = LocalStorage::new(template.path()).create_tmp(&leftover);
        file.as_mut().unwrap().write_all(b"left").unwrap();
        Self {
            template,
            earlier,
            chunks,
            published,
        }
    }

    /// A copy of the repository with the earlier backup.
    pub fn copy(&self) -> TempDir {
        let copy = tempfile::tempdir().unwrap();
        copy_directory(self.template.path(), copy.path());
        copy
    }

    /// Checks that the earlier backup is unchanged and that any other one is a complete second
    /// backup, whose id is returned.
    pub fn check(&self, root: &Path, case: &str) -> Option<ObjectId> {
        let repository = Repository::open(root).unwrap();
        let earlier = read_chunks(&repository, &self.earlier);
        assert!(earlier.is_ok_and(|chunks| chunks == self.chunks), "{case}");
        let mut published = published_files(root);
        published.retain(|name, _| self.published.contains_key(name));
        assert!(published == self.published, "{case}: a file was changed");

        let list = repository.backups().unwrap();
        assert!(list.damaged.is_empty(), "{case}: {:?}", list.damaged);
        let mut others = list.valid.iter().filter(|b| b.id != self.earlier);
        let second = others.next()?;
        assert_eq!(others.count(), 0, "{case}");
        assert_eq!(second.info.label, "second", "{case}");
        let chunks = read_chunks(&repository, &second.id);
        assert!(chunks.is_ok_and(|c| c == second_chunks()), "{case}");
        Some(second.id)
    }

    /// Checks that a new session can commit, and that this does not affect the other backups.
    pub fn check_new_session(&self, repository: &Repository, root: &Path, case: &str) {
        let before = repository.backups().unwrap().valid.len();
        let chunks = noise_chunks(100..102);
        let new = back_up(repository, "new", &[second_chunks(), chunks].concat());
        let new = new.unwrap_or_else(|error| panic!("{case}: {error:?}"));
        let read = read_chunks(repository, &new).unwrap();
        assert!(read[..second_chunks().len()] == second_chunks(), "{case}");
        assert_eq!(repository.backups().unwrap().valid.len(), before + 1);
        let earlier = read_chunks(repository, &self.earlier).unwrap();
        assert!(earlier == self.chunks, "{case}");
        let tmp = LocalStorage::new(root).list(ObjectKind::Tmp).unwrap();
        assert_eq!(tmp, [], "{case}");
    }
}

/// The content of `repo.cfg` and of all packs, indexes and manifests.
fn published_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let storage = LocalStorage::new(root);
    let mut names = vec![ObjectName::Config];
    for kind in [ObjectKind::Pack, ObjectKind::Index, ObjectKind::Manifest] {
        names.extend(storage.list(kind).unwrap().iter().map(|file| file.name));
    }
    let read = |name: ObjectName| (name.to_string(), fs::read(root.join(name.to_string())));
    let files = names.into_iter().map(read);
    files.map(|(name, file)| (name, file.unwrap())).collect()
}

fn copy_directory(from: &Path, to: &Path) {
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            fs::create_dir(&target).unwrap();
            copy_directory(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}
