//! A restore never writes into the repository, whatever path leads there (image-restore FR-11).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
mod images;
#[path = "support/links.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod links;
#[path = "support/listing.rs"]
mod listing;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[cfg(unix)]
#[path = "support/rights.rs"]
mod rights;
#[path = "support/stored_backup.rs"]
mod stored_backup;

use std::fmt::Debug;
use std::fs;
#[cfg(unix)]
use std::fs::Permissions;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use links::{remove_link, symlink};
use listing::listing;
use restored_image::assert_same_image;
#[cfg(unix)]
use rights::{assert_blamed_if_unreadable, assert_refused_without_rights};
use skugga_engine::Error;
use skugga_engine::target_file::{Existing, TargetFile};
use stored_backup::StoredBackup;
use tempfile::TempDir;

/// Other reasons to refuse a target do not count.
#[track_caller]
fn assert_inside<T: Debug>(result: &Result<T, Error>, case: impl Debug) {
    let detail = "the target is inside the repository";
    assert!(
        matches!(result, Err(Error::InvalidArgument { detail: found }) if *found == detail),
        "{case:?}: {result:?}"
    );
}

/// The only pack of a repository, relative to its directory.
fn pack(root: &Path) -> PathBuf {
    let files = listing(root).into_keys();
    let mut packs = files.filter(|path| path.extension().is_some_and(|it| it == "pack"));
    packs.next().unwrap().strip_prefix(root).unwrap().to_owned()
}

/// Moves something out of the repository and leaves a link in its place.
fn replace_with_link(original: &Path, destination: &Path) {
    fs::rename(original, destination).unwrap();
    symlink(destination, original).unwrap();
}

#[test]
fn refuses_target_inside_repository() {
    let backup = StoredBackup::new();
    let root = backup.root.path();
    let elsewhere = TempDir::new().unwrap();
    symlink(root, elsewhere.path().join("linked")).unwrap();
    symlink(root.join("index"), elsewhere.path().join("linked index")).unwrap();
    fs::create_dir_all(root.join("tmp/inner")).unwrap();
    let mut directories = vec![
        root.to_owned(),
        root.join("index/.."),
        root.join("tmp/inner/../.."),
        elsewhere.path().join("linked"),
    ];
    // Leads to the parent of `index`, not to that of the link. Windows takes `name/..` out of
    // a path by its text, so there the path leads out of the repository.
    #[cfg(unix)]
    directories.push(elsewhere.path().join("linked index/.."));
    #[cfg(windows)]
    {
        links::junction(root, &elsewhere.path().join("junction"));
        directories.push(elsewhere.path().join("junction"));
    }
    let before = listing(root);
    let names = [
        pack(root),
        "repo.cfg".into(),
        "new".into(),
        "tmp/new".into(),
        "tmp/inner/new".into(),
    ];

    for name in &names {
        for directory in &directories {
            let path = directory.join(name);
            assert_inside(&backup.restore(&path, Existing::Overwrite), path);
        }
    }
    // The path of the repository can be a link too.
    let linked = elsewhere.path().join("linked");
    let result = TargetFile::open(&root.join("new"), &linked, Existing::Overwrite);
    assert_inside(&result, linked);

    assert_eq!(listing(root), before);
}

#[test]
fn refuses_repository_path_in_other_case() {
    let backup = StoredBackup::new();
    let root = backup.root.path();
    let name = root.file_name().unwrap().to_str().unwrap();
    let other_case = root.with_file_name(name.to_uppercase());
    assert_ne!(other_case, root);
    if !other_case.exists() {
        println!("NOT APPLICABLE: the file system distinguishes upper and lower case");
        return;
    }
    let before = listing(root);

    let result = backup.restore(&other_case.join("new"), Existing::Overwrite);
    assert_inside(&result, "target in other case");
    let result = TargetFile::open(&root.join("new"), &other_case, Existing::Overwrite);
    assert_inside(&result, "repository in other case");

    assert_eq!(listing(root), before);
}

/// macOS shows the directories of its data volume at two places, without any link.
#[cfg(target_os = "macos")]
#[test]
fn refuses_repository_path_through_the_data_volume() {
    let backup = StoredBackup::new();
    let root = backup.root.path().canonicalize().unwrap();
    let alias = Path::new("/System/Volumes/Data").join(root.strip_prefix("/").unwrap());
    if !alias.exists() {
        println!("NOT APPLICABLE: temporary files are not on the data volume");
        return;
    }
    let before = listing(&root);

    for name in ["new".into(), pack(&root)] {
        let result = backup.restore(&alias.join(&name), Existing::Overwrite);
        assert_inside(&result, name);
    }

    assert_eq!(listing(&root), before);
}

#[test]
fn refuses_place_that_the_repository_links_to() {
    for name in ["packs", "a directory of packs", "a pack"] {
        let backup = StoredBackup::new();
        let root = backup.root.path();
        let pack = pack(root);
        let elsewhere = TempDir::new().unwrap();
        let moved = elsewhere.path().join("moved");
        let refused = match name {
            "packs" => {
                replace_with_link(&root.join("packs"), &moved);
                let in_packs = moved.join(pack.strip_prefix("packs").unwrap());
                vec![moved.join("new"), in_packs.with_file_name("new"), in_packs]
            }
            "a directory of packs" => {
                replace_with_link(root.join(&pack).parent().unwrap(), &moved);
                vec![moved.join("new"), moved.join(pack.file_name().unwrap())]
            }
            _ => {
                replace_with_link(&root.join(&pack), &moved);
                vec![moved]
            }
        };
        let before = [root, elsewhere.path()].map(listing);

        for path in refused {
            assert_inside(&backup.restore(&path, Existing::Overwrite), (name, path));
        }
        assert_eq!([root, elsewhere.path()].map(listing), before, "{name}");

        // What lies beside it is no part of the repository.
        let beside = elsewhere.path().join("disk.img");
        backup.restore(&beside, Existing::Refuse).unwrap();
    }
}

#[test]
fn directory_that_became_part_of_the_repository_is_refused() {
    let backup = StoredBackup::new();
    let root = backup.root.path();
    fs::create_dir_all(root.join("tmp/inner")).unwrap();
    for name in ["", "tmp", "tmp/inner"] {
        let parent = TempDir::new().unwrap();
        let directory = parent.path().join("images");
        fs::create_dir(&directory).unwrap();
        let mut target = backup
            .open(&directory.join("new"), Existing::Refuse)
            .unwrap();
        fs::remove_dir(&directory).unwrap();
        // Not `join("")`, which ends with a separator.
        let destination = if name.is_empty() {
            root.to_owned()
        } else {
            root.join(name)
        };
        symlink(destination, &directory).unwrap();
        let before = listing(root);

        assert_inside(&backup.restore_to(&mut target), name);

        assert_eq!(listing(root), before);
    }
}

/// The target is found at the path at first, and moves before the restore begins to write.
#[test]
fn existing_target_that_moved_into_the_repository_is_refused() {
    let backup = StoredBackup::new();
    let index = backup.root.path().join("index");
    for moves_directory in [false, true] {
        let parent = TempDir::new().unwrap();
        let directory = parent.path().join("images");
        fs::create_dir(&directory).unwrap();
        let path = directory.join("disk.img");
        fs::write(&path, "precious").unwrap();
        let mut target = backup.open(&path, Existing::Overwrite).unwrap();
        // Windows does not move a directory while a file in it is open.
        if cfg!(windows) && moves_directory {
            fs::rename(&directory, index.join("images")).unwrap_err();
            continue;
        }
        let moved = if moves_directory {
            replace_with_link(&directory, &index.join("images"));
            index.join("images/disk.img")
        } else {
            fs::rename(&path, index.join("disk.img")).unwrap();
            index.join("disk.img")
        };

        let result = backup.restore_to(&mut target);

        // Windows lets nobody else read a file while it is locked.
        drop(target);
        assert_eq!(fs::read(moved).unwrap(), b"precious");
        if moves_directory {
            // The path still leads to the same file.
            assert_inside(&result, "directory");
        } else {
            assert!(
                matches!(result, Err(Error::InvalidArgument { .. })),
                "{result:?}"
            );
        }
    }
}

/// The names come from a repository in use, so that none can be forgotten.
#[test]
fn refuses_every_directory_that_the_repository_uses() {
    let backup = StoredBackup::new();
    let root = backup.root.path();
    let entries = fs::read_dir(root).unwrap().map(|entry| entry.unwrap());
    let directories = entries.filter(|entry| entry.file_type().unwrap().is_dir());
    let mut names: Vec<_> = directories.map(|entry| entry.file_name()).collect();
    assert!(names.len() >= 5, "{names:?}");
    fs::create_dir(root.join("tombstones")).unwrap();
    names.push("tombstones".into());
    for name in names {
        let elsewhere = TempDir::new().unwrap();
        let moved = elsewhere.path().join("moved");
        replace_with_link(&root.join(&name), &moved);
        fs::write(moved.join("file"), "precious").unwrap();

        for target in ["new", "file"] {
            let result = backup.open(&moved.join(target), Existing::Overwrite);
            assert_inside(&result, (&name, target));
        }

        fs::remove_file(moved.join("file")).unwrap();
        remove_link(&root.join(&name));
        fs::rename(&moved, root.join(&name)).unwrap();
    }
}

/// The root of a volume has such directories, and anybody can put a link anywhere.
#[test]
fn foreign_entries_of_the_repository_do_not_prevent_a_restore() {
    let backup = StoredBackup::new();
    let root = backup.root.path();
    let foreign = root.join(".Trashes");
    fs::create_dir(&foreign).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&foreign, Permissions::from_mode(0o0)).unwrap();
    symlink("nothing", root.join("link")).unwrap();
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("disk.img");

    let results = [Existing::Refuse, Existing::Overwrite].map(|it| backup.restore(&path, it));

    #[cfg(unix)]
    fs::set_permissions(&foreign, Permissions::from_mode(0o700)).unwrap();
    for result in results {
        result.unwrap();
    }
}

#[test]
fn target_is_refused_if_a_directory_of_the_repository_cannot_be_examined() {
    let backup = StoredBackup::new();
    let root = backup.root.path();
    let directory = TempDir::new().unwrap();
    let old = directory.path().join("old");
    fs::write(&old, "precious").unwrap();
    let assert_blamed = |path: &Path| {
        let result = backup.open(&old, Existing::Overwrite);
        let Err(Error::Storage { source, .. }) = &result else {
            panic!("{path:?}: {result:?}");
        };
        assert!(source.to_string().contains(path.to_str().unwrap()));
    };
    for name in ["packs", "index", "manifests", "tombstones", "tmp", "locks"] {
        let place = root.join(name);
        fs::create_dir_all(&place).unwrap();
        #[cfg(unix)]
        assert_blamed_if_unreadable(&place, &assert_blamed);

        let moved = directory.path().join(name);
        fs::rename(&place, &moved).unwrap();
        symlink("nothing", &place).unwrap();
        assert_blamed(&place);
        remove_link(&place);
        fs::rename(&moved, &place).unwrap();
    }
    backup.open(&old, Existing::Overwrite).unwrap();
    assert_eq!(fs::read(&old).unwrap(), b"precious");
}

#[test]
fn target_is_refused_if_the_repository_cannot_be_examined() {
    let backup = StoredBackup::new();
    let packs = backup.root.path().join("packs");
    let directory = TempDir::new().unwrap();
    let (new, old) = (directory.path().join("new"), directory.path().join("old"));
    fs::write(&old, "precious").unwrap();
    let assert_not_accepted = |case: &str| {
        for path in [&new, &old] {
            let result = backup.open(path, Existing::Overwrite);
            assert!(
                matches!(result, Err(Error::Storage { .. })),
                "{case}: {path:?}: {result:?}"
            );
        }
    };

    #[cfg(unix)]
    assert_refused_without_rights(&packs, &assert_not_accepted);

    let link = packs.join("link");
    symlink("nothing", &link).unwrap();
    assert_not_accepted("a link to nothing");
    remove_link(&link);

    let absent = directory.path().join("absent");
    let result = TargetFile::open(&new, &absent, Existing::Refuse);
    assert!(matches!(result, Err(Error::Storage { .. })), "{result:?}");

    assert!(!new.exists());
    assert_eq!(fs::read(&old).unwrap(), b"precious");
    backup.open(&old, Existing::Overwrite).unwrap();
}

#[test]
fn directory_whose_name_starts_like_the_repository_is_accepted() {
    let backup = StoredBackup::new();
    let name = backup.root.path().file_name().unwrap();
    let beside = TempDir::with_prefix(name).unwrap();
    assert_eq!(beside.path().parent(), backup.root.path().parent());
    let path = beside.path().join("disk.img");

    for existing in [Existing::Refuse, Existing::Overwrite] {
        backup.restore(&path, existing).unwrap();
        assert_same_image(&fs::read(&path).unwrap(), &backup.image, "beside");
    }
}
