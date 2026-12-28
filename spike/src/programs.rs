//! The only place that starts other programs. Each has a time limit.

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};
use std::{fs, thread};

const LIMIT: Duration = Duration::from_secs(90);
/// Microsoft asks for this pause between two scripts, or the second may fail:
/// <https://learn.microsoft.com/windows-server/administration/windows-commands/diskpart-scripts-and-examples>
const DISKPART_PAUSE: Duration = Duration::from_secs(15);

/// Returns the output, or an error with exit code and output if the program fails.
pub fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{program} does not start: {error}"))?;
    let (sender, lines) = mpsc::channel();
    forward(child.stdout.take(), sender.clone());
    forward(child.stderr.take(), sender);
    let status = wait(&mut child, LIMIT);
    // `net.exe` starts `net1.exe`, which could keep the pipes open.
    let output = std::iter::from_fn(|| lines.recv_timeout(Duration::from_secs(2)).ok());
    let output: Vec<String> = output.collect();
    match status {
        Some(status) if status.success() => Ok(output.join("\n")),
        Some(status) => Err(format!("{program} {status}: {}", output.join(" / "))),
        None => Err(format!("{program} time limit: {}", output.join(" / "))),
    }
}

/// Sends each line that is not blank.
fn forward(pipe: Option<impl Read + Send + 'static>, sender: Sender<String>) {
    let lines = BufReader::new(pipe.expect("piped")).split(b'\n');
    let lines = lines.map_while(Result::ok);
    let lines = lines.map(|line| String::from_utf8_lossy(&line).trim().to_owned());
    let mut lines = lines.filter(|line| !line.is_empty());
    thread::spawn(move || lines.try_for_each(|line| sender.send(line)));
}

/// Kills the process and returns `None` if it does not end in time.
pub fn wait(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let started = Instant::now();
    while started.elapsed() < limit {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        thread::sleep(Duration::from_millis(20));
    }
    // Not waited for: a process with a blocked call to a share can take long to go.
    let _ = child.kill();
    None
}

pub fn net(args: &[&str]) -> Result<String, String> {
    run("net", args)
}

pub fn powershell(script: &str) -> Result<String, String> {
    let script = format!("$ErrorActionPreference = 'Stop'; {script}");
    let args = ["-NoProfile", "-NonInteractive", "-Command", &script];
    run("powershell", &args)
}

/// Runs a script that [`vhdx`](crate::vhdx) made. Without `noerr`, diskpart stops at the first
/// error.
pub fn diskpart(script_file: &Path, script: &[String]) -> Result<String, String> {
    fs::write(script_file, script.join("\r\n") + "\r\n")
        .map_err(|error| format!("diskpart script: {error}"))?;
    let result = run("diskpart", &["/s", &script_file.display().to_string()]);
    thread::sleep(DISKPART_PAUSE);
    result
}
