//! The section for writers that failed during the snapshot.

use super::Guid;
use super::check::require;

/// Entries that a manifest can have. Of more writers, only the number is recorded.
const MAX_RECORDED: usize = 64;
/// In bytes.
const MAX_NAME_LEN: usize = 1024;

/// Applications that did not bring their files into a consistent state for the snapshot of a disk.
/// Their files may be as a power cut would leave them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedWriters {
    /// How many failed. More than there are in `recorded` only if that has 64.
    pub total: u32,
    /// 1 to 64, in ascending order.
    pub recorded: Vec<FailedWriter>,
}

impl FailedWriters {
    /// What a manifest records of all writers that failed, given in any order: at most 64, with
    /// names of at most 1 KiB. `None` if none failed.
    pub fn new(mut failed: Vec<FailedWriter>) -> Option<Self> {
        if failed.is_empty() {
            return None;
        }
        let total = u32::try_from(failed.len()).unwrap_or(u32::MAX);
        // Before sorting, because it can make names equal.
        for writer in &mut failed {
            let end = writer.name.floor_char_boundary(MAX_NAME_LEN);
            writer.name.truncate(end);
        }
        failed.sort_unstable();
        failed.truncate(MAX_RECORDED);
        Some(Self {
            total,
            recorded: failed,
        })
    }
}

/// `count` is that of the entries.
pub(super) const fn check_count(count: usize) -> Result<(), &'static str> {
    match count {
        0 => Err("list of failed writers is empty"),
        1..=MAX_RECORDED => Ok(()),
        _ => Err("more than 64 failed writers are listed"),
    }
}

/// The rules for the section, but not for the source that it belongs to.
pub(super) fn check(writers: &FailedWriters) -> Result<(), &'static str> {
    let FailedWriters { total, recorded } = writers;
    check_count(recorded.len())?;
    let is_full = recorded.len() == MAX_RECORDED;
    let unrecorded = u64::from(*total).checked_sub(recorded.len() as u64);
    require(
        unrecorded.is_some_and(|count| count == 0 || is_full),
        "number of failed writers does not match their list",
    )?;
    for writer in recorded {
        require(writer.code != 0, "failed writer has no failure code")?;
        require(
            writer.name.len() <= MAX_NAME_LEN,
            "name of a failed writer is longer than 1 KiB",
        )?;
    }
    require(
        recorded.is_sorted(),
        "failed writers are not in ascending order",
    )
}

/// An application that failed. The fields are in the order by which a manifest sorts them. Equal
/// ones are possible, because a writer can have several instances.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FailedWriter {
    pub class_id: Guid,
    /// Up to 1 KiB of untrusted text.
    pub name: String,
    /// The HRESULT of the failure, not 0.
    pub code: u32,
}
