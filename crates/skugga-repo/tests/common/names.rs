//! What a change names: a volume, a drive letter or a snapshot.

use std::fmt::{self, Display, Formatter};
use std::path::PathBuf;

/// A volume by its GUID, which no other volume has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeName(String);

impl VolumeName {
    /// Understands the forms with and without a backslash at the end.
    pub fn parse(text: &str) -> Option<Self> {
        let name = text.strip_suffix('\\').unwrap_or(text);
        let guid = name.strip_prefix(r"\\?\Volume{")?.strip_suffix('}')?;
        let is_part = |byte: u8| byte.is_ascii_hexdigit() || byte == b'-';
        let is_guid = guid.len() == 36 && guid.bytes().all(is_part);
        is_guid.then(|| Self(format!(r"\\?\Volume{{{}}}", guid.to_ascii_lowercase())))
    }

    /// The volume itself, and not its root folder.
    pub fn device(&self) -> &str {
        &self.0
    }

    /// The root folder, which exists once the volume is formatted.
    pub fn root(&self) -> PathBuf {
        PathBuf::from(format!(r"{}\", self.0))
    }
}

/// A drive letter. It is chosen while the test runs, and never written in one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Letter(char);

impl Letter {
    /// All that a volume may be given, starting with those that are rarely in use.
    pub fn all() -> impl Iterator<Item = Self> {
        ('D'..='Z').rev().map(Self)
    }

    /// With the colon.
    pub fn name(self) -> String {
        format!("{}:", self.0)
    }

    pub fn root(self) -> PathBuf {
        PathBuf::from(format!(r"{}:\", self.0))
    }
}

/// The id of a snapshot. It is made only of the bytes that the snapshot was created with, and never
/// of text, so that no test can take it from a list of all snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotId([u8; 16]);

impl From<[u8; 16]> for SnapshotId {
    /// The bytes are those of a GUID as it is in memory.
    fn from(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
}

impl SnapshotId {
    pub fn bytes(self) -> [u8; 16] {
        self.0
    }
}

impl Display for SnapshotId {
    /// As Windows writes it: the first three numbers have their lowest byte first in memory.
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        let [a, b, c, d, e, g, h, i, j, k, rest @ ..] = self.0;
        let first = u32::from_le_bytes([a, b, c, d]);
        let (second, third) = (u16::from_le_bytes([e, g]), u16::from_le_bytes([h, i]));
        write!(f, "{{{first:08x}-{second:04x}-{third:04x}-{j:02x}{k:02x}-")?;
        rest.iter().try_for_each(|byte| write!(f, "{byte:02x}"))?;
        f.write_str("}")
    }
}
