//! The only place that starts a program that can change disks, or the function that deletes a
//! snapshot (write-guard BR-06). It runs only on a hosted runner. A disk is named only by the image
//! that the harness made, and a volume by its GUID.

use std::cell::Cell;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::disks::Checked;
use super::image::{AttachedDisk, Image};
use super::names::{Letter, SnapshotId, VolumeName};
use super::queries::Query;
use super::volumes::NewVolume;
#[cfg(windows)]
use super::windows_disks;

const LIMIT: Duration = Duration::from_secs(90);
/// Microsoft asks for this pause between two scripts of `diskpart`, or the second may fail:
/// <https://learn.microsoft.com/windows-server/administration/windows-commands/diskpart-scripts-and-examples>
const PAUSE: Duration = Duration::from_secs(15);

/// All that is done without a check. Nothing here changes the content of a disk; that is a
/// [`Change`].
#[derive(Debug, Clone, Copy)]
pub enum Request<'a> {
    /// Makes an image of 64 MiB, which is not attached.
    Create(&'a Image),
    /// Makes an image of 1 GiB, which takes that much only once it is full. Its volume has room for
    /// another image, and for what Windows keeps for a snapshot, which is at least 320 MiB.
    CreateLarge(&'a Image),
    /// Makes an image of any size and with logical sectors of 512 or 4096 bytes, which `diskpart`
    /// cannot. It takes that much only once it is full.
    CreateSized {
        image: &'a Image,
        gib: u32,
        sector_size: u32,
    },
    /// Makes an image that holds only the differences to another one. It is not attached.
    CreateChild {
        child: &'a Image,
        parent: &'a Image,
    },
    Attach(&'a Image),
    /// Windows then writes neither to the disk nor to the image.
    AttachReadOnly(&'a Image),
    Detach(&'a Image),
    /// Lists the attached images of the computer with their paths.
    List,
    /// Selects the disk of an attached image, and lists all disks with a mark at the selected one.
    Selected(AttachedDisk<'a>),
}

impl Request<'_> {
    pub fn start(self) -> Start {
        Start::Diskpart(match self {
            Request::Create(image) => vec![image.create(64)],
            Request::CreateLarge(image) => vec![image.create(1024)],
            Request::CreateSized {
                image,
                gib,
                sector_size,
            } => {
                return Start::NewImage {
                    path: image.path().to_owned(),
                    size: u64::from(gib) << 30,
                    sector_size,
                };
            }
            Request::CreateChild { child, parent } => {
                let (child, parent) = (child.path().display(), parent.path().display());
                vec![format!("create vdisk file=\"{child}\" parent=\"{parent}\"")]
            }
            Request::Attach(image) => return Start::PowerShell(image.disk_image("Mount")),
            Request::AttachReadOnly(image) => {
                let mount = image.disk_image("Mount");
                return Start::PowerShell(format!("{mount} -Access ReadOnly"));
            }
            Request::Detach(image) => return Start::PowerShell(image.disk_image("Dismount")),
            Request::List => vec!["list vdisk".to_owned()],
            Request::Selected(disk) => return disk.selected(),
        })
    }
}

/// Every change of a disk or volume, with the objects that it needs (write-guard FR-15).
#[derive(Debug)]
pub enum Change<'a> {
    /// Makes one partition of the whole disk, and formats that with NTFS.
    Format(AttachedDisk<'a>),
    /// Makes a further partition, and formats that.
    AddVolume(AttachedDisk<'a>, NewVolume),
    /// The folder is empty and becomes a mount point.
    Mount(&'a VolumeName, &'a Path),
    AssignLetter(&'a VolumeName, Letter),
    RemoveLetter(Letter),
    /// Marks the volume for a check.
    SetDirty(&'a VolumeName),
    /// Windows mounts the volume again as soon as it is used.
    Dismount(&'a VolumeName),
    /// Allows the snapshots of the volume the least space that Windows takes, on the volume itself.
    LimitShadowStorage(&'a VolumeName),
    /// The only form of a deletion. `vssadmin` would refuse a snapshot for a backup, which is not
    /// of the type "client-accessible".
    DeleteSnapshot(SnapshotId),
    /// Takes the disk offline if the value is true, and brings it online if not.
    SetOffline(AttachedDisk<'a>, bool),
    SetReadOnly(AttachedDisk<'a>),
    /// Reports what is wrong with the file system, and repairs nothing.
    CheckVolume(&'a VolumeName),
}

/// What is started for a request or a change.
#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    Diskpart(Vec<String>),
    /// No program, but a call that makes a file.
    NewImage {
        path: PathBuf,
        size: u64,
        sector_size: u32,
    },
    /// `mountvol` with these arguments.
    MountVol(Vec<OsString>),
    /// `fsutil` with these arguments.
    FsUtil(Vec<OsString>),
    /// `vssadmin` with these arguments.
    VssAdmin(Vec<OsString>),
    PowerShell(String),
    /// `chkdsk` with these arguments.
    ChkDsk(Vec<OsString>),
    /// No program, but the [`Deletion`] of the harness.
    DeleteSnapshot(SnapshotId),
}

/// Deletes the snapshot with this id, and no other.
pub type Deletion = fn(SnapshotId) -> Result<(), String>;

impl Change<'_> {
    pub fn start(&self) -> Start {
        match self {
            Change::Format(disk) => disk.format(),
            Change::AddVolume(disk, new) => disk.add_volume(*new),
            Change::Mount(volume, folder) => {
                Start::MountVol(vec![folder.into(), volume.root().into()])
            }
            Change::AssignLetter(volume, it) => {
                Start::MountVol(vec![it.name().into(), volume.root().into()])
            }
            Change::RemoveLetter(it) => Start::MountVol(vec![it.name().into(), "/D".into()]),
            Change::SetDirty(volume) => {
                Start::FsUtil(vec!["dirty".into(), "set".into(), volume.device().into()])
            }
            Change::Dismount(volume) => Start::FsUtil(vec![
                "volume".into(),
                "dismount".into(),
                volume.device().into(),
            ]),
            Change::LimitShadowStorage(volume) => {
                let root = volume.root();
                let root = root.display();
                Start::VssAdmin(vec![
                    "add".into(),
                    "shadowstorage".into(),
                    format!("/for={root}").into(),
                    format!("/on={root}").into(),
                    "/maxsize=320MB".into(),
                ])
            }
            Change::DeleteSnapshot(id) => Start::DeleteSnapshot(*id),
            Change::SetOffline(disk, offline) => disk.set_offline(*offline),
            Change::SetReadOnly(disk) => disk.set_read_only(),
            // Without a parameter it changes nothing.
            Change::CheckVolume(volume) => Start::ChkDsk(vec![volume.device().into()]),
        }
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

    /// The list of all snapshots of the computer.
    fn snapshots(&self) -> Result<String, String> {
        Err("the snapshots are not known here".to_owned())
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

/// The runner that the test runs on, with its real programs.
pub struct Programs {
    system: PathBuf,
    /// Where the script and the output are written. Two runs must not use it at the same time.
    directory: PathBuf,
    deletion: Option<Deletion>,
}

impl Programs {
    /// Refuses every computer other than a hosted runner. `variable` reads an environment variable.
    pub(super) fn new(
        directory: &Path,
        variable: impl Fn(&str) -> Option<String>,
        deletion: Option<Deletion>,
    ) -> Result<Self, String> {
        Ok(Self {
            system: system_folder_of_runner(variable)?,
            directory: directory.to_owned(),
            deletion,
        })
    }

    fn start(&self, start: Start) -> Result<String, String> {
        match start {
            Start::PowerShell(script) => {
                let log = self.directory.join("powershell.log");
                powershell(&self.system, &script, &log)
            }
            Start::Diskpart(script) => self.diskpart(&script),
            #[cfg(windows)]
            Start::NewImage {
                path,
                size,
                sector_size,
            } => match skugga_os::create_image(&path, size, sector_size) {
                Ok(()) => Ok(String::new()),
                Err(error) => Err(format!("{}: {error}", path.display())),
            },
            #[cfg(not(windows))]
            Start::NewImage { .. } => Err("only Windows makes such an image".to_owned()),
            Start::MountVol(arguments) => self.program("mountvol", &arguments),
            Start::FsUtil(arguments) => self.program("fsutil", &arguments),
            Start::VssAdmin(arguments) => self.program("vssadmin", &arguments),
            Start::ChkDsk(arguments) => self.program("chkdsk", &arguments),
            Start::DeleteSnapshot(id) => {
                let delete = self.deletion.ok_or("this harness deletes no snapshot")?;
                STARTED.set(STARTED.get() + 1);
                delete(id).map(|()| String::new())
            }
        }
    }

    fn program(&self, name: &str, arguments: &[OsString]) -> Result<String, String> {
        let mut command = Command::new(self.system.join(format!("{name}.exe")));
        command.args(arguments);
        finish(command, &self.directory.join(format!("{name}.log")))
    }

    fn diskpart(&self, script: &[String]) -> Result<String, String> {
        let file = self.directory.join("diskpart.txt");
        fs::write(&file, script.join("\r\n") + "\r\n")
            .map_err(|error| format!("{script:?}: {error}"))?;
        let mut command = Command::new(self.system.join("diskpart.exe"));
        command.arg("/s").arg(&file);
        let ended = self.directory.join("diskpart.ended");
        thread::sleep(rest_of_pause(&ended));
        let result = finish(command, &self.directory.join("diskpart.log"));
        fs::write(&ended, "The last script ended when this was written.")
            .map_err(|error| format!("{}: {error}", ended.display()))?;
        result.map_err(|error| format!("{script:?}: {error}"))
    }
}

/// The questions are answered only on Windows.
impl Machine for Programs {
    fn run(&self, request: Request) -> Result<String, String> {
        let output = self.start(request.start())?;
        #[cfg(windows)]
        match request {
            Request::Attach(image) | Request::AttachReadOnly(image) => {
                windows_disks::wait_for_disks(image, 1);
            }
            Request::Detach(image) => windows_disks::wait_for_disks(image, 0),
            _ => {}
        }
        Ok(output)
    }

    fn change(&self, change: Checked) -> Result<String, String> {
        self.start(change.start())
    }

    fn volumes(&self) -> Result<String, String> {
        Query::Volumes.start(&self.system, &self.directory.join("volumes.log"))
    }

    fn snapshots(&self) -> Result<String, String> {
        Query::Snapshots.start(&self.system, &self.directory.join("snapshots.log"))
    }

    #[cfg(windows)]
    fn disk_of(&self, image: &Image) -> Result<u32, String> {
        windows_disks::disk_of(image)
    }

    #[cfg(windows)]
    fn check(&self, disk: u32) -> Result<(), String> {
        skugga_guard::check(disk).map_err(|error| error.to_string())
    }

    #[cfg(windows)]
    fn disks_with(&self, volume: &VolumeName) -> Result<Vec<u32>, String> {
        windows_disks::disks_with(volume)
    }

    #[cfg(windows)]
    fn volume_at(&self, path: &Path) -> Result<Option<VolumeName>, String> {
        windows_disks::volume_at(path)
    }
}

/// How long the next script has to wait. `ended` was written when the last one ended, maybe by
/// another process.
pub fn rest_of_pause(ended: &Path) -> Duration {
    match fs::metadata(ended).and_then(|metadata| metadata.modified()) {
        // A time in the future has no age, and so the pause is not shortened.
        Ok(time) => PAUSE.saturating_sub(time.elapsed().unwrap_or_default()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Duration::ZERO,
        Err(_) => PAUSE,
    }
}

/// `log` is written with the output. The script must have no double quotes, which would have to be
/// escaped.
pub(super) fn powershell(system: &Path, script: &str, log: &Path) -> Result<String, String> {
    let folder = system.join("WindowsPowerShell");
    let mut command = Command::new(folder.join("v1.0").join("powershell.exe"));
    let stop = format!("$ErrorActionPreference = 'Stop'; {script}");
    command.args(["-NoProfile", "-NonInteractive", "-Command", &stop]);
    // The paths of another version of PowerShell would hide the modules of this one.
    command.env_remove("PSModulePath");
    finish(command, log)
}

/// Returns the output, or an error with exit code and output if the program fails.
fn finish(command: Command, log: &Path) -> Result<String, String> {
    let what = format!("{command:?}");
    match run(command, log) {
        Ok((Some(status), output)) if status.success() => Ok(output),
        Ok((Some(status), output)) => Err(format!("{what}, {status}: {output}")),
        Ok((None, output)) => Err(format!("{what}, time limit: {output}")),
        Err(error) => Err(format!("{what}: {error}")),
    }
}

/// Refuses every computer other than a runner of GitHub, which is deleted after the run.
pub(super) fn system_folder_of_runner(
    variable: impl Fn(&str) -> Option<String>,
) -> Result<PathBuf, String> {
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

/// How many programs and deletions the current test has started. Other tests run on threads of
/// their own.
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
