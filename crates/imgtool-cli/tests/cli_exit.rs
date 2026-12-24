//! Exit codes, the notice about reused chunks and refused images (image-backup FR-16, FR-18,
//! BR-03).

#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../imgtool-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

use std::fs;
use std::path::Path;

use images::{Image, noise};
use imgtool_repo::Repository;
use imgtool_repo::session::SessionOptions;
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
        assert!(!text.contains("imgtool verify"), "{first:?}");
    }
    let notice = "reused chunks were not read again: 3; `imgtool verify` checks them\n";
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
    // Named by the notice about reused chunks, but not there yet.
    assert_code(&workspace.run([&"verify"]), 2);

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
