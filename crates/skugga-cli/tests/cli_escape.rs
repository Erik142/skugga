//! Control characters are only printed in escaped form (image-backup FR-19), also by
//! `restore`.

#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

use gpt_builder::{Entry, GptImage, name};
use support::{Run, Workspace};

/// Escape sequences, line breaks, DEL and a C1 control sequence introducer.
const HOSTILE: &str = "a\x1b[2J\x1b]0;title\x07\r\nfake line\t\x7f\u{9b}31m\u{85}z";
const ESCAPED: &str = "a\\u{1b}[2J\\u{1b}]0;title\\u{7}\\r\\nfake line\\t\\u{7f}\\u{9b}31m\\u{85}z";

/// Line ends are the only control characters.
fn assert_clean(run: &Run) {
    for text in [&run.stdout, &run.stderr] {
        let dirty = text.chars().find(|&c| c.is_control() && c != '\n');
        assert_eq!(dirty, None, "{run:?}");
    }
}

#[test]
fn cli_escapes_control_characters() {
    let workspace = Workspace::new();
    let image = workspace.image("disk.img");
    workspace.run([&"init"]).succeeded();

    let backup = workspace.run([&"backup", &image, &"--label", &HOSTILE]);
    assert_clean(&backup.succeeded());
    let list = workspace.run([&"list"]).succeeded();
    assert_clean(&list);
    assert_eq!(list.stdout.lines().count(), 1, "{list:?}");
    assert!(list.stdout.contains(ESCAPED), "{list:?}");

    // The default label comes from the file name, which can hold the same. Not on Windows,
    // where no file name has control characters.
    #[cfg(unix)]
    {
        let named = workspace.image(&HOSTILE.replace("title", "name"));
        assert_clean(&workspace.run([&"backup", &named]).succeeded());
        let list = workspace.run([&"list"]).succeeded();
        assert_clean(&list);
        assert_eq!(list.stdout.lines().count(), 2, "{list:?}");
    }

    // Errors name the paths.
    let missing = workspace.run([&"backup", &HOSTILE]);
    assert_eq!(missing.code, Some(1), "{missing:?}");
    assert_clean(&missing);
    assert!(missing.stderr.contains(ESCAPED), "{missing:?}");
    assert_eq!(missing.stderr.lines().count(), 1, "{missing:?}");

    // Errors that repeat what was given.
    let usage = [
        workspace.run([&"backup", &image, &HOSTILE]),
        workspace.run([&HOSTILE]),
        workspace.run([&"backup", &image, &"--sector-size", &HOSTILE]),
    ];
    for run in usage {
        assert_eq!(run.code, Some(2), "{run:?}");
        assert_clean(&run);
        assert!(run.stderr.contains("\\u{1b}"), "{run:?}");
        assert_eq!(run.stderr.lines().count(), 1, "{run:?}");
    }
}

#[test]
fn restore_escapes_partition_names_and_arguments() {
    let workspace = Workspace::new();
    let entry = Entry {
        // Microsoft reserved, which is recorded without content.
        type_guid: *b"\x16\xE3\xC9\xE3\x5C\x0B\xB8\x4D\x81\x7D\xF9\x2D\xF0\x02\x15\xAE",
        guid: [2; 16],
        first_lba: 40,
        last_lba: 47,
        attributes: 0,
        name: name(HOSTILE),
    };
    let image = GptImage::new(512, 100, vec![Some(entry)]).build();
    let image = workspace.file("disk.img", &image);
    workspace.run([&"init"]).succeeded();
    let backup = workspace.run([&"backup", &image]).succeeded();
    let id = backup.field("backup");
    // No file name has control characters on Windows.
    let name = if cfg!(windows) {
        "restored.img"
    } else {
        HOSTILE
    };
    let target = workspace.repo().with_file_name(name);

    let restore = workspace.run([&"restore", &id, &target]).succeeded();
    assert_clean(&restore);
    assert_eq!(restore.stdout.lines().count(), 4, "{restore:?}");
    assert!(restore.stdout.contains(ESCAPED), "{restore:?}");

    // The target exists now, and no id contains such characters.
    for id in [id, HOSTILE] {
        let refused = workspace.run([&"restore", &id, &target]);
        assert_eq!(refused.code, Some(2), "{refused:?}");
        assert_clean(&refused);
        // The message names what was given: the id, or else the target.
        let is_hostile = id == HOSTILE || cfg!(unix);
        assert_eq!(refused.stderr.contains(ESCAPED), is_hostile, "{refused:?}");
        assert_eq!(refused.stderr.lines().count(), 1, "{refused:?}");
    }
}

#[test]
fn usage_errors_and_help_keep_their_lines() {
    let workspace = Workspace::new();

    let unknown = workspace.run([&"list", &"--nonsense"]);
    assert_eq!(unknown.code, Some(2), "{unknown:?}");
    assert!(unknown.stderr.lines().count() > 1, "{unknown:?}");
    assert_clean(&unknown);

    let help = workspace.run([&"--help"]).succeeded();
    assert!(help.stdout.lines().count() > 3, "{help:?}");
    assert_eq!(help.stderr, "");
    assert_clean(&help);
}
