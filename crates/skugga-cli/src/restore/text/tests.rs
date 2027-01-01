use std::time::Duration;

use skugga_engine::report::UnstoredPartition;
use skugga_format::gpt::TableCopy;

use super::*;

const HOSTILE: &str = "a\x1b[2J\nb\u{202e}";
const ESCAPED: &str = "a\\u{1b}[2J\\nb\\u{202e}";

fn printed(print: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> String {
    let mut out = Vec::new();
    print(&mut out).unwrap();
    String::from_utf8(out).unwrap()
}

fn notice(found: Found) -> TargetNotice {
    TargetNotice {
        disk: TargetDescription {
            number: 7,
            model: HOSTILE.into(),
            serial_number: Some(HOSTILE.into()),
            len: 5120,
            sector_size: 512,
            was_online: true,
        },
        found,
    }
}

/// The lines after the serial number.
fn printed_found(found: Found) -> String {
    let printed = printed(|err| print_notice(err, &notice(found)));
    let lines = printed.split_inclusive('\n').skip(3);
    lines.collect()
}

#[test]
fn disk_is_described_with_escaped_text() {
    for (has_guid_of_backup, guid) in [
        (true, "the one that the backup records"),
        (false, "another one than the backup records"),
    ] {
        let partition = |number, name: &str| FoundPartition {
            number,
            len: 1024,
            name: name.into(),
        };
        let notice = notice(Found::Gpt {
            has_guid_of_backup,
            partitions: vec![partition(1, "reserved"), partition(3, HOSTILE)],
        });

        let printed = printed(|err| print_notice(err, &notice));

        let expected = format!(
            "to be overwritten: disk 7, 5120 bytes, 512 bytes per sector\n\
             \x20 model: {ESCAPED}\n\
             \x20 serial number: {ESCAPED}\n\
             \x20 found: a GPT with 2 partitions\n\
             \x20 partition 1: 1024 bytes: reserved\n\
             \x20 partition 3: 1024 bytes: {ESCAPED}\n\
             \x20 disk GUID: {guid}\n"
        );
        assert_eq!(printed, expected);
    }
}

#[test]
fn offline_disk_without_a_serial_number_is_described() {
    let mut notice = notice(Found::NoTable);
    notice.disk.serial_number = None;
    notice.disk.was_online = false;

    let printed = printed(|err| print_notice(err, &notice));

    let lines: Vec<_> = printed.lines().collect();
    assert!(lines[0].ends_with(" 512 bytes per sector, offline"));
    assert_eq!(lines[2], "  serial number: ");
}

#[test]
fn partitions_of_an_mbr_are_listed_with_their_type() {
    let partition = |number, kind| MbrPartition {
        number,
        kind,
        len: 1024,
    };
    let partitions = vec![partition(1, 7), partition(4, 0x0F)];
    let expected = "  found: an MBR with partitions\n\
                    \x20 partition 1: 1024 bytes, type 0x07\n\
                    \x20 partition 4: 1024 bytes, type 0x0f, extended, the partitions in it are not \
                    listed\n\
                    \x20 disk GUID: none\n";
    assert_eq!(printed_found(Found::Mbr { partitions }), expected);
}

#[test]
fn disk_without_a_usable_table_says_why() {
    let damaged = Found::DamagedGpt {
        table: TableCopy::Primary,
        detail: "header is missing",
    };
    let empty = Found::UnsupportedGpt {
        what: "a disk without partitions",
    };
    for (found, text, guid) in [
        (
            damaged,
            "a damaged GPT (primary: header is missing)",
            "not known",
        ),
        (
            empty,
            "a GPT that this version does not support (a disk without partitions)",
            "not known",
        ),
        (
            Found::FileSystem,
            "a file system without a partition table",
            "none",
        ),
        (
            Found::NoTable,
            "no partition table, but may still hold data",
            "none",
        ),
    ] {
        let expected = format!("  found: {text}\n  disk GUID: {guid}\n");
        assert_eq!(printed_found(found), expected);
    }
}

fn report() -> RestoreReport {
    RestoreReport {
        written_bytes: 4096,
        unstored: Vec::new(),
        unreadable: Vec::new(),
        read_back: false,
        bitlocker: false,
        duration: Duration::from_millis(1500),
    }
}

fn unstored(number: u32, name: &str) -> UnstoredPartition {
    let name = name.into();
    UnstoredPartition { number, name }
}

const BACKUP: ObjectId = ObjectId::from_bytes([0xab; 16]);

#[test]
fn closing_message_has_every_statement_that_applies() {
    let report = RestoreReport {
        unstored: vec![unstored(1, "reserved"), unstored(3, HOSTILE)],
        read_back: true,
        bitlocker: true,
        ..report()
    };
    let expected = format!(
        "restored: abababababababababababababababab\n\
         bytes written: 4096\n\
         read back: yes\n\
         duration: 1.500 s\n\
         disk 7 is offline; to use it, bring it online in Disk Management of Windows\n\
         if the original disk is attached to the same Windows, disconnect one of the two disks \
         first, because Windows changes the identity of a duplicate\n\
         space that was unused in the backup, and partitions without content, can still hold old \
         data of disk 7\n\
         the restored content is unencrypted, although BitLocker protected the original\n\
         partition 1 was recorded without content: reserved\n\
         partition 3 was recorded without content: {ESCAPED}\n"
    );
    assert_eq!(
        printed(|out| print_report(out, &BACKUP, &report, Some(7))),
        expected
    );
}

#[test]
fn closing_message_leaves_out_what_does_not_apply() {
    let printed = printed(|out| print_report(out, &BACKUP, &report(), Some(7)));

    assert_eq!(printed.lines().count(), 7, "{printed}");
    assert!(printed.contains("\nread back: no\n"), "{printed}");
    assert!(
        printed
            .ends_with("\nspace that was unused in the backup can still hold old data of disk 7\n")
    );
    for text in ["BitLocker", "without content"] {
        assert!(!printed.contains(text), "{printed}");
    }
}

#[test]
fn image_file_gets_no_closing_message() {
    let report = RestoreReport {
        unstored: vec![unstored(1, HOSTILE)],
        bitlocker: true,
        ..report()
    };
    let expected = format!(
        "restored: abababababababababababababababab\n\
         bytes written: 4096\n\
         duration: 1.500 s\n\
         partition 1 was recorded without content and reads as zeros: {ESCAPED}\n"
    );
    assert_eq!(
        printed(|out| print_report(out, &BACKUP, &report, None)),
        expected
    );
}

#[test]
fn names_of_partitions_with_unreadable_parts_are_escaped() {
    let partition = UnreadablePartition {
        number: 1,
        name: HOSTILE.into(),
        bytes: 512,
    };
    let mut err = Vec::new();
    warn_of_unreadable(&mut err, &[partition]);
    let err = String::from_utf8(err).unwrap();
    assert!(
        err.starts_with("warning: partition 1: 512 bytes "),
        "{err:?}"
    );
    assert_eq!(err.lines().count(), 1, "{err:?}");
    assert!(!err.contains('\x1b'), "{err:?}");
}
