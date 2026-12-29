//! The built `skugga` binary on image files in temporary directories, from `init` to `prune`
//! (PLAN.md T-62). Flows of single features are in the modules under `support`.

#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "../../skugga-engine/tests/support/links.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod links;
#[path = "../../skugga-engine/tests/support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "../../skugga-engine/tests/support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "../../skugga-engine/tests/support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "../../skugga-engine/tests/support/ntfs_volume.rs"]
mod ntfs_volume;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

#[path = "support/e2e.rs"]
mod e2e;
#[path = "support/flows_backup.rs"]
mod flows_backup;
#[path = "support/flows_locks.rs"]
mod flows_locks;
#[path = "support/flows_recovery.rs"]
mod flows_recovery;
#[path = "support/flows_restore.rs"]
mod flows_restore;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use e2e::{
    NTFS, age_tombstones, assert_code, assert_restores, back_up, disk, files, listed, repository,
};
use support::{CHUNK, Workspace};

fn packs(workspace: &Workspace) -> BTreeSet<PathBuf> {
    files(workspace, "packs").into_iter().collect()
}

#[test]
fn backup_restore_forget_prune_round_trip() {
    let workspace = repository();
    let disks = [1, 2, 3].map(|version| disk(version, 0xDB));
    let mut first_packs = BTreeSet::new();
    let ids = disks.each_ref().map(|disk| {
        let id = back_up(&workspace, &disk.image);
        if first_packs.is_empty() {
            first_packs = packs(&workspace);
        }
        id
    });
    let mut all = ids.to_vec();
    all.sort();
    assert_eq!(listed(&workspace), all);
    for (id, disk) in ids.iter().zip(&disks) {
        assert_restores(&workspace, id, &disk.restored);
        assert_restores(&workspace, &id[..12], &disk.restored);
    }
    let verified = workspace.run([&"verify"]).succeeded();
    assert_eq!(verified.field("backups checked"), "3");

    let [first, second, third] = &ids;
    workspace.run([&"forget", first, &"--yes"]).succeeded();
    forget_left_the_packs_and_prune_removes_them(&workspace, &first_packs);

    let mut kept = vec![second.clone(), third.clone()];
    kept.sort();
    assert_eq!(listed(&workspace), kept);
    for (id, disk) in ids.iter().zip(&disks).skip(1) {
        assert_restores(&workspace, id, &disk.restored);
    }
    let verified = workspace.run([&"verify"]).succeeded();
    assert_eq!(verified.field("backups checked"), "2");
    assert_eq!(verified.stderr, "");
}

/// `dead` holds the packs that only the forgotten backup filled.
fn forget_left_the_packs_and_prune_removes_them(workspace: &Workspace, dead: &BTreeSet<PathBuf>) {
    assert!(!dead.is_empty() && dead.is_subset(&packs(workspace)));
    let before = files(workspace, "");
    workspace.run([&"prune", &"--dry-run"]).succeeded();
    assert_eq!(files(workspace, ""), before);

    let marked = workspace.run([&"prune"]).succeeded();
    // Most of the first pack is dead, so what is left of it moves to a new one.
    assert_eq!(marked.field("repacked packs"), dead.len().to_string());
    assert_eq!(marked.field("bytes freed"), "0");
    assert!(dead.is_subset(&packs(workspace)), "{marked:?}");

    age_tombstones(workspace);
    let swept = workspace.run([&"prune"]).succeeded();
    assert_eq!(swept.field("deleted packs"), dead.len().to_string());
    assert_ne!(swept.field("bytes freed"), "0");
    assert!(packs(workspace).is_disjoint(dead), "{swept:?}");
    assert_eq!(files(workspace, "manifests").len(), 2);
    assert!(files(workspace, "tombstones").is_empty());
}

/// Changes a run of bytes in the middle of a pack, which is in the noise of the data partition. A
/// run is longer than a record header, so it always changes content, in whatever order the threads
/// stored the chunks.
fn damage_chunk(pack: &Path) {
    let mut bytes = fs::read(pack).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle..middle + 256]
        .iter_mut()
        .for_each(|byte| *byte ^= 1);
    fs::write(pack, bytes).unwrap();
}

/// `verify` names every backup, and a restore of one of them does not pass for complete.
fn assert_damage_is_reported(workspace: &Workspace, ids: &[String]) {
    let verified = workspace.run([&"verify"]);
    assert_code(&verified, 3);
    for id in ids {
        let line = format!("affected backup: {id}\n");
        assert!(verified.stdout.contains(&line), "{verified:?}");
    }
    let target = e2e::beside(workspace, "damaged.img");
    let restored = workspace.run([&"restore", &ids[0], &target]);
    assert_code(&restored, 3);
    assert!(restored.stderr.contains("incomplete"), "{restored:?}");
}

#[test]
fn damage_is_found_retired_and_repaired() {
    let workspace = repository();
    let disk = disk(1, 0xDB);
    let mut ids = [(); 2].map(|()| back_up(&workspace, &disk.image));
    ids.sort();
    let [pack] = &files(&workspace, "packs")[..] else {
        panic!("the second backup stored something");
    };
    damage_chunk(pack);

    assert_damage_is_reported(&workspace, &ids);

    let retired = workspace.run([&"verify", &"--retire-damaged"]);
    assert_code(&retired, 3);
    assert!(retired.stdout.contains("retired pack: "), "{retired:?}");
    let third = back_up(&workspace, &disk.image);
    assert_restores(&workspace, &third, &disk.restored);
    // The older backups need the same content, so they are whole again.
    for id in &ids {
        assert_restores(&workspace, id, &disk.restored);
    }
    workspace.run([&"verify"]).succeeded();

    workspace.run([&"prune"]).succeeded();
    age_tombstones(&workspace);
    workspace.run([&"prune"]).succeeded();
    assert!(!pack.exists());
    let clean = workspace.run([&"verify"]).succeeded();
    assert_eq!(clean.stderr, "");
}

#[test]
fn unchanged_and_free_space_changes_store_nothing_new() {
    let workspace = repository();
    let first = disk(1, 0xDB);
    let image = workspace.file("disk.img", &first.image);
    let initial = workspace.run([&"backup", &image]).succeeded();
    // NTFS was understood: no warning, and only its used clusters count.
    assert!(!initial.stderr.contains("warning"), "{initial:?}");
    let used: usize = initial.field("used bytes").parse().unwrap();
    assert!(used < NTFS.len() / 2 + 8 * CHUNK, "{initial:?}");
    assert_eq!(initial.field("reused chunks"), "0");

    for next in [disk(1, 0xDB), disk(1, 0x5E)] {
        let image = workspace.file("disk.img", &next.image);
        let run = workspace.run([&"backup", &image]).succeeded();
        assert_eq!(run.field("new chunks"), "0");
        assert_eq!(run.field("new bytes stored"), "0");
        assert_eq!(run.field("reused chunks"), initial.field("new chunks"));
        assert!(run.stdout.contains("`skugga verify`"), "{run:?}");
        assert_restores(&workspace, run.field("backup"), &first.restored);
    }
    assert_eq!(fs::read(image).unwrap(), disk(1, 0x5E).image);
}
