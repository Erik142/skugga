//! What the tests ask PowerShell.

use std::path::Path;

use super::names::{SnapshotId, VolumeName};
use super::programs::{powershell, system_folder_of_runner};

/// What PowerShell is asked. The scripts are fixed, take no object and change nothing.
#[derive(Debug, Clone, Copy)]
pub enum Query {
    /// `windows` or `boot`, and the number of a disk with that partition, on each line.
    SystemDisks,
    /// The number of the disk of a page file on each line.
    PageFileDisks,
    /// The name of a volume on each line.
    Volumes,
    /// All snapshots of the computer, for [`volume_of_snapshot`].
    Snapshots,
}

impl Query {
    /// Refuses every computer other than a hosted runner. `log` is written with the output.
    pub fn run(
        self,
        log: &Path,
        variable: impl Fn(&str) -> Option<String>,
    ) -> Result<String, String> {
        self.start(&system_folder_of_runner(variable)?, log)
    }

    pub(super) fn start(self, system: &Path, log: &Path) -> Result<String, String> {
        let answer = powershell(system, self.script(), log);
        match self {
            Query::Snapshots => none_is_no_error(answer),
            _ => answer,
        }
    }

    /// Without double quotes, which would have to be escaped.
    pub fn script(self) -> &'static str {
        match self {
            Query::SystemDisks => {
                "$letter = $env:SystemDrive.Substring(0, 1); \
                 Get-Partition -DriveLetter $letter | ForEach-Object { \
                 'windows {0}' -f $_.DiskNumber }; \
                 Get-Partition | Where-Object { $_.IsSystem } | ForEach-Object { \
                 'boot {0}' -f $_.DiskNumber }"
            }
            Query::PageFileDisks => {
                "Get-CimInstance Win32_PageFileUsage | ForEach-Object { \
                 (Get-Partition -DriveLetter ($_.Name.Substring(0, 1))).DiskNumber }"
            }
            Query::Volumes => "Get-CimInstance Win32_Volume | ForEach-Object { $_.DeviceID }",
            Query::Snapshots => r"& $env:SystemRoot\System32\vssadmin.exe list shadows",
        }
    }
}

/// The program can end with an error only because there is no snapshot. Its text says so.
pub fn none_is_no_error(answer: Result<String, String>) -> Result<String, String> {
    answer.or_else(|error| match error.contains("No items found") {
        true => Ok(String::new()),
        false => Err(error),
    })
}

/// The volume that a snapshot is of, from the list of [`Query::Snapshots`]. The id of a set of
/// snapshots is not that of a snapshot.
pub fn volume_of_snapshot(list: &str, id: SnapshotId) -> Result<VolumeName, String> {
    let id = id.to_string();
    let snapshots = all_snapshots(list)?;
    let mut snapshots = snapshots.into_iter();
    let found = snapshots.find(|(found, _)| found.eq_ignore_ascii_case(&id));
    let volume = found.map(|(_, volume)| volume);
    volume.ok_or_else(|| format!("snapshot {id} is not listed: {list}"))
}

/// The ids of all snapshots of a volume, from the same list. They are only for comparison: nothing
/// makes a [`SnapshotId`] of a text.
pub fn snapshots_of(list: &str, volume: &VolumeName) -> Result<Vec<String>, String> {
    let snapshots = all_snapshots(list)?.into_iter();
    let own = snapshots.filter(|(_, found)| found == volume);
    Ok(own.map(|(id, _)| id.to_owned()).collect())
}

/// Each with its volume. Fails if one is listed without.
fn all_snapshots(list: &str) -> Result<Vec<(&str, VolumeName)>, String> {
    let mut lines = list.lines().map(str::trim);
    let mut found = Vec::new();
    while let Some(line) = lines.next() {
        let Some(id) = line.strip_prefix("Shadow Copy ID: ") else {
            continue;
        };
        let volume = lines.next().and_then(original_volume);
        let volume =
            volume.ok_or_else(|| format!("the volume of snapshot {id} is not listed: {list}"))?;
        found.push((id, volume));
    }
    Ok(found)
}

/// From a line such as `Original Volume: (C:)` and the name of the volume. A volume without a
/// letter has its name in the parentheses too, so the last one is taken.
fn original_volume(line: &str) -> Option<VolumeName> {
    let line = line.strip_prefix("Original Volume: ")?;
    VolumeName::parse(&line[line.rfind(r"\\?\")?..])
}
