//! Exit codes, the notice about reused chunks and refused images (image-backup FR-16, FR-18,
//! BR-03).

#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "../../skugga-engine/tests/support/links.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod links;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

use std::path::Path;
use std::process::Command;
use std::{fs, io};

use images::{Image, noise};
use skugga_repo::Repository;
use skugga_repo::session::SessionOptions;
use support::{CHUNK, Run, Workspace};

fn assert_code(run: &Run, code: i32) {
    assert_eq!(run.code, Some(code), "{run:?}");
    assert_eq!(run.stderr.is_empty(), code == 0, "{run:?}");
}

#[test]
fn cli_says_reused_chunks_were_not_read() {
    let workspace = Workspace::new();
    let image = workspace.image("disk.img");
    workspace
        .run([&"init", &"--chunk-size", &"65536"])
        .succeeded();

    let first = workspace.run([&"backup", &image]).succeeded();
    let second = workspace.run([&"backup", &image]).succeeded();

    for text in [&first.stdout, &first.stderr] {
        assert!(!text.contains("not read"), "{first:?}");
        assert!(!text.contains("skugga verify"), "{first:?}");
    }
    let notice = "reused chunks were not read again: 3; `skugga verify` checks them\n";
    assert!(second.stdout.ends_with(notice), "{second:?}");
}

#[test]
fn cli_exit_codes() {
    let workspace = Workspace::new();
    let image = workspace.image("disk.img");
    assert_code(&workspace.run([&"list"]), 3);
    assert_code(&workspace.run([&"init"]), 0);
    assert_code(&workspace.run([&"init"]), 2);
    assert_code(&workspace.run([&"backup", &"no-such.img"]), 1);
    assert_code(&workspace.run([&"backup", &workspace.repo()]), 2);
    let label = "x".repeat(1025);
    assert_code(&workspace.run([&"backup", &image, &"--label", &label]), 2);
    assert_code(&workspace.run([&"list", &"--nonsense"]), 2);
    assert_code(&workspace.run([&"verify"]), 0);

    let repository = Repository::open(&workspace.repo()).unwrap();
    let session = repository
        .start_session(&SessionOptions::default())
        .unwrap();
    assert_code(&workspace.run([&"backup", &image]), 4);
    drop(session);

    let backup = workspace.run([&"backup", &image]).succeeded();
    let kept = workspace.run([&"backup", &image]).succeeded();
    let damaged = format!("manifests/{}.man", backup.field("backup"));
    fs::write(workspace.repo().join(&damaged), b"not a manifest").unwrap();

    let list = workspace.run([&"list"]);
    assert_code(&list, 3);
    assert!(list.stdout.starts_with(kept.field("backup")), "{list:?}");
    assert!(list.stdout.contains(&damaged), "{list:?}");
}

#[test]
fn cli_init_refuses_a_path_that_is_a_file() {
    let workspace = Workspace::new();
    let path = workspace.file("repo", b"content");
    let init = workspace.run([&"init"]);
    assert_code(&init, 2);
    assert!(init.stderr.contains("not a directory"), "{init:?}");
    assert_eq!(fs::read(path).unwrap(), b"content");
}

/// Starting a session empties `tmp/`, which would delete the image.
#[test]
fn cli_refuses_an_image_inside_the_repository() {
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();
    let repo = workspace.repo();
    let (tmp, parent) = (repo.join("tmp"), repo.parent().unwrap());
    fs::create_dir_all(&tmp).unwrap();
    // Its name only starts like that of the repository.
    let outside = workspace.image("repo.img");
    for inside in [tmp.join("disk.img"), repo.join("disk.img")] {
        fs::copy(&outside, inside).unwrap();
    }
    links::symlink(tmp.join("disk.img"), parent.join("link.img")).unwrap();
    links::symlink(&repo, parent.join("link")).unwrap();
    let mut cases = vec![
        (parent, "repo/tmp/disk.img", "repo"),
        (parent, "repo/disk.img", "repo"),
        (parent, "link.img", "repo"),
        (parent, "repo/tmp/disk.img", "link"),
        (parent, "link/tmp/disk.img", "repo"),
        (&tmp, "disk.img", ".."),
    ];
    if links::junction(&repo, &parent.join("junction")).is_some() {
        cases.push((parent, "junction/tmp/disk.img", "repo"));
        cases.push((parent, "repo/tmp/disk.img", "junction"));
    }
    let before = files_below(&repo);

    for (directory, image, repo) in cases {
        let mut command = Command::new(env!("CARGO_BIN_EXE_skugga"));
        command.current_dir(directory);
        let output = command.args(["backup", image, "--repo", repo]).output();
        let output = output.unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(2), "{image}: {stderr}");
        assert!(stderr.contains("inside the repository"), "{stderr}");
        assert_eq!(files_below(&workspace.repo()), before, "{image}");
    }
    workspace.run([&"backup", &outside]).succeeded();
}

/// Paths whose text does not show where they lead.
#[cfg(unix)]
#[test]
fn cli_refuses_an_open_image_from_the_repository() {
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();
    let outside = workspace.image("Disk.img");
    let tmp = workspace.repo().join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    let inside = tmp.join("Disk.img");
    fs::copy(&outside, &inside).unwrap();

    let back_up_open = |image: &Path, path: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_skugga"));
        command.stdin(fs::File::open(image).unwrap());
        command.args(["backup", path, "--repo"]);
        command.arg(workspace.repo()).output().unwrap()
    };
    for path in ["/dev/stdin", "/dev/fd/0"] {
        let output = back_up_open(&inside, path);
        assert_eq!(output.status.code(), Some(2), "{path}: {output:?}");
        assert!(inside.exists(), "{path}");
    }
    fs::remove_file(&inside).unwrap();
    let output = back_up_open(&outside, "/dev/stdin");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
}

/// macOS shows the data volume at `/` and, under another path, at its mount point.
#[cfg(target_os = "macos")]
#[test]
fn cli_refuses_an_image_in_the_repository_under_another_path() {
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();
    let tmp = workspace.repo().join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    let inside = tmp.join("Disk.img");
    fs::copy(workspace.image("Disk.img"), &inside).unwrap();
    let repo = fs::canonicalize(workspace.repo()).unwrap();
    let alias = Path::new("/System/Volumes/Data").join(repo.strip_prefix("/").unwrap());
    assert!(alias.join("tmp/Disk.img").exists());

    for (image, repo) in [(&repo, &alias), (&alias, &repo)] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_skugga"));
        command.arg("backup").arg(image.join("tmp/Disk.img"));
        let output = command.arg("--repo").arg(repo).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{image:?}: {output:?}");
        assert!(inside.exists(), "{image:?}");
    }
}

#[test]
fn cli_says_that_a_backup_it_cannot_report_exists() {
    let workspace = Workspace::new();
    let image = workspace.image("disk.img");
    workspace.run([&"init"]).succeeded();
    let (reader, closed) = io::pipe().unwrap();
    drop(reader);

    let mut command = Command::new(env!("CARGO_BIN_EXE_skugga"));
    command.arg("backup").arg(&image).stdout(closed);
    let output = command.arg("--repo").arg(workspace.repo()).output();

    let output = output.unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    let repository = Repository::open(&workspace.repo()).unwrap();
    let id = repository.backups().unwrap().valid[0].id;
    let expected = format!("error: backup {id} was created, but reporting it failed: ");
    let last = stderr.lines().last().unwrap();
    assert!(last.starts_with(&expected), "{stderr}");
    assert_eq!(output.status.code(), Some(1), "{stderr}");
}

fn files_below(directory: &Path) -> usize {
    let Ok(entries) = fs::read_dir(directory) else {
        return 0;
    };
    entries
        .map(|entry| entry.unwrap().path())
        .map(|path| if path.is_dir() { files_below(&path) } else { 1 })
        .sum()
}

#[test]
fn cli_refuses_damaged_image() {
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();
    let good = Image::new(&[noise(1, CHUNK)]).bytes;
    let mut damaged = good.clone();
    damaged[512 + 40] ^= 1;
    let cut_off = good[..good.len() - 40 * 512].to_vec();
    let mut mbr = vec![0; 1 << 20];
    mbr[446 + 4] = 0x83;
    mbr[510..512].copy_from_slice(&[0x55, 0xAA]);
    let cases = [
        ("damaged.img", damaged, "the primary partition table"),
        ("cut.img", cut_off, "partition table is invalid"),
        ("old.img", mbr, "an MBR disk"),
    ];

    for (name, bytes, named) in cases {
        let image = workspace.file(name, &bytes);
        let run = workspace.run([&"backup", &image]);
        assert_code(&run, 1);
        assert!(run.stderr.contains(named), "{name}: {run:?}");
        assert!(run.stderr.contains(name), "{name}: {run:?}");
        assert_eq!(run.stdout, "", "{name}");
        assert_eq!(files_below(&workspace.repo().join("packs")), 0, "{name}");
    }
}
