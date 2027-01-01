//! Shares of this computer that it opens itself through `\\localhost`. They are made with
//! `net.exe`, only on a hosted runner, and only the current user gets access.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{self, Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use std::{env, thread};

/// How long `net.exe` may take.
const LIMIT: Duration = Duration::from_secs(60);
/// How long it may take until a new share can be used.
const READY_LIMIT: Duration = Duration::from_secs(15);

/// Tells the shares of one process apart.
static COUNT: AtomicUsize = AtomicUsize::new(0);

/// A shared directory. The share ends when this is dropped, but the directory stays.
pub struct Share {
    name: String,
    directory: String,
    path: PathBuf,
}

impl Share {
    /// Shares a directory. A directory that is shared twice has two paths.
    pub fn new(directory: &Path) -> Self {
        expect_hosted_runner();
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        // At most 12 characters, because `net share` can ask back about longer names.
        let name = format!("s{:x}x{number}", process::id());
        let directory = fs::canonicalize(directory).unwrap();
        // `net share` does not know this prefix.
        let directory = directory.to_str().unwrap().trim_start_matches(r"\\?\");
        let share = Self {
            path: PathBuf::from(format!(r"\\localhost\{name}")),
            directory: directory.to_owned(),
            name,
        };
        share.restore();
        share
    }

    /// The share that Windows itself makes of a volume with a letter. If it did not, one with the
    /// same name and folder stands for it.
    pub fn administrative(root: &Path) -> Self {
        expect_hosted_runner();
        let directory = root.to_str().unwrap().to_owned();
        let name = directory.replace(r":\", "$");
        let share = Self {
            path: PathBuf::from(format!(r"\\localhost\{name}")),
            directory,
            name,
        };
        if let Err(error) = share.wait() {
            println!("Windows did not share {}: {error}", share.directory);
            share.restore();
        }
        share
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The path of the same share on another server.
    pub fn path_on(&self, server: &str) -> PathBuf {
        PathBuf::from(format!(r"\\{server}\{}", self.name))
    }

    /// Ends the share, and with it everything that is open through it.
    pub fn remove(&self) {
        net(&["share", &self.name, "/delete", "/y"]).unwrap();
    }

    /// Shares the directory again under the same path, and waits until that can be used.
    pub fn restore(&self) {
        let what = format!("{}={}", self.name, self.directory);
        let variable = |name| env::var(name).unwrap();
        let user = (variable("COMPUTERNAME"), variable("USERNAME"));
        let grant = format!(r"/GRANT:{}\{},FULL", user.0, user.1);
        net(&["share", &what, &grant]).unwrap();
        self.wait()
            .unwrap_or_else(|error| panic!("{what}: {error}"));
    }

    /// Waits until the share can be used.
    fn wait(&self) -> io::Result<()> {
        let started = Instant::now();
        let mut result = fs::read_dir(&self.path);
        while result.is_err() && started.elapsed() < READY_LIMIT {
            thread::sleep(Duration::from_millis(100));
            result = fs::read_dir(&self.path);
        }
        result.map(drop)
    }

    /// Makes the server close a file that is open through a share. `file` is its path in the
    /// directory, with `\` as separator.
    pub fn close_file(&self, file: &str) {
        let path = format!(r"{}\{file}", self.directory);
        let table = net(&["file"]).unwrap();
        let first_words = table
            .lines()
            .filter_map(|line| line.split_whitespace().next());
        let ids = first_words.filter(|word| word.bytes().all(|byte| byte.is_ascii_digit()));
        // The table shortens long paths. Other files may have been closed since it was printed.
        let ids = ids.filter(|id| net(&["file", id]).is_ok_and(|entry| entry.contains(&path)));
        let ids: Vec<_> = ids.collect();
        assert!(!ids.is_empty(), "{path} is not open: {table}");
        for id in ids {
            net(&["file", id, "/close"]).unwrap();
        }
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        // Fails if the share was removed already.
        let _ = net(&["share", &self.name, "/delete", "/y"]);
    }
}

/// A free drive letter that leads to a share until this is dropped, which must be before the share
/// is.
pub struct MappedDrive(String);

impl MappedDrive {
    pub fn new(share: &Share) -> Self {
        let is_free = |drive: &String| {
            let root = fs::metadata(format!(r"{drive}\"));
            root.is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        };
        let drives = ('D'..='Z').rev().map(|letter| format!("{letter}:"));
        let drive = drives.into_iter().find(is_free).unwrap();
        let path = share.path.to_str().unwrap();
        net(&["use", &drive, path, "/persistent:no"]).unwrap();
        Self(drive)
    }

    pub fn root(&self) -> PathBuf {
        PathBuf::from(format!(r"{}\", self.0))
    }
}

impl Drop for MappedDrive {
    fn drop(&mut self) {
        if let Err(error) = net(&["use", &self.0, "/delete", "/y"]) {
            eprintln!("{error}");
        }
    }
}

/// A runner of GitHub is deleted after the run, with every share that a killed test left.
fn expect_hosted_runner() {
    let is = |name, value| env::var(name).is_ok_and(|it| it == value);
    assert!(
        is("GITHUB_ACTIONS", "true") && is("RUNNER_ENVIRONMENT", "github-hosted"),
        "directories are shared only on a GitHub-hosted runner"
    );
}

/// Returns the output, or an error with exit code and output if the program fails.
fn net(args: &[&str]) -> Result<String, String> {
    let (status, output) = run(args).map_err(|error| format!("net {args:?}: {error}"))?;
    match status {
        Some(status) if status.success() => Ok(output),
        Some(status) => Err(format!("net {args:?}, {status}: {output}")),
        None => Err(format!("net {args:?}, time limit: {output}")),
    }
}

fn run(args: &[&str]) -> io::Result<(Option<ExitStatus>, String)> {
    let system = env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
    // A file and not a pipe, which a process started by `net.exe` could keep open.
    let mut log = temporary_file()?;
    let mut child = Command::new(Path::new(&system).join("System32").join("net.exe"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log.try_clone()?)
        .spawn()?;
    let status = wait(&mut child)?;
    let mut output = Vec::new();
    log.seek(SeekFrom::Start(0))?;
    log.read_to_end(&mut output)?;
    Ok((status, String::from_utf8_lossy(&output).into_owned()))
}

/// An empty file that Windows deletes once nobody has it open.
fn temporary_file() -> io::Result<File> {
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let number = COUNT.fetch_add(1, Ordering::Relaxed);
    let name = format!("skugga-net-{}-{number}.log", process::id());
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    options.custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    options.open(env::temp_dir().join(name))
}

/// Kills the process and returns `None` if it does not end in time.
fn wait(child: &mut Child) -> io::Result<Option<ExitStatus>> {
    let started = Instant::now();
    while started.elapsed() < LIMIT {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        thread::sleep(Duration::from_millis(20));
    }
    // Not waited for: a process with a blocked call to a share can take long to go.
    child.kill()?;
    Ok(None)
}
