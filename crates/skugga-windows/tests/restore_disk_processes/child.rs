//! The process that restores to a disk, and says how far it is.

use std::io;
use std::path::Path;
use std::process;

use skugga_engine::backup::Control;
use skugga_engine::progress::Progress;
use skugga_engine::restore::{DiskRestore, restore_to_disk};
use skugga_engine::target_disk::{DiskError, TargetDescription, TargetDisk};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_windows::WindowsTarget;

/// What a child writes once it has restored everything.
pub const RESTORED: &str = "restored";

/// A disk of Windows in a child. Before each step, which is a change or a flush, `before` gets its
/// number. Step 0 is what comes before the first change: the checks.
struct Watched<F> {
    target: WindowsTarget,
    steps: usize,
    before: F,
}

impl<F: FnMut(usize)> Watched<F> {
    fn new(target: WindowsTarget, mut before: F) -> Self {
        before(0);
        Self {
            target,
            steps: 0,
            before,
        }
    }

    fn step(&mut self) -> &mut WindowsTarget {
        self.steps += 1;
        (self.before)(self.steps);
        &mut self.target
    }
}

impl<F: FnMut(usize)> TargetDisk for Watched<F> {
    fn describe(&self) -> TargetDescription {
        self.target.describe()
    }

    fn take_offline(&mut self) -> Result<(), DiskError> {
        self.step().take_offline()
    }

    fn bring_online(&mut self) -> Result<(), DiskError> {
        self.step().bring_online()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.target.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<(), DiskError> {
        self.step().write_at(offset, bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.step().flush()
    }
}

pub fn read_line() -> String {
    let mut line = String::new();
    io::stdin().read_line(&mut line).unwrap();
    line
}

/// The child of [`Target::start`]: restores with overwriting, and then waits.
pub fn restore_as_child(root: &Path, before: impl FnMut(usize)) {
    let repository = Repository::open(root).unwrap();
    let order = read_line();
    let (number, backup) = order.trim_end().split_once(' ').unwrap();
    let number = number.parse().unwrap();
    let backup = ObjectId::from_hex(backup).unwrap();
    let to = DiskRestore {
        authorise: || {
            Ok(Watched::new(
                WindowsTarget::authorise(number, &repository)?,
                before,
            ))
        },
        overwrite: true,
        read_back: false,
        notice: &|_| {},
    };
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &CancelToken::default(),
    };
    // In one line, which the parent compares with what it expects.
    if let Err(error) = restore_to_disk(&repository, &backup, to, &control) {
        eprintln!("{error:?}");
        process::exit(1);
    }
    eprintln!("{RESTORED}");
    read_line();
}
