//! `init`, `backup` and `list` (image-backup FR-14, FR-15, FR-17, BR-04).

#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
mod support;

use std::fs;

use images::{Image, noise};
use support::{CHUNK, Workspace};

#[test]
fn cli_init_backup_list() {
    let workspace = Workspace::new();
    let image = workspace.image("disk.img");

    let init = workspace.run([&"init"]).succeeded();
    assert!(init.stdout.starts_with("created repository "), "{init:?}");
    let backup = workspace.run([&"backup", &image]).succeeded();
    let list = workspace.run([&"list"]).succeeded();

    let id = backup.field("backup");
    assert_eq!(id.len(), 32);
    assert!(list.stdout.starts_with(id), "{list:?}");
    assert_eq!(list.stdout.lines().count(), 1);
    assert_eq!(list.stderr, "");
    assert!(!backup.stdout.contains("progress"), "{backup:?}");
    assert!(backup.stderr.contains("progress: 100%"), "{backup:?}");
}

#[test]
fn list_shows_every_field_and_damaged_backups() {
    let workspace = Workspace::new();
    let image = workspace.image("disk.img");
    workspace.run([&"init"]).succeeded();
    let run = |label: &str| {
        let backup = workspace.run([&"backup", &image, &"--label", &label]);
        backup.succeeded().field("backup").to_owned()
    };
    let (kept, damaged) = (run("kept one"), run("damaged one"));
    let file = format!("manifests/{damaged}.man");
    let path = workspace.repo().join(&file);
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();

    let list = workspace.run([&"list"]);

    assert_eq!(list.code, Some(3), "{list:?}");
    let lines: Vec<_> = list.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{list:?}");
    let fields: Vec<_> = lines[0].splitn(5, "  ").collect();
    assert_eq!(fields[0], kept);
    // As in 2026-12-24T10:11:12Z.
    let time = fields[1].as_bytes();
    assert_eq!(time.len(), 20, "{list:?}");
    assert!(time.starts_with(b"20") && time[10] == b'T' && time[19] == b'Z');
    assert_eq!(fields[2], "image file");
    let size = fs::metadata(&image).unwrap().len();
    assert_eq!(fields[3], format!("{size} bytes"));
    assert_eq!(fields[4], "kept one");
    let cause = lines[1].strip_prefix(&format!("damaged  {file}  "));
    assert!(cause.is_some_and(|cause| cause.contains(&file)), "{list:?}");
}

#[test]
fn default_label_is_the_file_name() {
    let workspace = Workspace::new();
    let image = workspace.image("my disk.img");
    workspace.run([&"init"]).succeeded();
    workspace.run([&"backup", &image]).succeeded();

    let list = workspace.run([&"list"]).succeeded();

    assert!(list.stdout.ends_with("  my disk.img\n"), "{list:?}");
}

#[test]
fn chunk_size_and_sector_size_are_used() {
    let workspace = Workspace::new();
    let image = Image::with_types(4096, &[([1; 16], noise(1, 2 * CHUNK))]);
    let image = workspace.file("disk.img", &image.bytes);
    workspace
        .run([&"init", &"--chunk-size", &"65536"])
        .succeeded();

    let other = workspace.run([&"backup", &image, &"--sector-size", &"512"]);
    assert_eq!(other.code, Some(1), "{other:?}");
    assert!(other.stderr.starts_with("error: "), "{other:?}");
    assert_eq!(other.stdout, "");

    let backup = workspace.run([&"backup", &image, &"--sector-size", &"4096"]);
    assert_eq!(backup.succeeded().field("new chunks"), "2");
}

#[test]
fn invalid_values_are_usage_errors() {
    let workspace = Workspace::new();
    for value in ["0", "65535", "32768", "8388608", "64k", "-1"] {
        let init = workspace.run([&"init", &format!("--chunk-size={value}")]);
        assert_eq!(init.code, Some(2), "{value}: {init:?}");
        assert!(!workspace.repo().exists(), "{value}");
    }
    let image = workspace.image("disk.img");
    workspace.run([&"init"]).succeeded();
    for value in ["0", "1024", "8192", "big"] {
        let backup = workspace.run([&"backup", &image, &"--sector-size", &value]);
        assert_eq!(backup.code, Some(2), "{value}: {backup:?}");
        assert_eq!(backup.stdout, "", "{value}");
    }
}

#[test]
fn report_shows_every_field_and_warning() {
    let workspace = Workspace::new();
    let mut broken_ntfs = noise(2, CHUNK);
    broken_ntfs[3..11].copy_from_slice(b"NTFS    ");
    broken_ntfs[11..16].fill(0);
    let image = Image::new(&[noise(1, CHUNK), broken_ntfs]);
    let image = workspace.file("disk.img", &image.bytes);
    workspace
        .run([&"init", &"--chunk-size", &"65536"])
        .succeeded();
    workspace.run([&"backup", &image]).succeeded();
    let index = fs::read_dir(workspace.repo().join("index")).unwrap();
    let index = index.map(|entry| entry.unwrap().path()).next().unwrap();
    fs::write(&index, b"not an index").unwrap();

    let backup = workspace.run([&"backup", &image]).succeeded();

    assert_eq!(backup.field("used bytes"), (2 * CHUNK).to_string());
    // Both partitions were listed only in the damaged index.
    assert_eq!(backup.field("new chunks"), "2");
    assert_eq!(backup.field("reused chunks"), "0");
    for name in ["new bytes raw", "new bytes stored"] {
        let bytes: u64 = backup.field(name).parse().unwrap();
        assert!(bytes > 2 * CHUNK as u64, "{name}: {backup:?}");
    }
    let duration = backup.field("duration").strip_suffix(" s").unwrap();
    duration.parse::<f64>().unwrap();
    // The gaps before, between and after the partitions that the image builder leaves.
    let outside: u64 = backup.field("bytes outside partitions").parse().unwrap();
    assert_eq!(outside, 7 * 512);
    let warnings: Vec<_> = backup
        .stderr
        .lines()
        .filter(|line| line.starts_with("warning: "))
        .collect();
    assert_eq!(warnings.len(), 2, "{backup:?}");
    assert!(
        warnings[0].starts_with("warning: partition 2: "),
        "{backup:?}"
    );
    let name = index.file_name().unwrap().to_str().unwrap();
    assert!(warnings[1].contains(&format!("index/{name}")), "{backup:?}");
}

#[test]
fn unusable_tombstone_is_a_warning_and_reused_chunks_were_read() {
    let workspace = Workspace::new();
    let image = workspace.image("disk.img");
    workspace.run([&"init"]).succeeded();
    workspace.run([&"backup", &image]).succeeded();
    let file = format!("tombstones/{}.tomb", "07".repeat(16));
    fs::create_dir(workspace.repo().join("tombstones")).unwrap();
    fs::write(workspace.repo().join(&file), b"not a tombstone").unwrap();

    let backup = workspace.run([&"backup", &image]).succeeded();

    let warnings: Vec<_> = backup
        .stderr
        .lines()
        .filter(|line| line.starts_with("warning: "))
        .collect();
    assert!(
        warnings.len() == 1 && warnings[0].contains(&file),
        "{backup:?}"
    );
    assert_ne!(backup.field("reused chunks"), "0");
    assert!(!backup.stdout.contains("were not read again"), "{backup:?}");
}

#[test]
fn cli_prints_the_version() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_skugga"))
        .arg("--version")
        .output()
        .unwrap();

    let version = option_env!("SKUGGA_BUILD_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, format!("skugga {version}\n").into_bytes());
}
