//! What the tests ask PowerShell.

use std::path::Path;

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
        powershell(system, self.script(), log)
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
        }
    }
}
