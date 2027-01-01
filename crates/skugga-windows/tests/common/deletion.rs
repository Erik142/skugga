//! A harness that can delete a snapshot. Nothing else calls the function for that, which does not
//! ask whose snapshot it is.

use skugga_windows::vss::Id;

use super::vhdx::Harness;
use super::vhdx::names::SnapshotId;

/// Fails on every computer other than a hosted runner.
pub fn start_harness() -> Result<Harness, String> {
    Harness::start_deleting(delete)
}

fn delete(id: SnapshotId) -> Result<(), String> {
    let result = skugga_windows::vss_delete_snapshot(Id { bytes: id.bytes() });
    result.map_err(|error| format!("snapshot {id}: {error:?}"))
}
