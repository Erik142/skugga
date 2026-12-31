//! Who can change a file or folder. Kept apart from the question to Windows, so that the rule is
//! tested on every system.

use skugga_os::{AccessEntry, Rights};

/// The group Administrators, and SYSTEM.
const TRUSTED: [&str; 2] = ["S-1-5-32-544", "S-1-5-18"];

/// All that anybody else may be allowed: to read data, extended attributes, attributes and the
/// access list, to execute, to wait, and the generic rights to read and to execute.
const HARMLESS: u32 =
    0x1 | 0x8 | 0x20 | 0x80 | 0x0002_0000 | 0x0010_0000 | 0x2000_0000 | 0x8000_0000;

/// Whether nobody except Administrators and SYSTEM can change a file or folder with these rights,
/// or what is made in it later.
pub(super) fn only_administrators(rights: &Rights) -> bool {
    let is_trusted = |who: &str| TRUSTED.contains(&who);
    let is_harmless = |entry: &AccessEntry| match entry {
        AccessEntry::Allow { who, mask } => is_trusted(who) || mask & !HARMLESS == 0,
        AccessEntry::Deny => true,
        AccessEntry::Other => false,
    };
    let entries = rights.entries.as_ref();
    is_trusted(&rights.owner) && entries.is_some_and(|entries| entries.iter().all(is_harmless))
}

#[cfg(test)]
mod tests;
