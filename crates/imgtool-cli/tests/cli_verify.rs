//! `verify` (repository-maintenance FR-01, FR-04 to FR-06, BR-05).

#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../imgtool-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io};

use imgtool_repo::storage::{LocalStorage, LockMode, LockName, Storage};
use support::{Run, Workspace};

/// A repository with two backups of the same image of three chunks.
fn workspace_with_two_backups() -> (Workspace, [String; 2]) {
    let workspace = Workspace::new();
    workspace
        .run([&"init", &"--chunk-size", &"65536"])
        .succeeded();
    let image = workspace.image("disk.img");
    let backups = [(); 2].map(|()| {
        let run = workspace.run([&"backup", &image]).succeeded();
        run.field("backup").to_owned()
    });
    (workspace, backups)
}

/// All packs, with those that hold chunks first.
fn packs(workspace: &Workspace) -> Vec<PathBuf> {
    let directories = fs::read_dir(workspace.repo().join("packs")).unwrap();
    let files = directories.flat_map(|dir| fs::read_dir(dir.unwrap().path()).unwrap());
    let mut packs: Vec<_> = files.map(|file| file.unwrap().path()).collect();
    packs.sort_by_key(|path| std::cmp::Reverse(fs::metadata(path).unwrap().len()));
    packs
}

/// Changes a byte that is part of the first chunk in a pack, or of the content of another file.
fn damage(path: &Path) {
    let mut bytes = fs::read(path).unwrap();
    let position = bytes.len().min(2000) / 2;
    bytes[position] ^= 1;
    fs::write(path, bytes).unwrap();
}

fn lines_with<'a>(run: &'a Run, start: &str) -> Vec<&'a str> {
    let lines = run.stdout.lines().filter(|line| line.starts_with(start));
    lines.collect()
}

#[test]
fn verify_reads_the_chunks_that_the_backup_did_not() {
    let (workspace, _) = workspace_with_two_backups();
    let notice = "reused chunks were not read again: 3; `imgtool verify` checks them";
    let again = workspace.run([&"backup", &workspace.image("disk.img")]);
    assert!(again.stdout.contains(notice), "{again:?}");

    let run = workspace.run([&"verify"]).succeeded();

    assert_eq!(run.stderr, "");
    assert_eq!(run.field("backups checked"), "3");
    // The three chunks and their map.
    assert_eq!(run.field("blobs read"), "4");
    let bytes: u64 = run.field("bytes read").parse().unwrap();
    assert!(bytes > 3 * 65536, "{bytes}");
    assert_eq!(run.stdout.lines().count(), 3, "{run:?}");
}

#[test]
fn verify_names_the_damaged_pack_and_all_affected_backups() {
    let (workspace, mut backups) = workspace_with_two_backups();
    let pack = &packs(&workspace)[0];
    damage(pack);

    let run = workspace.run([&"verify"]);

    assert_eq!(run.code, Some(3), "{run:?}");
    let damaged = lines_with(&run, "damaged  packs/");
    let name = pack.file_name().unwrap().to_str().unwrap();
    assert!(damaged.len() == 1 && damaged[0].contains(name), "{run:?}");
    backups.sort();
    let affected = backups.map(|backup| format!("affected backup: {backup}"));
    assert_eq!(lines_with(&run, "affected"), affected);
    assert_eq!(run.field("blobs read"), "4");
    let error = "error: the repository has damaged objects: 1\n";
    assert_eq!(run.stderr, error);
}

#[test]
fn verify_fails_without_a_repository_or_while_files_are_removed() {
    let workspace = Workspace::new();
    let run = workspace.run([&"verify"]);
    assert_eq!(run.code, Some(3), "{run:?}");
    assert!(run.stderr.contains("cannot verify"), "{run:?}");

    let (workspace, _) = workspace_with_two_backups();
    let storage = LocalStorage::new(workspace.repo());
    let lock = storage.lock(LockName::Readers, LockMode::Exclusive);
    let removing = lock.unwrap().unwrap();
    let run = workspace.run([&"verify"]);
    assert_eq!(run.code, Some(4), "{run:?}");
    assert_eq!(run.stdout, "");
    drop(removing);

    // A running backup does not matter.
    let _writing = storage
        .lock(LockName::Writer, LockMode::Exclusive)
        .unwrap()
        .unwrap();
    workspace.run([&"verify"]).succeeded();
}

#[test]
fn damaged_copy_with_an_intact_one_is_a_warning() {
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();
    let image = workspace.image("disk.img");
    workspace.run([&"backup", &image]).succeeded();
    // Without the first index, everything is stored again.
    let index = workspace.repo().join("index");
    let hidden = workspace.repo().join("hidden");
    fs::rename(&index, &hidden).unwrap();
    workspace.run([&"backup", &image]).succeeded();
    for file in fs::read_dir(&hidden).unwrap() {
        let file = file.unwrap();
        fs::rename(file.path(), index.join(file.file_name())).unwrap();
    }
    let packs = packs(&workspace);
    assert_eq!(packs.len(), 2);
    damage(&packs[0]);

    let run = workspace.run([&"verify"]).succeeded();

    let name = packs[0].file_name().unwrap().to_str().unwrap();
    assert!(run.stderr.starts_with("warning: packs/"), "{run:?}");
    assert!(run.stderr.contains(name), "{run:?}");
    assert_eq!(run.stderr.lines().count(), 1, "{run:?}");
    assert!(!run.stdout.contains("damaged"), "{run:?}");

    damage(&packs[1]);
    assert_eq!(workspace.run([&"verify"]).code, Some(3));
}

#[test]
fn quick_verify_says_that_content_was_not_checked() {
    let (workspace, backups) = workspace_with_two_backups();
    let pack = &packs(&workspace)[0];
    damage(pack);

    let quick = workspace.run([&"verify", &"--quick"]).succeeded();
    let last = quick.stdout.lines().last().unwrap();
    assert!(last.starts_with("content was not checked"), "{quick:?}");
    assert_eq!(quick.field("blobs read"), "1");
    let full = workspace.run([&"verify"]);
    assert!(!full.stdout.contains("not checked"), "{full:?}");

    fs::remove_file(pack).unwrap();
    let quick = workspace.run([&"verify", &backups[0], &"--quick"]);
    assert_eq!(quick.code, Some(3), "{quick:?}");
    assert_eq!(lines_with(&quick, "damaged  packs/").len(), 1, "{quick:?}");
    let affected = [format!("affected backup: {}", backups[0])];
    assert_eq!(lines_with(&quick, "affected"), affected);
    assert!(quick.stdout.contains("content was not checked"));
}

#[test]
fn chosen_backups_are_found_by_the_start_of_their_ids() {
    let (workspace, [damaged, intact]) = workspace_with_two_backups();
    let manifests = workspace.repo().join("manifests");
    // Ids are random, so they can have more than four digits in common.
    let digits = damaged.chars().zip(intact.chars());
    let unique = digits.take_while(|(a, b)| a == b).count().max(3) + 1;
    let run = workspace.run([&"verify", &&intact[..unique]]).succeeded();
    assert_eq!(run.field("backups checked"), "1");

    damage(&manifests.join(format!("{damaged}.man")));
    let last = if intact.ends_with('0') { "1" } else { "0" };
    let similar = format!("{}{last}", &intact[..31]);
    let unknown = if intact.starts_with('0') { "1" } else { "0" }.repeat(32);
    for (backup, code) in [
        (&damaged[..], 3),
        (&damaged[..unique], 2),
        (&damaged[..31], 2),
        // The manifest of the other backup is checked as well.
        (&intact[..], 3),
        (&unknown, 2),
        (&similar, 2),
        ("abc", 2),
    ] {
        let run = workspace.run([&"verify", &backup]);
        assert_eq!(run.code, Some(code), "{backup}: {run:?}");
        assert_eq!(run.stdout.is_empty(), code == 2, "{backup}: {run:?}");
    }
    let run = workspace.run([&"verify", &&damaged[..unique]]);
    assert!(run.stderr.contains(&damaged), "{run:?}");

    fs::write(manifests.join(format!("{similar}.man")), "damaged").unwrap();
    let ambiguous = workspace.run([&"verify", &damaged, &&intact[..31]]);
    assert_eq!(ambiguous.code, Some(2), "{ambiguous:?}");
    assert_eq!(ambiguous.stdout, "");
}

#[test]
fn retired_packs_are_named_and_replaced_by_the_next_backup() {
    let (workspace, _) = workspace_with_two_backups();
    let pack = &packs(&workspace)[0];
    damage(pack);
    let tombstone = workspace.repo().join("tombstones");
    fs::create_dir(&tombstone).unwrap();
    let damaged = format!("{}.tomb", "07".repeat(16));
    fs::write(tombstone.join(&damaged), b"damaged").unwrap();

    let run = workspace.run([&"verify", &"--retire-damaged"]);

    // The damage is still there for the backups that exist.
    assert_eq!(run.code, Some(3), "{run:?}");
    let name = pack.file_stem().unwrap().to_str().unwrap();
    assert_eq!(
        lines_with(&run, "retired pack: "),
        [format!("retired pack: {name}")]
    );
    let deleted = format!("deleted damaged file: tombstones/{damaged}");
    assert_eq!(lines_with(&run, "deleted"), [deleted]);
    let last = run.stdout.lines().last().unwrap();
    assert!(last.contains("back up again"), "{run:?}");
    assert_eq!(fs::read_dir(&tombstone).unwrap().count(), 1);

    let backup = workspace.run([&"backup", &workspace.image("disk.img")]);
    assert_eq!(backup.succeeded().field("new chunks"), "3");
    // The damaged copy is no longer needed.
    let again = workspace.run([&"verify", &"--retire-damaged"]).succeeded();
    assert!(!again.stdout.contains("retired"), "{again:?}");
}

#[test]
fn retiring_needs_everything_to_be_read_and_the_writer_lock() {
    let (workspace, backups) = workspace_with_two_backups();
    damage(&packs(&workspace)[0]);
    let tombstones = workspace.repo().join("tombstones");
    for arguments in ["--quick", &backups[0]] {
        let run = workspace.run([&"verify", &"--retire-damaged", &arguments]);
        assert_eq!(run.code, Some(2), "{arguments}: {run:?}");
        assert_eq!(run.stdout, "", "{arguments}");
    }
    let storage = LocalStorage::new(workspace.repo());
    let lock = storage.lock(LockName::Writer, LockMode::Exclusive);
    let _writing = lock.unwrap().unwrap();
    let run = workspace.run([&"verify", &"--retire-damaged"]);
    assert_eq!(run.code, Some(4), "{run:?}");
    assert!(!tombstones.exists());
}

#[test]
fn retired_packs_that_cannot_be_reported_are_not_denied() {
    for is_damaged in [true, false] {
        let (workspace, _) = workspace_with_two_backups();
        if is_damaged {
            damage(&packs(&workspace)[0]);
        }
        let (reader, closed) = io::pipe().unwrap();
        drop(reader);

        let mut command = Command::new(env!("CARGO_BIN_EXE_imgtool"));
        command.args(["verify", "--retire-damaged"]).stdout(closed);
        let output = command.arg("--repo").arg(workspace.repo()).output();

        let output = output.unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        // Damage outranks the report that could not be written (BR-05).
        let code = if is_damaged { 3 } else { 1 };
        assert_eq!(output.status.code(), Some(code), "{stderr}");
        assert_eq!(workspace.repo().join("tombstones").exists(), is_damaged);
        let says_so = stderr.contains("damaged packs were retired");
        assert_eq!(says_so, is_damaged, "{stderr}");
        assert_eq!(stderr.contains("cannot verify"), !is_damaged, "{stderr}");
    }
}
