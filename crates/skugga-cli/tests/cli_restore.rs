//! `restore` (image-restore FR-15, FR-18 to FR-20).

#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
mod images;
#[path = "../../skugga-engine/tests/support/links.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod links;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

use std::fs::File;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io};

use images::{Image, SECTOR, noise};
use skugga_repo::storage::{LocalStorage, LockMode, LockName, Storage};
use support::{CHUNK, Run, Workspace};

const RESERVED: [u8; 16] = *b"\x16\xE3\xC9\xE3\x5C\x0B\xB8\x4D\x81\x7D\xF9\x2D\xF0\x02\x15\xAE";
/// Bytes of both partition tables.
const TABLES: usize = (34 + 33) * SECTOR;

/// A repository with a backup of one partition of three chunks.
struct Backup {
    workspace: Workspace,
    id: String,
    /// What a restored image holds.
    image: Vec<u8>,
}

impl Backup {
    fn new() -> Self {
        let workspace = Workspace::new();
        workspace
            .run([&"init", &"--chunk-size", &"65536"])
            .succeeded();
        let mut image = Image::new(&[noise(1, 3 * CHUNK)]);
        let id = back_up(&workspace, &image.bytes);
        // The builder fills the gap after the partition, which is not stored.
        let end = image.partitions[0].end;
        image.bytes[end..][..3 * SECTOR].fill(0);
        Self {
            workspace,
            id,
            image: image.bytes,
        }
    }

    fn target(&self) -> PathBuf {
        self.workspace.repo().with_file_name("restored.img")
    }

    fn restore(&self, backup: &str) -> Run {
        self.workspace.run([&"restore", &backup, &self.target()])
    }

    fn overwrite(&self, target: &Path) -> Run {
        self.workspace
            .run([&"restore", &self.id, &target, &"--overwrite"])
    }
}

fn back_up(workspace: &Workspace, image: &[u8]) -> String {
    let image = workspace.file("disk.img", image);
    let backup = workspace.run([&"backup", &image]).succeeded();
    backup.field("backup").to_owned()
}

fn assert_refused(run: &Run, code: i32, case: &str) {
    assert_eq!(run.code, Some(code), "{case}: {run:?}");
    assert_eq!(run.stdout, "", "{case}");
    assert!(run.stderr.starts_with("error: "), "{case}: {run:?}");
    assert!(!run.stderr.contains("incomplete"), "{case}: {run:?}");
}

#[test]
fn cli_restores_by_unique_prefix() {
    let backup = Backup::new();
    let other = back_up(&backup.workspace, &Image::new(&[noise(2, CHUNK)]).bytes);
    // Ids are random, so they can have more than four digits in common.
    let digits = backup.id.chars().zip(other.chars());
    let unique = digits.take_while(|(a, b)| a == b).count().max(3) + 1;
    let prefix = &backup.id[..unique];

    for id in [&backup.id, prefix, &prefix.to_uppercase()] {
        let run = backup.restore(id).succeeded();
        assert!(fs::read(backup.target()).unwrap() == backup.image, "{id}");
        assert_eq!(run.field("restored"), backup.id);
        fs::remove_file(backup.target()).unwrap();
    }

    // Another id that starts the same. That its manifest is damaged makes no difference.
    let last = if backup.id.ends_with('0') { "1" } else { "0" };
    let similar = format!("{}{last}", &backup.id[..31]);
    let manifests = backup.workspace.repo().join("manifests");
    fs::write(manifests.join(format!("{similar}.man")), "damaged").unwrap();
    let ambiguous = &backup.id[..31];
    let unknown = if prefix.starts_with('0') { "1" } else { "0" }.repeat(32);
    let too_long = format!("{}0", backup.id);
    for refused in [
        ambiguous,
        &backup.id[..3],
        &unknown,
        &too_long,
        "wxyz",
        "ab cd",
        "",
    ] {
        let run = backup.restore(refused);
        assert_refused(&run, 2, refused);
        assert!(!backup.target().exists(), "{refused}");
        for id in [&backup.id, &similar] {
            let is_listed = run.stderr.contains(id);
            // The message repeats what was given.
            let expected = refused == ambiguous || refused.contains(id);
            assert_eq!(is_listed, expected, "{refused}: {run:?}");
        }
    }

    assert_refused(&backup.restore(&similar), 3, "damaged");
    assert!(!backup.target().exists());
}

#[test]
fn cli_reports_partitions_without_content() {
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();
    let parts = [([1; 16], noise(1, CHUNK)), (RESERVED, noise(2, CHUNK))];
    let id = back_up(&workspace, &Image::with_types(SECTOR, &parts).bytes);
    let target = workspace.repo().with_file_name("restored.img");

    let run = workspace.run([&"restore", &id, &target]).succeeded();

    let unstored: Vec<_> = run
        .stdout
        .lines()
        .filter(|line| line.contains("without content"))
        .collect();
    // The image builder calls it so.
    let expected = "partition 2 was recorded without content and reads as zeros: partition 2";
    assert_eq!(unstored, [expected], "{run:?}");
}

#[test]
fn cli_says_target_is_incomplete() {
    let backup = Backup::new();
    let pack = damage_first_chunk(&backup.workspace.repo().join("packs"));

    let run = backup.restore(&backup.id);

    assert_eq!(run.code, Some(3), "{run:?}");
    assert_eq!(run.stdout, "");
    let error = run.stderr.lines().last().unwrap();
    let target = backup.target();
    assert!(target.exists());
    for part in [
        target.to_str().unwrap(),
        "the target is incomplete and not usable",
        pack.file_name().unwrap().to_str().unwrap(),
    ] {
        assert!(error.contains(part), "{part}: {run:?}");
    }
}

/// Changes a byte of the first blob in the only pack below a directory. Returns the pack.
fn damage_first_chunk(directory: &Path) -> PathBuf {
    let mut path = directory.to_owned();
    while path.is_dir() {
        let mut entries = fs::read_dir(&path).unwrap();
        path = entries.next().unwrap().unwrap().path();
    }
    let mut bytes = fs::read(&path).unwrap();
    bytes[1000] ^= 1;
    fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn errors_before_the_first_change_leave_the_target() {
    let backup = Backup::new();
    let target = backup.target();
    let link = target.with_file_name("link");
    links::symlink(backup.workspace.repo(), &link).unwrap();
    let mut inside = vec![backup.workspace.repo().join("new"), link.join("new")];
    let junction = target.with_file_name("junction");
    let junction = links::junction(&backup.workspace.repo(), &junction);
    inside.extend(junction.map(|it| it.join("new")));
    for inside in inside {
        let case = inside.display().to_string();
        assert_refused(&backup.overwrite(&inside), 2, &case);
        assert!(!inside.exists(), "{case}");
    }
    fs::write(&target, "precious").unwrap();

    assert_refused(&backup.restore(&backup.id), 2, "exists");

    let storage = LocalStorage::new(backup.workspace.repo());
    let lock = storage.lock(LockName::Readers, LockMode::Exclusive);
    let pruning = lock.unwrap().unwrap();
    assert_refused(&backup.overwrite(&target), 4, "locked");
    drop(pruning);
    assert_eq!(fs::read(&target).unwrap(), b"precious");

    backup.overwrite(&target).succeeded();
    assert!(fs::read(&target).unwrap() == backup.image);
}

#[test]
fn restore_shows_its_report_and_progress() {
    let backup = Backup::new();

    let run = backup.restore(&backup.id).succeeded();

    let names = run.stdout.lines().map(|line| line.split(": ").next());
    let names: Vec<_> = names.map(Option::unwrap).collect();
    assert_eq!(names, ["restored", "bytes written", "duration"], "{run:?}");
    let written = (3 * CHUNK + TABLES).to_string();
    assert_eq!(run.field("bytes written"), written);
    let duration = run.field("duration").strip_suffix(" s").unwrap();
    duration.parse::<f64>().unwrap();

    let total = 3 * CHUNK;
    for phase in ["checking", "writing"] {
        let last = format!("progress: {phase} 100% ({total} of {total} bytes)");
        let count = run.stderr.lines().filter(|line| *line == last).count();
        assert_eq!(count, 1, "{phase}: {run:?}");
    }
    let is_progress = |line: &str| line.starts_with("progress: ");
    assert!(run.stderr.lines().all(is_progress), "{run:?}");
    assert!(!run.stderr.contains("new bytes"), "{run:?}");
}

#[test]
fn cli_says_that_a_restore_it_cannot_report_is_complete() {
    let backup = Backup::new();
    let (reader, closed) = io::pipe().unwrap();
    drop(reader);

    let mut command = Command::new(env!("CARGO_BIN_EXE_skugga"));
    command.arg("restore").arg(&backup.id).arg(backup.target());
    command.arg("--repo").arg(backup.workspace.repo());
    let output = command.stdout(closed).output().unwrap();

    let stderr = String::from_utf8(output.stderr).unwrap();
    let last = stderr.lines().last().unwrap();
    let expected = "error: the backup was restored, but reporting it failed: ";
    assert!(last.starts_with(expected), "{stderr}");
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(fs::read(backup.target()).unwrap() == backup.image);
}

#[test]
fn cli_refuses_a_target_that_another_restore_writes() {
    let backup = Backup::new();
    let target = backup.target();
    fs::write(&target, "other").unwrap();
    let other = File::options().write(true).open(&target).unwrap();
    other.lock().unwrap();

    let run = backup.overwrite(&target);

    assert_refused(&run, 2, "in use");
    assert!(run.stderr.contains("the target is in use"), "{run:?}");
    // Windows lets nobody else read a file while it is locked.
    drop(other);
    assert_eq!(fs::read(&target).unwrap(), b"other");
    backup.overwrite(&target).succeeded();
}

#[test]
fn cli_names_the_operation_that_failed() {
    let backup = Backup::new();
    let target = backup.target();
    fs::write(&target, "precious").unwrap();
    let mut read_only = fs::metadata(&target).unwrap().permissions();
    #[cfg(unix)]
    read_only.set_mode(0o400);
    #[cfg(windows)]
    read_only.set_readonly(true);
    fs::set_permissions(&target, read_only).unwrap();
    if File::options().write(true).open(&target).is_ok() {
        println!("NOT APPLICABLE: this user may write everything");
        return;
    }

    let run = backup.overwrite(&target);

    assert_refused(&run, 1, "read-only");
    assert!(
        run.stderr.contains(": opening the target failed: "),
        "{run:?}"
    );
    assert!(!run.stderr.contains("offset"), "{run:?}");
}
