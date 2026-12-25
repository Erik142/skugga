//! Damaging files, and recognising what a file is.

use std::fs;
use std::io;
use std::path::Path;

use imgtool_format::header::{FileHeader, FileKind, ObjectId};
use imgtool_repo::storage::{ObjectKind, ObjectName};

use super::MAGIC_LEN;

/// How a file is damaged right after it is published.
#[derive(Debug, Clone, Copy)]
pub enum Damage {
    /// The last byte is removed.
    Truncate,
    /// The middle byte is inverted.
    Alter,
}

pub(super) fn damage_file(path: &Path, damage: Damage) -> io::Result<()> {
    let mut bytes = fs::read(path)?;
    let middle = bytes.len() / 2;
    match damage {
        Damage::Truncate => drop(bytes.pop()),
        Damage::Alter => bytes.iter_mut().skip(middle).take(1).for_each(|b| *b = !*b),
    }
    fs::write(path, bytes)
}

pub(super) fn kind_of_content(magic: &[u8]) -> Option<ObjectKind> {
    let id = ObjectId::from_bytes([0; 16]);
    [
        (FileKind::Pack, ObjectKind::Pack),
        (FileKind::Index, ObjectKind::Index),
        (FileKind::Manifest, ObjectKind::Manifest),
        (FileKind::Tombstone, ObjectKind::Tombstone),
    ]
    .into_iter()
    .find(|&(file, _)| FileHeader::new(id, id).encode(file)[..MAGIC_LEN] == *magic)
    .map(|(_, kind)| kind)
}

pub(super) fn kind_of_name(name: &ObjectName) -> Option<ObjectKind> {
    match name {
        ObjectName::Config => None,
        ObjectName::Pack(_) => Some(ObjectKind::Pack),
        ObjectName::Index(_) => Some(ObjectKind::Index),
        ObjectName::Manifest(_) => Some(ObjectKind::Manifest),
        ObjectName::Tombstone(_) => Some(ObjectKind::Tombstone),
        ObjectName::Tmp(_) => Some(ObjectKind::Tmp),
    }
}
