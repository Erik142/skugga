use skugga_os::AccessEntry;

use super::*;

const ADMINISTRATORS: &str = "S-1-5-32-544";
const SYSTEM: &str = "S-1-5-18";
const USERS: &str = "S-1-5-32-545";
const FULL: u32 = 0x001F_01FF;

fn allow(who: &str, mask: u32) -> AccessEntry {
    AccessEntry::Allow {
        who: who.to_owned(),
        mask,
    }
}

/// The rights that the harness gives, and one more entry.
fn with(entry: AccessEntry) -> Rights {
    Rights {
        owner: ADMINISTRATORS.to_owned(),
        entries: Some(vec![
            allow(ADMINISTRATORS, FULL),
            allow(SYSTEM, FULL),
            entry,
        ]),
    }
}

#[test]
fn only_administrators_and_system_may_own_it() {
    let owned_by = |owner: &str| Rights {
        owner: owner.to_owned(),
        ..with(AccessEntry::Deny)
    };
    assert!(only_administrators(&owned_by(ADMINISTRATORS)));
    assert!(only_administrators(&owned_by(SYSTEM)));
    // Users, everyone, a single user (also the built-in administrator), and no answer.
    let user = "S-1-5-21-1-2-3-500";
    for owner in [USERS, "S-1-1-0", user, "S-1-5-32-5440", ""] {
        assert!(!only_administrators(&owned_by(owner)), "{owner:?}");
    }
}

#[test]
fn others_may_only_read() {
    // What icacls calls "read and execute", and the generic rights for it.
    for mask in [0, 0x0012_00A9, 0x8000_0000, 0x2000_0000] {
        assert!(only_administrators(&with(allow(USERS, mask))), "{mask:#x}");
    }
    let changes = [
        ("write data, or add a file", 0x2),
        ("append data, or add a folder", 0x4),
        ("write extended attributes", 0x10),
        ("delete what is in a folder", 0x40),
        ("write attributes", 0x100),
        ("delete", 0x1_0000),
        ("change the access list", 0x4_0000),
        ("take ownership", 0x8_0000),
        ("access the audit list", 0x100_0000),
        ("whatever is possible", 0x200_0000),
        ("all, generic", 0x1000_0000),
        ("write, generic", 0x4000_0000),
        ("read and write data", 0x3),
        ("full access", FULL),
    ];
    for (name, mask) in changes {
        // The last one is whoever makes something in the folder.
        for who in [USERS, "S-1-1-0", "S-1-3-0"] {
            assert!(
                !only_administrators(&with(allow(who, mask))),
                "{who} {name}"
            );
        }
        for who in [ADMINISTRATORS, SYSTEM] {
            assert!(only_administrators(&with(allow(who, mask))), "{who} {name}");
        }
    }
}

#[test]
fn missing_list_or_unknown_entry_is_refused() {
    let owner = ADMINISTRATORS.to_owned();
    let of = |entries| Rights {
        owner: owner.clone(),
        entries,
    };
    assert!(!only_administrators(&of(None)));
    assert!(!only_administrators(&with(AccessEntry::Other)));
    // Allows nothing to anybody.
    assert!(only_administrators(&of(Some(Vec::new()))));
    assert!(only_administrators(&with(AccessEntry::Deny)));
}
