use tempfile::TempDir;

use super::*;

const ID: ObjectId = ObjectId::from_bytes([0xab; 16]);
const HEX: &str = "abababababababababababababababab";

fn storage() -> (TempDir, LocalStorage) {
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
fn missing_repository_directory_is_an_error_and_never_recreated() {
    let (dir, storage) = storage();
    let root = dir.path().to_owned();
    dir.close().unwrap();

    let create = storage.create_tmp(&ID).err().unwrap();
    let lock = storage.lock(LockName::Writer, LockMode::Exclusive);
    let list = storage.list(ObjectKind::Manifest);

    assert_eq!(create.kind(), ErrorKind::NotFound);
    assert_eq!(lock.err().unwrap().kind(), ErrorKind::NotFound);
    assert_eq!(list.unwrap_err().kind(), ErrorKind::NotFound);
    assert!(!root.exists());
}

#[test]
fn locks_exclude_each_other_until_dropped() {
    use LockMode::{Exclusive, Shared};
    let (_dir, storage) = storage();
    let take = |name, mode| storage.lock(name, mode).unwrap();

    for (held, wanted, granted) in [
        (Exclusive, Exclusive, false),
        (Exclusive, Shared, false),
        (Shared, Exclusive, false),
        (Shared, Shared, true),
    ] {
        let holder = take(LockName::Readers, held);
        assert!(holder.is_some());
        let second = take(LockName::Readers, wanted);
        assert_eq!(second.is_some(), granted, "{held:?} then {wanted:?}");
        assert!(take(LockName::Writer, Exclusive).is_some());
    }

    let mut writer = take(LockName::Writer, Exclusive).unwrap();
    writer.confirm().unwrap();
}
