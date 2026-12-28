//! `prune` and `rebuild-index` (repository-maintenance FR-22 to FR-26, BR-05, BR-06).

#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use images::{Image, noise};
use skugga_format::blob::RECORD_HEADER_LEN;
use skugga_format::header::{self, HEADER_LEN, TRAILER_LEN};
use skugga_repo::storage::{LocalStorage, LockMode, LockName, Storage};
use support::{CHUNK, Run, Workspace};

const RULE: &str = "72 hours";

/// Backs up an image whose content depends on the seed, and returns the id.
fn back_up(workspace: &Workspace, seed: u64) -> String {
    let image = Image::new(&[noise(seed, 3 * CHUNK)]).bytes;
    let image = workspace.file("disk.img", &image);
    let run = workspace.run([&"backup", &image]).succeeded();
    run.field("backup").to_owned()
}

/// A repository with one pack for each of these seeds, and the backups.
fn workspace_with<const N: usize>(seeds: [u64; N]) -> (Workspace, [String; N]) {
    let workspace = Workspace::new();
    workspace
        .run([&"init", &"--chunk-size", &"65536"])
        .succeeded();
    let backups = seeds.map(|seed| back_up(&workspace, seed));
    (workspace, backups)
}

fn forget(workspace: &Workspace, backup: &str) {
    workspace.run([&"forget", &backup, &"--yes"]).succeeded();
}

/// The files in a directory of the repository and those below it, sorted.
fn files(workspace: &Workspace, directory: &str) -> Vec<PathBuf> {
    let mut files = files_below(&workspace.repo().join(directory));
    files.sort();
    files
}

fn files_below(directory: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(directory).into_iter().flatten();
    let paths = entries.map(|entry| entry.unwrap().path());
    let files = paths.flat_map(|path| match path.is_dir() {
        true => files_below(&path),
        false => vec![path],
    });
    files.collect()
}

fn size_of(files: &[PathBuf]) -> String {
    let sizes = files.iter().map(|path| fs::metadata(path).unwrap().len());
    sizes.sum::<u64>().to_string()
}

fn age_tombstones(workspace: &Workspace) {
    let long_ago = SystemTime::now() - Duration::from_secs(73 * 3600);
    for path in files(workspace, "tombstones") {
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(long_ago).unwrap();
    }
}

/// Changes a byte that is part of the first chunk in a pack, or of the content of another file.
fn damage(path: &Path) {
    let mut bytes = fs::read(path).unwrap();
    let position = bytes.len().min(2000) / 2;
    bytes[position] ^= 1;
    fs::write(path, bytes).unwrap();
}

fn assert_code(run: &Run, code: i32) {
    assert_eq!(run.code, Some(code), "{run:?}");
}

fn assert_says(text: &str, expected: &[&str]) {
    for expected in expected {
        assert!(text.contains(expected), "no {expected:?} in {text}");
    }
}

#[test]
fn cli_maintenance_reports() {
    let (workspace, [first, _]) = workspace_with([1, 2]);
    forget(&workspace, &first);
    fs::remove_file(&files(&workspace, "index")[0]).unwrap();

    let rebuilt = workspace.run([&"rebuild-index"]).succeeded();
    assert_eq!(rebuilt.field("indexed packs"), "2");
    let verified = workspace.run([&"verify"]).succeeded();
    assert_eq!(verified.field("backups checked"), "1");
    let marked = workspace.run([&"prune"]).succeeded();

    let packs = files(&workspace, "packs");
    assert_eq!(packs.len(), 2);
    let counts = |run: &Run| {
        let fields = ["retired packs", "deleted packs", "repacked packs"];
        fields.map(|name| run.field(name).to_owned())
    };
    assert_eq!(counts(&marked), ["1", "0", "0"]);
    assert_eq!(marked.field("bytes freed"), "0");
    let waiting = marked.field("bytes waiting").to_owned();
    assert!(
        packs
            .iter()
            .any(|pack| size_of(std::slice::from_ref(pack)) == waiting)
    );
    assert_says(&marked.stdout, &[RULE, "another `skugga prune`"]);
    assert_eq!(marked.stderr, "");

    age_tombstones(&workspace);
    let pruned = workspace.run([&"prune"]).succeeded();
    assert_eq!(counts(&pruned), ["0", "1", "0"]);
    assert_eq!(pruned.field("bytes freed"), waiting);
    assert_eq!(pruned.field("bytes waiting"), "0");
    assert!(!pruned.stdout.contains(RULE), "{pruned:?}");
    assert_eq!(files(&workspace, "packs").len(), 1);
}

#[test]
fn dry_run_prints_what_prune_prints() {
    let (workspace, [first, _]) = workspace_with([1, 2]);
    forget(&workspace, &first);
    for _ in 0..2 {
        let before = files(&workspace, "");

        let planned = workspace.run([&"prune", &"--dry-run"]).succeeded();

        assert_eq!(files(&workspace, ""), before);
        let (notice, planned) = planned.stdout.split_once('\n').unwrap();
        assert_says(notice, &["dry run", "nothing was changed"]);
        let pruned = workspace.run([&"prune"]).succeeded();
        assert_eq!(planned, pruned.stdout);
        age_tombstones(&workspace);
    }
    assert_eq!(files(&workspace, "packs").len(), 1);
}

#[test]
fn prune_says_why_it_did_nothing() {
    let (workspace, [first, second]) = workspace_with([1, 2]);
    forget(&workspace, &first);
    workspace.run([&"prune"]).succeeded();
    age_tombstones(&workspace);
    let storage = LocalStorage::new(workspace.repo());
    let lock = storage.lock(LockName::Readers, LockMode::Shared);
    let reading = lock.unwrap().unwrap();
    let skipped = workspace.run([&"prune"]).succeeded();
    assert_says(&skipped.stdout, &["nothing was deleted", "reading", RULE]);
    assert_eq!(files(&workspace, "packs").len(), 2);
    drop(reading);

    forget(&workspace, &second);
    let without = workspace.run([&"prune"]).succeeded();
    assert_says(&without.stdout, &["nothing was pruned", "no backups"]);
    assert_eq!(without.stdout.lines().count(), 1);
    assert_eq!(files(&workspace, "packs").len(), 2);
}

#[test]
fn stopped_prune_names_object_backup_and_remedy() {
    let (workspace, [backup]) = workspace_with([1]);
    let manifest = &files(&workspace, "manifests")[0];
    let index = &files(&workspace, "index")[0];
    let stop = |path: &Path, change: &dyn Fn(&Path), code: i32, expected: &[&str]| {
        let intact = fs::read(path).unwrap();
        change(path);
        let run = workspace.run([&"prune"]);
        assert_code(&run, code);
        assert_eq!(run.stdout, "");
        let name = path.file_name().unwrap().to_str().unwrap();
        assert_says(
            &run.stderr,
            &[&["nothing was pruned", name], expected].concat(),
        );
        fs::write(path, intact).unwrap();
    };
    stop(manifest, &damage, 3, &[&backup, "forget that backup"]);
    let newer = |path: &Path| raise_major_version(path);
    stop(manifest, &newer, 1, &[&backup, "use a newer version"]);
    stop(index, &damage, 3, &["rebuild the index"]);
    let pack = &files(&workspace, "packs")[0];
    let truncate = |path: &Path| fs::write(path, "too short").unwrap();
    let advice = ["back up the source again", "otherwise forget that backup"];
    stop(pack, &truncate, 3, &advice);
    fs::remove_file(index).unwrap();
    let run = workspace.run([&"prune"]);
    assert_code(&run, 3);
    assert_says(&run.stderr, &["blob ", &backup, "rebuild the index"]);
}

fn raise_major_version(path: &Path) {
    let mut file = fs::read(path).unwrap();
    file.truncate(file.len() - TRAILER_LEN);
    file[8] += 1;
    header::seal(&mut file);
    fs::write(path, file).unwrap();
}

#[test]
fn commands_fail_while_a_backup_runs() {
    let (workspace, _) = workspace_with([1]);
    let storage = LocalStorage::new(workspace.repo());
    let lock = storage.lock(LockName::Writer, LockMode::Exclusive);
    let _writing = lock.unwrap().unwrap();
    for command in [&["prune", "--dry-run"][..], &["prune"], &["rebuild-index"]] {
        let run = match command {
            [name] => workspace.run([name]),
            _ => workspace.run([&command[0], &command[1]]),
        };
        assert_code(&run, 4);
        assert_eq!(run.stdout, "", "{command:?}");
        assert_says(
            &run.stderr,
            &["locked", &workspace.repo().to_string_lossy()],
        );
    }
}

#[test]
fn prune_reports_a_tombstone_that_cannot_be_used() {
    let (workspace, _) = workspace_with([1]);
    let tombstones = workspace.repo().join("tombstones");
    fs::create_dir_all(&tombstones).unwrap();
    let name = format!("tombstones/{}.tomb", "07".repeat(16));
    fs::write(workspace.repo().join(&name), "damaged").unwrap();

    let run = workspace.run([&"prune"]);

    assert_code(&run, 3);
    let damaged = format!("damaged  {name}  ");
    assert_says(&run.stdout, &[&damaged, "verify --retire-damaged"]);
    assert_eq!(run.field("bytes waiting"), "0");
    assert_eq!(files(&workspace, "tombstones").len(), 1);
}

/// Changes a byte of each of the three chunks in a pack, whose order depends on the threads that
/// compressed them. The map is stored after them.
fn damage_chunks(pack: &Path) {
    let mut bytes = fs::read(pack).unwrap();
    for chunk in 0..3 {
        bytes[HEADER_LEN + RECORD_HEADER_LEN + chunk * (RECORD_HEADER_LEN + CHUNK)] ^= 1;
    }
    fs::write(pack, bytes).unwrap();
}

/// Stores the content of the backup a second time, and damages the pack that prune relies on.
/// With `both`, no intact copy is left.
fn damage_kept_copy(workspace: &Workspace, both: bool) -> Vec<PathBuf> {
    let (index, hidden) = ["index", "hidden"]
        .map(|name| workspace.repo().join(name))
        .into();
    fs::rename(&index, &hidden).unwrap();
    back_up(workspace, 1);
    for file in fs::read_dir(&hidden).unwrap() {
        let file = file.unwrap();
        fs::rename(file.path(), index.join(file.file_name())).unwrap();
    }
    fs::remove_dir(hidden).unwrap();
    let mut packs = files(workspace, "packs");
    packs.sort_by_key(|path| path.file_name().unwrap().to_owned());
    // The other one is due to be deleted, so that prune reads the kept copies.
    damage_chunks(&packs[0]);
    if both {
        damage_chunks(&packs[1]);
    }
    packs
}

#[test]
fn prune_reports_damage_and_whether_a_backup_needs_it() {
    for both in [false, true] {
        let (workspace, [first]) = workspace_with([1]);
        let packs = damage_kept_copy(&workspace, both);
        workspace.run([&"prune"]);
        age_tombstones(&workspace);

        let run = workspace.run([&"prune"]);

        let name = packs[0].file_name().unwrap().to_str().unwrap();
        if both {
            assert_code(&run, 3);
            assert_says(&run.stdout, &["damaged  packs/", name]);
            assert_says(&run.stdout, &[&format!("affected backup: {first}")]);
        } else {
            assert_code(&run, 0);
            assert_says(&run.stderr, &["warning: packs/", name]);
            assert!(!run.stdout.contains("damaged"), "{run:?}");
        }
        assert!(packs.iter().all(|pack| pack.exists()), "{run:?}");
    }
}

#[test]
fn rebuild_index_reports_what_it_left_out() {
    let (workspace, _) = workspace_with([1, 2]);
    let [index, _] = &files(&workspace, "index")[..] else {
        panic!("two index files")
    };
    damage(index);
    let run = workspace.run([&"rebuild-index"]).succeeded();
    let name = index.file_name().unwrap().to_str().unwrap();
    assert_says(&run.stdout, &[&format!("superseded index: index/{name}")]);
    assert_eq!(run.field("indexed packs"), "2");
    workspace.run([&"prune"]).succeeded();

    let pack = &files(&workspace, "packs")[0];
    let bytes = fs::read(pack).unwrap();
    fs::write(pack, &bytes[..bytes.len() - 1]).unwrap();
    let run = workspace.run([&"rebuild-index"]);
    assert_code(&run, 3);
    let name = pack.file_name().unwrap().to_str().unwrap();
    assert_says(&run.stdout, &["damaged  packs/", name]);
    assert_eq!(run.field("indexed packs"), "1");
}

/// Keeps the packs from being deleted until the result is dropped.
#[cfg(unix)]
fn block_deletion(packs: &[PathBuf]) -> impl Drop {
    use std::os::unix::fs::PermissionsExt;

    struct Blocked(Vec<PathBuf>);
    fn allow(directories: &[PathBuf], mode: u32) {
        for directory in directories {
            fs::set_permissions(directory, fs::Permissions::from_mode(mode)).unwrap();
        }
    }
    impl Drop for Blocked {
        fn drop(&mut self) {
            allow(&self.0, 0o700);
        }
    }

    let directories = packs.iter().filter_map(|pack| pack.parent());
    let blocked = Blocked(directories.map(Path::to_owned).collect());
    allow(&blocked.0, 0o500);
    blocked
}

/// Keeps the packs from being deleted until the result is dropped.
#[cfg(windows)]
fn block_deletion(packs: &[PathBuf]) -> Vec<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;

    /// `FILE_SHARE_READ` and `FILE_SHARE_WRITE`, but not `FILE_SHARE_DELETE`.
    const WITHOUT_DELETE: u32 = 0x1 | 0x2;
    let mut options = fs::File::options();
    options.read(true).share_mode(WITHOUT_DELETE);
    packs
        .iter()
        .map(|pack| options.open(pack).unwrap())
        .collect()
}

#[test]
fn prune_names_what_it_could_not_delete() {
    let (workspace, [first, second, _]) = workspace_with([1, 2, 3]);
    forget(&workspace, &first);
    forget(&workspace, &second);
    let marked = workspace.run([&"prune"]).succeeded();
    assert_eq!(marked.field("retired packs"), "2");
    age_tombstones(&workspace);
    let packs = files(&workspace, "packs");
    let blocked = block_deletion(&packs);

    let run = workspace.run([&"prune"]);

    drop(blocked);
    assert_code(&run, 1);
    assert_eq!(run.field("deleted packs"), "0");
    let lines = run.stdout.lines();
    let undeleted = lines.filter(|line| line.starts_with("not deleted: packs/"));
    assert_eq!(undeleted.count(), 2, "{run:?}");
    let expected = "files that could not be deleted: 2; everything else was done";
    assert_says(&run.stderr, &[expected]);
    let again = workspace.run([&"prune"]).succeeded();
    assert_eq!(again.field("deleted packs"), "2");
}
