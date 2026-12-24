//! Runs the `imgtool` binary on images in a temporary directory.

use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use tempfile::TempDir;

use crate::images::{Image, noise};

pub const CHUNK: usize = 64 << 10;

/// A directory with room for images and one repository.
pub struct Workspace {
    directory: TempDir,
}

impl Workspace {
    pub fn new() -> Self {
        Self {
            directory: TempDir::new().unwrap(),
        }
    }

    pub fn repo(&self) -> PathBuf {
        self.directory.path().join("repo")
    }

    pub fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.directory.path().join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    /// An image with one partition of three chunks that do not compress.
    pub fn image(&self, name: &str) -> PathBuf {
        self.file(name, &Image::new(&[noise(1, 3 * CHUNK)]).bytes)
    }

    /// Runs a command on the repository.
    pub fn run<const N: usize>(&self, args: [&dyn AsRef<OsStr>; N]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_imgtool"));
        command.args(args.map(|arg| arg.as_ref()));
        command.arg("--repo").arg(self.repo());
        Run::new(command.output().unwrap())
    }
}

#[derive(Debug)]
pub struct Run {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    fn new(output: Output) -> Self {
        Self {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    pub fn succeeded(self) -> Self {
        assert_eq!(self.code, Some(0), "{self:?}");
        self
    }

    /// The value of the line `name: value` on standard output.
    pub fn field(&self, name: &str) -> &str {
        let mut lines = self.stdout.lines();
        let found = lines.find_map(|line| line.strip_prefix(name)?.strip_prefix(": "));
        found.unwrap_or_else(|| panic!("no field {name}: {self:?}"))
    }
}
