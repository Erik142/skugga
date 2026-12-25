//! `forget` (repository-maintenance FR-10 to FR-14).

#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../imgtool-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use imgtool_repo::Repository;
use support::{Run, Workspace};

/// A repository with backups that have these labels.
fn workspace_with<const N: usize>(labels: [&str; N]) -> (Workspace, [String; N]) {
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();
    let image = workspace.image("disk.img");
    let backups = labels.map(|label| {
        let run = workspace.run([&"backup", &image, &"--label", &label]);
        run.succeeded().field("backup").to_owned()
    });
    (workspace, backups)
}

/// The ids of all backups, sorted. Those of damaged ones too.
fn manifests(workspace: &Workspace) -> Vec<String> {
    let files = fs::read_dir(workspace.repo().join("manifests")).unwrap();
    let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    let mut ids: Vec<_> = names.map(|name| name.replace(".man", "")).collect();
    ids.sort();
    ids
}

fn assert_code(run: &Run, code: i32) {
    assert_eq!(run.code, Some(code), "{run:?}");
}

#[test]
fn forget_needs_confirmation() {
    let (workspace, [first, second]) = workspace_with(["first", "second"]);
    let mut all = vec![first.clone(), second.clone()];
    all.sort();

    let refused = workspace.run([&"forget", &first]);
    assert_code(&refused, 2);
    assert!(refused.stderr.contains("--yes"), "{refused:?}");
    assert_eq!(refused.stdout, "");
    assert_eq!(manifests(&workspace), all);

    // An answer that does not come from a terminal does not count.
    let mut command = Command::new(env!("CARGO_BIN_EXE_imgtool"));
    command
        .args(["forget", &first, "--repo"])
        .arg(workspace.repo());
    command.stdin(Stdio::piped()).stderr(Stdio::null());
    let mut child = command.spawn().unwrap();
    // Fails if the child has ended without reading it.
    let _ = child.stdin.take().unwrap().write_all(b"yes\n");
    assert_eq!(child.wait().unwrap().code(), Some(2));
    assert_eq!(manifests(&workspace), all);

    let done = workspace.run([&"forget", &first, &"--yes"]).succeeded();
    assert_eq!(done.stdout, format!("deleted backup: {first}\n"));
    assert_eq!(manifests(&workspace), [second]);
}

#[test]
fn backups_are_shown_escaped_before_they_are_deleted() {
    let (workspace, [first, second]) = workspace_with(["a\x1b[2J\nb", "other"]);

    let run = workspace.run([&"forget", &first, &"--yes"]).succeeded();

    let shown = run.stderr.lines().next().unwrap();
    assert!(
        shown.starts_with(&format!("to be deleted: {first}")),
        "{run:?}"
    );
    assert!(shown.ends_with("a\\u{1b}[2J\\nb"), "{run:?}");
    assert_eq!(run.stderr.lines().count(), 1, "{run:?}");
    assert_eq!(manifests(&workspace), [second]);
}

#[test]
fn unknown_or_ambiguous_ids_delete_nothing() {
    let (workspace, [backup]) = workspace_with(["kept"]);
    let last = if backup.ends_with('0') { "1" } else { "0" };
    let similar = format!("{}{last}", &backup[..31]);
    let file = workspace.repo().join(format!("manifests/{similar}.man"));
    fs::write(file, "damaged").unwrap();
    let unknown = if backup.starts_with('0') { "1" } else { "0" }.repeat(32);
    let before = manifests(&workspace);

    for wrong in [&unknown, &backup[..31], "abc", "xyz1"] {
        let run = workspace.run([&"forget", &backup, &wrong, &"--yes"]);
        assert_code(&run, 2);
        assert_eq!(run.stdout, "", "{wrong}");
        assert_eq!(manifests(&workspace), before, "{wrong}");
    }
    let missing = workspace.run([&"forget", &"--yes"]);
    assert_code(&missing, 2);
}

#[test]
fn damaged_backup_is_forgotten_by_its_whole_id_only() {
    let (workspace, [damaged, intact]) = workspace_with(["damaged", "intact"]);
    let file = workspace.repo().join(format!("manifests/{damaged}.man"));
    fs::write(file, "damaged").unwrap();

    let refused = workspace.run([&"forget", &&damaged[..31], &"--yes"]);
    assert_code(&refused, 2);
    assert!(refused.stderr.contains(&damaged), "{refused:?}");
    assert_eq!(manifests(&workspace).len(), 2);

    // Given twice, it counts once.
    let run = workspace.run([&"forget", &damaged, &damaged, &"--yes"]);
    assert!(run.stderr.contains("  damaged  "), "{run:?}");
    assert_eq!(run.succeeded().stdout.lines().count(), 1);
    assert_eq!(manifests(&workspace), [intact]);
}

/// The session and the reader belong to this process, so to another one than the command.
#[test]
fn forget_is_refused_while_the_repository_is_used() {
    let (workspace, [backup]) = workspace_with(["used"]);
    let repository = Repository::open(&workspace.repo()).unwrap();
    let expect_locked = || {
        let start = Instant::now();
        let run = workspace.run([&"forget", &backup, &"--yes"]);
        assert_code(&run, 4);
        assert!(start.elapsed() < Duration::from_secs(1), "{run:?}");
        assert_eq!(manifests(&workspace), std::slice::from_ref(&backup));
    };

    let session = repository.start_session(&Default::default()).unwrap();
    expect_locked();
    drop(session);
    let reader = repository.reader().unwrap();
    expect_locked();
    drop(reader);

    workspace.run([&"forget", &backup, &"--yes"]).succeeded();
}
