//! The only place that starts a program that can change disks (write-guard BR-06). It runs only
//! on a hosted runner. A disk is named only by the image that the harness made, and a volume by its
//! GUID.

use std::cell::Cell;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(90);
/// Microsoft asks for this pause between two scripts, or the second may fail:
/// <https://learn.microsoft.com/windows-server/administration/windows-commands/diskpart-scripts-and-examples>
const PAUSE: Duration = Duration::from_secs(15);

/// The path of a disk image that lies directly in a directory of the harness, and cannot end the
/// quotes or the line of a script.
#[derive(Debug, Clone)]
pub struct Image(PathBuf);

impl Image {
    pub fn new(directory: &Path, path: PathBuf) -> Result<Self, String> {
        let stem = path.file_stem().and_then(|stem| stem.to_str());
        let plain = |stem: &str| {
            stem.chars()
                .all(|it| it.is_ascii_alphanumeric() || it == '-')
        };
        let is_safe =
            |path: &str| !path.contains(|it: char| !(' '..='~').contains(&it) || it == '"');
        if path.parent() == Some(directory)
            && path.extension().is_some_and(|it| it == "vhdx")
            && stem.is_some_and(plain)
            && path.to_str().is_some_and(is_safe)
        {
            Ok(Self(path))
        } else {
            Err(format!("{} is no image of the harness", path.display()))
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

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

    pub fn root(self) -> PathBuf {
        PathBuf::from(format!(r"{}:\", self.0))
    }
}

/// All that `diskpart` is asked to do without a check. Nothing here changes the content of a
/// disk; that is a [`Change`].
#[derive(Debug, Clone, Copy)]
pub enum Request<'a> {
    /// Makes an image of 64 MiB, which is not attached.
    Create(&'a Image),
    /// Makes an image of 256 MiB. One of 64 MiB fits on its volume, although it grows in steps of
    /// 32 MiB.
    CreateLarge(&'a Image),
    /// Makes an image that holds only the differences to another one. It is not attached.
    CreateChild {
        child: &'a Image,
        parent: &'a Image,
    },
    Attach(&'a Image),
    Detach(&'a Image),
    /// Lists the attached images of the computer with their paths.
    List,
    /// Selects the disk of an attached image, and lists all disks with a mark at the selected one.
    Selected(&'a Image),
}

fn select(image: &Image) -> String {
    format!("select vdisk file=\"{}\"", image.0.display())
}

fn create(image: &Image, mib: u32) -> String {
    let path = image.0.display();
    format!("create vdisk file=\"{path}\" maximum={mib} type=expandable")
}

impl Request<'_> {
    pub fn script(self) -> Vec<String> {
        match self {
            Request::Create(image) => vec![create(image, 64)],
            Request::CreateLarge(image) => vec![create(image, 256)],
            Request::CreateChild { child, parent } => {
                let (child, parent) = (child.0.display(), parent.0.display());
                vec![format!("create vdisk file=\"{child}\" parent=\"{parent}\"")]
            }
            Request::Attach(image) => vec![select(image), "attach vdisk".to_owned()],
            Request::Detach(image) => vec![select(image), "detach vdisk".to_owned()],
            Request::List => vec!["list vdisk".to_owned()],
            Request::Selected(image) => vec![select(image), "list disk".to_owned()],
        }
    }
}

/// Every change of a disk or volume, with the objects that it needs (write-guard FR-15).
#[derive(Debug)]
pub enum Change<'a> {
    /// Makes one partition of the whole disk, and formats that with NTFS.
    Format(&'a Image),
    /// The folder is empty and becomes a mount point.
    Mount(&'a VolumeName, &'a Path),
    AssignLetter(&'a VolumeName, Letter),
    RemoveLetter(Letter),
}

/// What is started for a change.
#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    Diskpart(Vec<String>),
    /// `mountvol` with these arguments.
    MountVol(Vec<OsString>),
}

impl<'a> Change<'a> {
    pub fn start(&self) -> Start {
        let letter = |letter: &Letter| OsString::from(format!("{}:", letter.0));
        match self {
            // `diskpart` stops at the first line that fails, so only a partition that it has just
            // made on the selected disk is formatted.
            Change::Format(image) => Start::Diskpart(vec![
                select(image),
                "create partition primary".to_owned(),
                "format fs=ntfs quick label=TEST".to_owned(),
            ]),
            Change::Mount(volume, folder) => {
                Start::MountVol(vec![folder.into(), volume.root().into()])
            }
            Change::AssignLetter(volume, it) => {
                Start::MountVol(vec![letter(it), volume.root().into()])
            }
            Change::RemoveLetter(it) => Start::MountVol(vec![letter(it), "/D".into()]),
        }
    }

    /// The only way to a change that can be started. `check` must show that all objects belong to
    /// one disk, and that the write guard accepts it.
    pub fn check(self, check: impl FnOnce() -> Result<(), String>) -> Result<Checked<'a>, String> {
        check()?;
        Ok(Checked(self))
    }
}

/// A change whose disk has just passed the check. It is started at once, or not at all.
#[derive(Debug)]
pub struct Checked<'a>(Change<'a>);

impl Checked<'_> {
    pub fn start(&self) -> Start {
        self.0.start()
    }
}

/// The computer with the disks, or what stands for it in a test of the harness. One object has
/// the programs and the checks, so that a real program never relies on a check that is not. A
/// question that is not answered refuses a change.
pub trait Machine {
    fn run(&self, request: Request) -> Result<String, String>;

    fn change(&self, change: Checked) -> Result<String, String> {
        Err(format!("{change:?} is not possible here"))
    }

    /// The names of all volumes, one on each line.
    fn volumes(&self) -> Result<String, String> {
        Err("the volumes are not known here".to_owned())
    }

    /// The number of the disk that the attached image is.
    fn disk_of(&self, image: &Image) -> Result<u32, String> {
        Err(format!("the disk of {image:?} is not known here"))
    }

    /// Whether the write guard accepts the disk.
    fn check(&self, disk: u32) -> Result<(), String> {
        Err(format!("disk {disk} cannot be checked here"))
    }

    /// The numbers of the disks that hold a part of the volume.
    fn disks_with(&self, volume: &VolumeName) -> Result<Vec<u32>, String> {
        Err(format!("the disks of {volume:?} are not known here"))
    }

    /// The volume that a folder or drive letter leads to, if there is one.
    fn volume_at(&self, path: &Path) -> Result<Option<VolumeName>, String> {
        Err(format!("the volume of {} is not known", path.display()))
    }
}

/// The real programs of a runner.
pub struct Programs {
    system: PathBuf,
    /// Where the script and the output are written. Two runs must not use it at the same time.
    directory: PathBuf,
}

impl Programs {
    /// Refuses every computer other than a hosted runner. `variable` reads an environment variable.
    pub fn new(
        directory: &Path,
        variable: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, String> {
        Ok(Self {
            system: system_folder_of_runner(variable)?,
            directory: directory.to_owned(),
        })
    }

    /// Returns the output, or an error with exit code and output if the program fails.
    pub fn run(&self, request: Request) -> Result<String, String> {
        self.diskpart(&request.script())
    }

    pub fn change(&self, change: &Checked) -> Result<String, String> {
        match change.start() {
            Start::Diskpart(script) => self.diskpart(&script),
            Start::MountVol(arguments) => {
                let mut command = Command::new(self.system.join("mountvol.exe"));
                command.args(arguments);
                self.finish(command, "mountvol.log")
            }
        }
    }

    pub fn volumes(&self) -> Result<String, String> {
        Query::Volumes.start(&self.system, &self.directory.join("volumes.log"))
    }

    fn diskpart(&self, script: &[String]) -> Result<String, String> {
        let file = self.directory.join("diskpart.txt");
        fs::write(&file, script.join("\r\n") + "\r\n")
            .map_err(|error| format!("{script:?}: {error}"))?;
        let mut command = Command::new(self.system.join("diskpart.exe"));
        command.arg("/s").arg(&file);
        let result = self.finish(command, "diskpart.log");
        thread::sleep(PAUSE);
        result.map_err(|error| format!("{script:?}: {error}"))
    }

    fn finish(&self, command: Command, log: &str) -> Result<String, String> {
        let what = format!("{command:?}");
        match run(command, &self.directory.join(log)) {
            Ok((Some(status), output)) if status.success() => Ok(output),
            Ok((Some(status), output)) => Err(format!("{what}, {status}: {output}")),
            Ok((None, output)) => Err(format!("{what}, time limit: {output}")),
            Err(error) => Err(format!("{what}: {error}")),
        }
    }
}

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

    fn start(self, system: &Path, log: &Path) -> Result<String, String> {
        let folder = system.join("WindowsPowerShell");
        let mut command = Command::new(folder.join("v1.0").join("powershell.exe"));
        let script = format!("$ErrorActionPreference = 'Stop'; {}", self.script());
        command.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        // The paths of another version of PowerShell would hide the modules of this one.
        command.env_remove("PSModulePath");
        match run(command, log) {
            Ok((Some(status), output)) if status.success() => Ok(output),
            result => Err(format!("powershell {self:?}: {result:?}")),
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
        }
    }
}

/// Refuses every computer other than a runner of GitHub, which is deleted after the run.
fn system_folder_of_runner(variable: impl Fn(&str) -> Option<String>) -> Result<PathBuf, String> {
    let is = |name, value| variable(name).as_deref() == Some(value);
    if !is("GITHUB_ACTIONS", "true") || !is("RUNNER_ENVIRONMENT", "github-hosted") {
        return Err("disk images are made only on a GitHub-hosted runner".to_owned());
    }
    let system = variable("SystemRoot").ok_or("SystemRoot is not set")?;
    Ok(Path::new(&system).join("System32"))
}

thread_local! {
    static STARTED: Cell<usize> = const { Cell::new(0) };
}

/// How many programs the current test has started. Other tests run on threads of their own.
pub fn started() -> usize {
    STARTED.get()
}

/// Starts every program of this file. Returns no status if the program does not end in time. The
/// output goes through a file, because a pipe can stay open after the program was killed.
fn run(mut command: Command, log: &Path) -> io::Result<(Option<ExitStatus>, String)> {
    let output = File::create(log)?;
    STARTED.set(STARTED.get() + 1);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .spawn()?;
    let status = wait(&mut child)?;
    let output = String::from_utf8_lossy(&fs::read(log)?).into_owned();
    Ok((status, output))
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
