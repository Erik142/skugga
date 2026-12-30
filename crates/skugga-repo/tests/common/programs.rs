//! The only place that starts a program that can change disks (write-guard BR-06). It runs only
//! on a hosted runner, and a disk is named only by the image that the harness made.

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

/// The path of a disk image that lies directly in the directory of the harness, and cannot end
/// the quotes or the line of a script.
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

/// All that `diskpart` is ever asked to do. Nothing here changes the content of a disk; that
/// needs the check of the write guard first (write-guard FR-15).
#[derive(Debug, Clone, Copy)]
pub enum Request<'a> {
    /// Makes an image of 64 MiB, which is not attached.
    Create(&'a Image),
    /// Makes an image that holds only the differences to another one. It is not attached.
    CreateChild {
        child: &'a Image,
        parent: &'a Image,
    },
    Attach(&'a Image),
    Detach(&'a Image),
    /// Lists the attached images of the computer with their paths.
    List,
}

impl Request<'_> {
    pub fn script(self) -> Vec<String> {
        let select = |image: &Image| format!("select vdisk file=\"{}\"", image.0.display());
        match self {
            Request::Create(Image(path)) => {
                let path = path.display();
                vec![format!(
                    "create vdisk file=\"{path}\" maximum=64 type=expandable"
                )]
            }
            Request::CreateChild { child, parent } => {
                let (child, parent) = (child.0.display(), parent.0.display());
                vec![format!("create vdisk file=\"{child}\" parent=\"{parent}\"")]
            }
            Request::Attach(image) => vec![select(image), "attach vdisk".to_owned()],
            Request::Detach(image) => vec![select(image), "detach vdisk".to_owned()],
            Request::List => vec!["list vdisk".to_owned()],
        }
    }
}

pub struct Diskpart {
    program: PathBuf,
    /// Where the script and the output are written. Two runs must not use it at the same time.
    directory: PathBuf,
}

impl Diskpart {
    /// Refuses every computer other than a runner of GitHub, which is deleted after the run.
    /// `variable` reads an environment variable.
    pub fn new(
        directory: &Path,
        variable: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, String> {
        let is = |name, value| variable(name).as_deref() == Some(value);
        if !is("GITHUB_ACTIONS", "true") || !is("RUNNER_ENVIRONMENT", "github-hosted") {
            return Err("disk images are made only on a GitHub-hosted runner".to_owned());
        }
        let system = variable("SystemRoot").ok_or("SystemRoot is not set")?;
        Ok(Self {
            program: Path::new(&system).join("System32").join("diskpart.exe"),
            directory: directory.to_owned(),
        })
    }

    /// Returns the output, or an error with exit code and output if the program fails.
    pub fn run(&self, request: Request) -> Result<String, String> {
        let result = self.start(&request.script());
        let (status, output) = result.map_err(|error| format!("diskpart: {error}"))?;
        match status {
            Some(status) if status.success() => Ok(output),
            Some(status) => Err(format!("diskpart {request:?}, {status}: {output}")),
            None => Err(format!("diskpart {request:?}, time limit: {output}")),
        }
    }

    fn start(&self, script: &[String]) -> io::Result<(Option<ExitStatus>, String)> {
        let script_file = self.directory.join("diskpart.txt");
        let log = self.directory.join("diskpart.log");
        fs::write(&script_file, script.join("\r\n") + "\r\n")?;
        let output = File::create(&log)?;
        let mut child = Command::new(&self.program)
            .arg("/s")
            .arg(&script_file)
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            .spawn()?;
        let status = wait(&mut child);
        thread::sleep(PAUSE);
        let output = String::from_utf8_lossy(&fs::read(&log)?).into_owned();
        Ok((status?, output))
    }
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
