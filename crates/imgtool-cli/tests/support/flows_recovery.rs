//! Getting back to a working repository after files were lost or damaged, or a run was killed.

use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use crate::e2e::{assert_code, assert_restores, back_up, damage, disk, files, listed, repository};
use crate::support::Workspace;

#[test]
fn lost_and_damaged_indexes_are_rebuilt() {
    for is_lost in [true, false] {
        let workspace = repository();
        let disk = disk(1, 0xDB);
        let id = back_up(&workspace, &disk.image);
        let [index] = &files(&workspace, "index")[..] else {
            panic!("one index file");
        };
        match is_lost {
            true => fs::remove_file(index).unwrap(),
            false => damage(index, 40),
        }
        assert_code(&workspace.run([&"verify"]), 3);

        let rebuilt = workspace.run([&"rebuild-index"]).succeeded();

        assert_eq!(rebuilt.field("indexed packs"), "1");
        workspace.run([&"verify"]).succeeded();
        assert_restores(&workspace, &id, &disk.restored);
    }
}

#[test]
fn damaged_manifest_stops_prune_until_the_backup_is_forgotten() {
    let workspace = repository();
    let disks = [1, 2].map(|version| disk(version, 0xDB));
    let [lost, kept] = disks
        .each_ref()
        .map(|disk| back_up(&workspace, &disk.image));
    let manifest = workspace.repo().join(format!("manifests/{lost}.man"));
    damage(&manifest, 40);

    let list = workspace.run([&"list"]);
    assert_code(&list, 3);
    assert!(list.stdout.starts_with(&kept), "{list:?}");
    assert_code(&workspace.run([&"verify"]), 3);
    let stopped = workspace.run([&"prune"]);
    assert_code(&stopped, 3);
    assert!(stopped.stderr.contains("forget that backup"), "{stopped:?}");
    assert_restores(&workspace, &kept, &disks[1].restored);

    workspace.run([&"forget", &lost, &"--yes"]).succeeded();

    assert_eq!(listed(&workspace), std::slice::from_ref(&kept));
    workspace.run([&"prune"]).succeeded();
    workspace.run([&"verify"]).succeeded();
    assert_restores(&workspace, &kept, &disks[1].restored);
}

/// Where it is killed depends on timing; what must hold afterwards does not.
#[test]
fn killed_backup_does_not_block_the_next_run() {
    let workspace = repository();
    let first = disk(1, 0xDB);
    let kept = back_up(&workspace, &first.image);
    let second = disk(2, 0xDB);
    kill_during_backup(&workspace, &second.image);

    // It may have finished before it was killed.
    assert!(listed(&workspace).contains(&kept));
    workspace.run([&"verify"]).succeeded();
    let id = back_up(&workspace, &second.image);
    workspace.run([&"prune"]).succeeded();
    workspace.run([&"verify"]).succeeded();
    assert_restores(&workspace, &kept, &first.restored);
    assert_restores(&workspace, &id, &second.restored);
}

/// Kills the process once it reports progress.
fn kill_during_backup(workspace: &Workspace, image: &[u8]) {
    let image = workspace.file("disk.img", image);
    let mut command = Command::new(env!("CARGO_BIN_EXE_imgtool"));
    command.arg("backup").arg(image);
    command.arg("--repo").arg(workspace.repo());
    command.stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let line = lines.next().unwrap().unwrap();
    assert!(line.starts_with("progress: "), "{line}");
    child.kill().unwrap();
    child.wait().unwrap();
}
