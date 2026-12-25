//! `init`, `backup` and `list` as a user meets them (image-backup).

use std::fs;

use crate::e2e::{assert_code, assert_restores, back_up, disk, files, listed, repository};
use crate::images::{Image, noise};
use crate::support::{CHUNK, Workspace};

#[test]
fn source_is_only_read_and_listed_with_its_label() {
    let workspace = repository();
    let disk = disk(1, 0xDB);
    let image = workspace.file("system disk.img", &disk.image);
    let mut permissions = fs::metadata(&image).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&image, permissions).unwrap();
    let modified = fs::metadata(&image).unwrap().modified().unwrap();

    workspace.run([&"backup", &image]).succeeded();
    workspace
        .run([&"backup", &image, &"--label", &"before update"])
        .succeeded();

    assert!(fs::read(&image).unwrap() == disk.image);
    assert_eq!(fs::metadata(&image).unwrap().modified().unwrap(), modified);
    let list = workspace.run([&"list"]).succeeded();
    let size = format!("  image file  {} bytes  ", disk.image.len());
    for label in ["system disk.img", "before update"] {
        let line = format!("{size}{label}\n");
        assert!(list.stdout.contains(&line), "{list:?}");
    }
}

#[test]
fn disk_with_4096_byte_sectors_makes_the_whole_round() {
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();
    let image = Image::with_types(4096, &[([1; 16], noise(1, 2 * CHUNK))]);
    let mut restored = image.bytes.clone();
    // The builder fills the gap after the partition, which is not stored.
    restored[image.partitions[0].end..][..3 * 4096].fill(0);

    let id = back_up(&workspace, &image.bytes);

    assert_eq!(listed(&workspace), std::slice::from_ref(&id));
    workspace.run([&"verify"]).succeeded();
    assert_restores(&workspace, &id, &restored);
}

#[test]
fn refused_sources_leave_the_repository_empty() {
    let workspace = repository();
    let good = Image::new(&[noise(1, CHUNK)]).bytes;
    let mut encrypted = noise(2, CHUNK);
    encrypted[3..11].copy_from_slice(b"-FVE-FS-");
    let encrypted = Image::new(&[encrypted]).bytes;
    let cut_off = &good[..good.len() - 40 * 512];
    let directory = workspace.repo().with_file_name("directory");
    fs::create_dir(&directory).unwrap();
    let cases = [
        (workspace.repo().with_file_name("no-such.img"), 1, ""),
        (directory, 2, "regular file"),
        (workspace.file("empty.img", b""), 1, ""),
        (workspace.file("zeros.img", &[0; 1 << 20]), 1, ""),
        (workspace.file("cut.img", cut_off), 1, "partition table"),
        (workspace.file("locked.img", &encrypted), 1, "BitLocker"),
    ];

    for (image, code, named) in cases {
        let run = workspace.run([&"backup", &image]);
        assert_code(&run, code);
        assert_eq!(run.stdout, "", "{image:?}");
        assert!(run.stderr.starts_with("error: "), "{run:?}");
        assert!(run.stderr.contains(named), "{run:?}");
    }
    assert!(listed(&workspace).is_empty());
    assert!(files(&workspace, "packs").is_empty());
}

#[test]
fn commands_need_a_repository_and_init_needs_an_empty_place() {
    let workspace = Workspace::new();
    let image = workspace.image("disk.img");
    for command in ["list", "verify", "prune", "rebuild-index"] {
        assert_code(&workspace.run([&command]), 3);
    }
    assert_code(&workspace.run([&"backup", &image]), 3);
    assert!(!workspace.repo().exists());

    workspace.run([&"init"]).succeeded();
    assert_code(&workspace.run([&"init"]), 2);
    workspace.run([&"backup", &image]).succeeded();
}
