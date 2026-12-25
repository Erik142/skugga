//! A restore never writes into the repository, whatever path leads there (image-restore FR-11).
#![cfg(unix)]

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
mod images;
#[path = "support/listing.rs"]
mod listing;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
mod stored_backup;

use std::fmt::Debug;
use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use imgtool_engine::Error;
use imgtool_engine::target_file::{Existing, TargetFile};
use listing::listing;
use restored_image::assert_same_image;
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
    let before = listing(root);
    let names = [
        pack(root),
        "repo.cfg".into(),
        "new".into(),
        "tmp/new".into(),
        "tmp/inner/new".into(),
    ];

    for name in &names {
        for directory in [
            root.to_owned(),
            root.join("index/.."),
            root.join("tmp/inner/../.."),
            elsewhere.path().join("linked"),
            // Leads to the parent of `index`, not to that of the link.
            elsewhere.path().join("linked index/.."),
        ] {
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
        symlink(root.join(name), &directory).unwrap();
        let before = listing(root);

        assert_inside(&backup.restore_to(&mut target), name);

        assert_eq!(listing(root), before);
    }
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

    // Without the right to list it, and without the right to look at what is in it.
    for mode in [0o300, 0o600] {
        fs::set_permissions(&packs, Permissions::from_mode(mode)).unwrap();
        let is_effective = fs::read_dir(&packs).is_err() || fs::metadata(packs.join(".")).is_err();
        if is_effective {
            assert_not_accepted(&format!("mode {mode:o}"));
        } else {
            println!("NOT APPLICABLE: this user may read everything");
        }
        fs::set_permissions(&packs, Permissions::from_mode(0o700)).unwrap();
    }

    let link = packs.join("link");
    symlink("nothing", &link).unwrap();
    assert_not_accepted("a link to nothing");
    fs::remove_file(link).unwrap();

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
