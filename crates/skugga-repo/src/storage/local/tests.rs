use std::time::{Duration, SystemTime};

use tempfile::TempDir;

use super::*;

#[path = "../../../tests/common/denied.rs"]
#[allow(dead_code, reason = "shared with other tests")]
pub(super) mod denied;
#[path = "../../../tests/common/links.rs"]
#[allow(dead_code, reason = "shared with other tests")]
pub(super) mod links;
#[cfg(windows)]
mod lost_share;

const ID: ObjectId = ObjectId::from_bytes([0xab; 16]);
const HEX: &str = "abababababababababababababababab";

pub(super) fn storage() -> (TempDir, LocalStorage) {
    let dir = tempfile::tempdir().unwrap();
    let storage = LocalStorage::new(dir.path());
    (dir, storage)
}

fn publish(storage: &LocalStorage, name: ObjectName, content: &[u8]) -> io::Result<()> {
    let mut tmp = storage.create_tmp(&ID)?;
    tmp.write_all(content)?;
    tmp.sync()?;
    drop(tmp);
    storage.publish(&ID, &name)
}

fn put(dir: &TempDir, relative: &str) {
    let path = dir.path().join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"12345").unwrap();
}

#[test]
fn objects_have_the_specified_paths() {
    for (name, path) in [
        (ObjectName::Config, "repo.cfg".to_owned()),
        (ObjectName::Pack(ID), format!("packs/ab/{HEX}.pack")),
        (ObjectName::Index(ID), format!("index/{HEX}.idx")),
        (ObjectName::Manifest(ID), format!("manifests/{HEX}.man")),
        (ObjectName::Tombstone(ID), format!("tombstones/{HEX}.tomb")),
    ] {
        let (dir, storage) = storage();
        publish(&storage, name, b"content").unwrap();
        storage.sync_published(&name).unwrap();

        assert_eq!(name.to_string(), path);
        assert_eq!(fs::read(dir.path().join(&path)).unwrap(), b"content");
        assert_eq!(storage.len(&name).unwrap(), 7);
        assert_eq!(storage.list(ObjectKind::Tmp).unwrap(), []);

        let mut file = storage.open_read(&name).unwrap();
        let mut end = [0; 4];
        file.read_exact_at(3, &mut end).unwrap();
        assert_eq!((file.size().unwrap(), &end), (7, b"tent"));
        let past_end = file.read_exact_at(4, &mut end).unwrap_err();
        assert_eq!(past_end.kind(), ErrorKind::UnexpectedEof);

        storage.remove(&name).unwrap();
        let missing = storage.len(&name).unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound);
    }
}

#[test]
fn list_ignores_names_outside_the_pattern() {
    let (dir, storage) = storage();
    let other = "00112233445566778899aabbccddeeff";
    for relative in [
        format!("packs/ab/{HEX}.pack"),
        format!("packs/00/{other}.pack"),
        format!("packs/00/{HEX}.pack"),
        format!("packs/ab/{HEX}.idx"),
        format!("packs/{HEX}.pack"),
        format!("index/{HEX}.idx"),
        format!("index/{HEX}"),
        format!("index/{HEX}.idx.bak"),
        format!("index/{}.idx", HEX.to_uppercase()),
        format!("tmp/{other}"),
        "tmp/.DS_Store".to_owned(),
    ] {
        put(&dir, &relative);
    }
    fs::create_dir_all(dir.path().join(format!("manifests/{HEX}.man"))).unwrap();

    let list = |kind| {
        let mut found: Vec<_> = storage
            .list(kind)
            .unwrap()
            .into_iter()
            .inspect(|object| assert_eq!(object.len, 5))
            .map(|object| object.name)
            .collect();
        found.sort();
        found
    };
    let other = ObjectId::from_hex(other).unwrap();
    let packs = [ObjectName::Pack(other), ObjectName::Pack(ID)];
    assert_eq!(list(ObjectKind::Pack), packs);
    assert_eq!(list(ObjectKind::Tmp), [ObjectName::Tmp(other)]);
    assert_eq!(list(ObjectKind::Manifest), []);
    assert_eq!(list(ObjectKind::Tombstone), []);
}

#[test]
fn existing_tmp_file_is_not_overwritten() {
    let (_dir, storage) = storage();
    drop(storage.create_tmp(&ID).unwrap());
    let error = storage.create_tmp(&ID).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
}

#[test]
fn clear_tmp_removes_files_of_any_name_but_no_directories() {
    let (dir, storage) = storage();
    storage.clear_tmp().unwrap();
    for relative in [&format!("tmp/{HEX}"), "tmp/.DS_Store", "tmp/dir/file"] {
        put(&dir, relative);
    }

    storage.clear_tmp().unwrap();

    let left = entries(&dir.path().join("tmp")).unwrap();
    let left: Vec<_> = left.iter().map(DirEntry::file_name).collect();
    assert_eq!(left, ["dir"]);
    assert!(dir.path().join("tmp/dir/file").exists());
}

#[test]
fn clear_tmp_does_not_follow_links() {
    let (dir, storage) = storage();
    let outside = tempfile::tempdir().unwrap();
    put(&outside, "file");
    let tmp = dir.path().join("tmp");

    links::symlink(outside.path(), &tmp);
    let error = storage.clear_tmp().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotADirectory);

    links::remove_directory_link(&tmp);
    fs::create_dir(&tmp).unwrap();
    links::symlink(outside.path(), &tmp.join("link"));
    storage.clear_tmp().unwrap();
    assert_eq!(entries(&tmp).unwrap().len(), 0);
    assert!(outside.path().join("file").exists());
}

#[test]
fn missing_repository_directory_is_an_error_and_never_recreated() {
    let (dir, storage) = storage();
    let root = dir.path().to_owned();
    dir.close().unwrap();

    let create = storage.create_tmp(&ID).err().unwrap();
    let lock = storage.lock(LockName::Writer, LockMode::Exclusive);
    let list = storage.list(ObjectKind::Manifest);
    let clear = storage.clear_tmp();
    let manifests = storage.has_manifest_directory();

    assert_eq!(create.kind(), ErrorKind::NotFound);
    assert_eq!(lock.err().unwrap().kind(), ErrorKind::NotFound);
    assert_eq!(list.unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(clear.unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(manifests.unwrap_err().kind(), ErrorKind::NotFound);
    assert!(!root.exists());
}

#[test]
fn names_are_made_durable_in_each_directory_above_them_once() {
    let (dir, storage) = storage();
    let sibling = ObjectId::from_bytes([[0xab; 8], [0; 8]].concat().try_into().unwrap());
    let names = [
        ObjectName::Pack(ID),
        ObjectName::Pack(sibling),
        ObjectName::Index(ID),
        ObjectName::Config,
    ];
    let expected = ["", "index", "packs", "packs/ab"].map(|path| dir.path().join(path));
    assert!(storage.directories_above(&names).iter().eq(&expected));
    let above_config = storage.directories_above(&[ObjectName::Config]);
    assert!(above_config.iter().eq([dir.path()]));
    assert_eq!(storage.directories_above(&[]).len(), 0);

    for name in &names[..3] {
        publish(&storage, *name, b"content").unwrap();
    }
    storage.sync_names(&names).unwrap();
    // The names of files that were removed.
    storage.remove(&names[0]).unwrap();
    storage.sync_names(&names[..1]).unwrap();
}

#[test]
fn failure_to_make_names_durable_is_reported() {
    let (dir, storage) = storage();
    let error = storage.sync_names(&[ObjectName::Manifest(ID)]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    dir.close().unwrap();
    let error = storage.sync_names(&[ObjectName::Config]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
}

#[test]
fn modification_time_is_that_of_the_last_write() {
    let (dir, storage) = storage();
    let name = ObjectName::Tombstone(ID);
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let make_old = |name: &ObjectName| {
        let file = File::options()
            .write(true)
            .open(dir.path().join(name.to_string()));
        file.unwrap().set_modified(old).unwrap();
    };
    let mut tmp = storage.create_tmp(&ID).unwrap();
    make_old(&ObjectName::Tmp(ID));
    tmp.write_all(b"content").unwrap();
    drop(tmp);
    assert!(storage.modified(&ObjectName::Tmp(ID)).unwrap() > old);

    make_old(&ObjectName::Tmp(ID));
    storage.publish(&ID, &name).unwrap();

    assert_eq!(storage.modified(&name).unwrap(), old);
    storage.remove(&name).unwrap();
    let missing = storage.modified(&name).unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::NotFound);
}

/// Readers hold no lock against whoever deletes tombstones.
#[test]
fn file_deleted_while_listing_is_left_out() {
    let (dir, storage) = storage();
    put(&dir, &format!("tombstones/{HEX}.tomb"));
    let candidates = storage.candidates(ObjectKind::Tombstone).unwrap();
    fs::remove_file(dir.path().join(format!("tombstones/{HEX}.tomb"))).unwrap();

    let listed = storage.described(candidates, ObjectKind::Tombstone);

    assert!(listed.unwrap().is_empty());
}

/// Windows also reports a lost share as "not found", which must not shorten a listing.
#[test]
fn only_an_absent_file_counts_as_deleted_while_listing() {
    // `ENOENT` and `ERROR_FILE_NOT_FOUND`.
    assert!(is_absent(&io::Error::from_raw_os_error(2)));
    assert!(!is_absent(&io::Error::from(ErrorKind::NotFound)));
    // `ERROR_PATH_NOT_FOUND`, `ERROR_BAD_NETPATH` and `ERROR_BAD_NET_NAME`.
    #[cfg(windows)]
    for code in [3, 53, 67] {
        assert!(!is_absent(&io::Error::from_raw_os_error(code)), "{code}");
    }
}

#[test]
fn only_an_absent_directory_lists_as_empty() {
    let dir = tempfile::tempdir().unwrap();
    assert!(entries(&dir.path().join("absent")).unwrap().is_empty());
    // Windows reports this one like a path on a share that is gone.
    #[cfg(windows)]
    entries(&dir.path().join("absent/below")).unwrap_err();
}

#[test]
fn directory_of_manifests_is_there_once_it_was_created() {
    let (dir, storage) = storage();
    assert!(!storage.has_manifest_directory().unwrap());
    fs::create_dir(dir.path().join("manifests")).unwrap();
    assert!(storage.has_manifest_directory().unwrap());
}

#[test]
fn a_repository_far_below_a_file_is_not_a_directory() {
    let dir = tempfile::tempdir().unwrap();
    put(&dir, "file");

    let created = create_root(&dir.path().join("file/a/b"), false);

    assert!(
        matches!(created, Err(Error::InvalidArgument { .. })),
        "{created:?}"
    );
}

/// Fails if a change drops or misroutes a flush, which nothing else would notice.
#[test]
fn every_step_that_promises_durability_flushes() {
    use super::flush::log;
    let (dir, storage) = storage();
    let name = ObjectName::Index(ID);
    let path = dir.path().join(name.to_string());

    let mut tmp = storage.create_tmp(&ID).unwrap();
    log::clear();
    tmp.sync().unwrap();
    assert!(log::contains(
        &dir.path().join(ObjectName::Tmp(ID).to_string())
    ));
    drop(tmp);
    storage.publish(&ID, &name).unwrap();

    log::clear();
    storage.sync_published(&name).unwrap();
    assert!(log::contains(&path));

    log::clear();
    storage.sync_names(&[name]).unwrap();
    assert!(log::contains(&dir.path().join("index")));
    assert!(log::contains(dir.path()));

    log::clear();
    let mut lock = storage
        .lock(LockName::Writer, LockMode::Exclusive)
        .unwrap()
        .unwrap();
    lock.confirm().unwrap();
    assert!(log::contains(&dir.path().join("locks/writer")));
}
