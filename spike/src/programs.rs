//! The only place that starts other programs. `diskpart` gets only the scripts of [`Request`],
//! and PowerShell only the fixed queries of [`Query`].

use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::runner::{Image, Runner};

const LIMIT: Duration = Duration::from_secs(90);
/// Microsoft asks for this pause between two scripts, or the second may fail:
/// <https://learn.microsoft.com/windows-server/administration/windows-commands/diskpart-scripts-and-examples>
const PAUSE: Duration = Duration::from_secs(15);

/// All that `diskpart` is ever asked to do. Nothing here changes the content of a disk.
#[derive(Debug, Clone, Copy)]
pub enum Request<'a> {
    /// Makes an image of 64 MiB, which is not attached.
    Create(&'a Image),
    /// Makes a differencing image, which is not attached.
    CreateChild {
        child: &'a Image,
        parent: &'a Image,
    },
    Attach(&'a Image),
    Detach(&'a Image),
    /// Lists the attached images of the computer.
    List,
    /// Without `policy=`, the policy is only shown.
    ShowSanPolicy,
}

impl Request<'_> {
    pub fn script(self) -> Vec<String> {
        let select = |image: &Image| format!("select vdisk file=\"{}\"", image.path().display());
        let create = |image: &Image| format!("create vdisk file=\"{}\"", image.path().display());
        match self {
            Request::Create(image) => vec![create(image) + " maximum=64 type=expandable"],
            Request::CreateChild { child, parent } => {
                vec![create(child) + &format!(" parent=\"{}\"", parent.path().display())]
            }
            Request::Attach(image) => vec![select(image), "attach vdisk".to_owned()],
            Request::Detach(image) => vec![select(image), "detach vdisk".to_owned()],
            Request::List => vec!["list vdisk".to_owned()],
            Request::ShowSanPolicy => vec!["san".to_owned()],
        }
    }
}

/// What PowerShell reports, to compare with the answers of the Windows API. Changes nothing.
#[derive(Debug, Clone, Copy)]
pub enum Query {
    Disks,
    Partitions,
    /// The remaining queries print one disk number per line, or one word.
    WindowsDisk,
    SystemPartitionDisks,
    EfiPartitionDisks,
    PageFileDisks,
    PageFiles,
    NewDiskPolicy,
}

impl Query {
    /// Without double quotes, which would need escaping on the command line.
    pub fn script(self) -> &'static str {
        match self {
            Query::Disks => {
                "Get-Disk | Sort-Object Number | ForEach-Object { 'disk {0}: bus={1} serial=[{2}] \
                 size={3} logical={4} physical={5} guid={6} style={7} offline={8} readonly={9} \
                 boot={10} system={11} offline_reason={12} location=[{13}]' -f $_.Number, \
                 $_.BusType, $_.SerialNumber, $_.Size, $_.LogicalSectorSize, \
                 $_.PhysicalSectorSize, $_.Guid, $_.PartitionStyle, $_.IsOffline, $_.IsReadOnly, \
                 $_.IsBoot, $_.IsSystem, $_.OfflineReason, $_.Location }"
            }
            Query::Partitions => {
                "Get-Partition | ForEach-Object { 'disk {0} partition {1}: type={2} gpt={3} \
                 mbr={4} system={5} boot={6} size={7} paths=[{8}]' -f $_.DiskNumber, \
                 $_.PartitionNumber, $_.Type, $_.GptType, $_.MbrType, $_.IsSystem, $_.IsBoot, \
                 $_.Size, ($_.AccessPaths -join ' ') }"
            }
            Query::WindowsDisk => {
                "(Get-Partition -DriveLetter ($env:SystemDrive.Substring(0, 1))).DiskNumber"
            }
            Query::SystemPartitionDisks => {
                "Get-Partition | Where-Object { $_.IsSystem } | ForEach-Object { $_.DiskNumber }"
            }
            Query::EfiPartitionDisks => {
                "Get-Partition | Where-Object { $_.GptType -eq \
                 '{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}' } | ForEach-Object { $_.DiskNumber }"
            }
            Query::PageFileDisks => {
                "Get-CimInstance Win32_PageFileUsage | ForEach-Object { \
                 (Get-Partition -DriveLetter ($_.Name.Substring(0, 1))).DiskNumber }"
            }
            Query::PageFiles => "Get-CimInstance Win32_PageFileUsage | ForEach-Object { $_.Name }",
            Query::NewDiskPolicy => "(Get-StorageSetting).NewDiskPolicy",
        }
    }
}

impl Runner {
    /// Returns the output, or an error with exit code and output if the program fails.
    pub fn diskpart(&self, request: Request) -> Result<String, String> {
        let script_file = self.temp.join("disk-probe-diskpart.txt");
        fs::write(&script_file, request.script().join("\r\n") + "\r\n")
            .map_err(|error| format!("diskpart script: {error}"))?;
        let mut command = Command::new(self.system32.join("diskpart.exe"));
        command.arg("/s").arg(&script_file);
        let result = run(command, &self.temp.join("disk-probe-diskpart.log"));
        thread::sleep(PAUSE);
        result.map_err(|error| format!("diskpart {request:?}: {error}"))
    }

    pub fn powershell(&self, query: Query) -> Result<String, String> {
        let program = Path::new("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        let mut command = Command::new(self.system32.join(program));
        let script = format!("$ErrorActionPreference = 'Stop'; {}", query.script());
        command.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        // Paths of another PowerShell version would hide its own modules.
        command.env_remove("PSModulePath");
        run(command, &self.temp.join("disk-probe-powershell.log"))
            .map_err(|error| format!("powershell {query:?}: {error}"))
    }
}

/// The output goes through a file, because a pipe can stay open after the program was killed.
fn run(mut command: Command, log: &Path) -> Result<String, String> {
    let status = start(&mut command, log).map_err(|error| error.to_string())?;
    let output = fs::read(log).map_err(|error| error.to_string())?;
    let output = String::from_utf8_lossy(&output);
    let lines = output.lines().map(str::trim).filter(|it| !it.is_empty());
    let output = lines.collect::<Vec<_>>().join("\n");
    match status {
        Some(status) if status.success() => Ok(output),
        Some(status) => Err(format!("{status}: {}", output.replace('\n', " / "))),
        None => Err(format!("time limit: {}", output.replace('\n', " / "))),
    }
}

fn start(command: &mut Command, log: &Path) -> io::Result<Option<ExitStatus>> {
    let output = File::create(log)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .spawn()?;
    wait(&mut child)
}

/// Kills the process and returns `None` if it does not end in time.
fn wait(child: &mut Child) -> io::Result<Option<ExitStatus>> {
    let started = Instant::now();
    while started.elapsed() < LIMIT {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        thread::sleep(Duration::from_millis(50));
    }
    // Not waited for: a process with a blocked call to a driver can take long to go.
    child.kill()?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_only_create_attach_and_detach_images_by_path() {
        let directory = Path::new("folder");
        let base = Image::base(directory).unwrap();
        let child = Image::child(directory).unwrap();
        let (base_path, child_path) = (base.path().display(), child.path().display());
        let parent = Request::CreateChild {
            child: &child,
            parent: &base,
        };
        for (request, expected) in [
            (
                Request::Create(&base),
                format!("create vdisk file=\"{base_path}\" maximum=64 type=expandable"),
            ),
            (
                parent,
                format!("create vdisk file=\"{child_path}\" parent=\"{base_path}\""),
            ),
            (
                Request::Attach(&base),
                format!("select vdisk file=\"{base_path}\"\nattach vdisk"),
            ),
            (
                Request::Detach(&child),
                format!("select vdisk file=\"{child_path}\"\ndetach vdisk"),
            ),
            (Request::List, "list vdisk".to_owned()),
            (Request::ShowSanPolicy, "san".to_owned()),
        ] {
            assert_eq!(request.script().join("\n"), expected);
        }
    }

    #[test]
    fn powershell_only_gets() {
        for query in [
            Query::Disks,
            Query::Partitions,
            Query::WindowsDisk,
            Query::SystemPartitionDisks,
            Query::EfiPartitionDisks,
            Query::PageFileDisks,
            Query::PageFiles,
            Query::NewDiskPolicy,
        ] {
            let script = query.script();
            assert!(!script.contains('"'), "{script}");
            let verbs = [
                "Set-",
                "Clear-",
                "Initialize-",
                "Format-",
                "New-",
                "Remove-",
            ];
            assert!(!verbs.iter().any(|verb| script.contains(verb)), "{script}");
        }
    }
}
