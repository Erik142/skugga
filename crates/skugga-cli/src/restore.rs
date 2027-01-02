//! `restore`, to an image file or to a disk of this computer.

mod text;

use std::cell::Cell;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::ArgGroup;
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::target_file::{Existing, TargetFile};
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;

use crate::commands::{find_backup, show};
use crate::disks::{self, DiskTarget};
use crate::failure::Failure;

#[derive(Debug, clap::Args)]
#[command(
    group(ArgGroup::new("to").required(true).args(["target", "disk"])),
    // The generated one has the group before the backup.
    override_usage = "skugga restore [OPTIONS] --repo <REPO> <BACKUP> <TARGET|--disk <NUMBER>>"
)]
pub(crate) struct RestoreArgs {
    /// The id of the backup, or the first digits of it: at least 4, and no other id may start
    /// with them.
    backup: String,
    /// The image file to create.
    target: Option<PathBuf>,
    /// A disk of this computer instead, by the number that `disks` shows. It needs the size and the
    /// sector size of the original disk, and stays offline afterwards. Only on Windows, and only for
    /// administrators.
    #[arg(long, value_name = "NUMBER")]
    disk: Option<u32>,
    #[arg(long)]
    repo: PathBuf,
    /// Replace the target if it exists. Its content is lost even if the restore fails. Every disk
    /// needs this, also one that looks empty.
    #[arg(long)]
    overwrite: bool,
    /// Read everything that was written to the disk again and compare it, before the partition
    /// tables are written.
    #[arg(long, conflicts_with = "target")]
    read_back: bool,
}

impl RestoreArgs {
    /// What the command was doing, for its error message.
    pub(crate) fn context(&self) -> String {
        let target = self.target.as_ref().map(|it| it.display().to_string());
        let disk = self.disk.map(|it| format!("disk {it}"));
        // There is always one of them.
        let target = target.or(disk).unwrap_or_default();
        let (backup, repo) = (&self.backup, self.repo.display());
        format!("cannot restore backup {backup} from {repo} to {target}")
    }
}

pub(crate) fn restore(out: &mut dyn Write, args: &RestoreArgs) -> Result<(), Failure> {
    let repository = Repository::open(&args.repo)?;
    let backup = find_backup(&repository, &args.backup)?;
    let shown = Cell::new(None);
    let control = Control {
        progress: &|progress| show(&progress, &shown),
        // Ctrl-C ends the process. What that leaves of the target has no valid partition table.
        cancel: &CancelToken::default(),
    };
    let report = match args.disk {
        Some(number) => {
            let to = DiskTarget {
                number,
                overwrite: args.overwrite,
                read_back: args.read_back,
                notice: &|notice| {
                    // As with progress, the restore goes on if nobody can read it.
                    let _ = text::print_notice(&mut io::stderr(), notice);
                },
            };
            disks::restore(&repository, &backup, &to, &control)?
        }
        None => {
            let target = args.target.as_deref().unwrap_or(Path::new(""));
            let mut target = open_file(target, args)?;
            skugga_engine::restore::restore(&repository, &backup, &mut target, &control)?
        }
    };
    text::warn_of_unreadable(&mut io::stderr(), &report.unreadable);
    text::print_report(out, &backup, &report, args.disk)
        .map_err(|source| Failure::RestoreUnreported { source })
}

fn open_file(target: &Path, args: &RestoreArgs) -> Result<TargetFile, Error> {
    let existing = match args.overwrite {
        true => Existing::Overwrite,
        false => Existing::Refuse,
    };
    TargetFile::open(target, &args.repo, existing)
}
