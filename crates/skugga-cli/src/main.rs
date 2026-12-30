//! `skugga`, the command line interface. It parses arguments and prints; the work is done by
//! the engine and the repository.
//!
//! Results go to standard output; progress, warnings and errors to standard error. All text is
//! printed through [`text::escape`].

#![forbid(unsafe_code)]

mod commands;
mod failure;
mod forget;
mod output;
mod prune;
mod text;
mod verify;

use std::env;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use skugga_format::config::ChunkSize;
use skugga_format::gpt::SectorSize;

/// The release workflow sets the variable; other builds have the version of the package.
const VERSION: &str = match option_env!("SKUGGA_BUILD_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// Backs up disk images into a repository and restores them.
#[derive(Debug, Parser)]
#[command(name = "skugga", bin_name = "skugga", version = VERSION)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create a repository.
    Init {
        /// An empty or absent directory.
        #[arg(long)]
        repo: PathBuf,
        /// Bytes per chunk: a power of two from 65536 to 4194304 [default: 262144].
        #[arg(long, value_parser = chunk_size)]
        chunk_size: Option<ChunkSize>,
    },
    /// Back up a disk image.
    Backup {
        /// A regular file with the image of a GPT disk.
        image: PathBuf,
        #[arg(long)]
        repo: PathBuf,
        /// Shown by `list` [default: the file name of the image].
        #[arg(long)]
        label: Option<String>,
        /// 512 or 4096; only needed if it cannot be detected.
        #[arg(long, value_parser = sector_size)]
        sector_size: Option<u32>,
    },
    /// Restore a backup to an image file.
    Restore {
        /// The id of the backup, or the first digits of it: at least 4, and no other id may start
        /// with them.
        backup: String,
        /// The image file to create.
        target: PathBuf,
        #[arg(long)]
        repo: PathBuf,
        /// Replace the target if it exists. Its content is lost even if the restore fails.
        #[arg(long)]
        overwrite: bool,
    },
    /// List the backups in a repository.
    List {
        #[arg(long)]
        repo: PathBuf,
    },
    /// Delete backups. Their data stays in the repository until it is pruned.
    Forget {
        /// The ids of the backups, or the first digits of them as for `restore`; a damaged backup
        /// needs its whole id.
        #[arg(value_name = "BACKUP", required = true)]
        backups: Vec<String>,
        #[arg(long)]
        repo: PathBuf,
        /// Do not ask before deleting.
        #[arg(long)]
        yes: bool,
    },
    /// Read backups back and report everything that is damaged.
    Verify {
        /// The ids of the backups to read, or the first digits of them as for `restore`; a damaged
        /// backup needs its whole id [default: all].
        #[arg(value_name = "BACKUP")]
        backups: Vec<String>,
        #[arg(long)]
        repo: PathBuf,
        /// Check that everything is there, but do not read the chunks.
        #[arg(long)]
        quick: bool,
        /// Also read what no backup needs, and mark packs with damaged content, so that the next
        /// backup stores it again. No backup may run in the meantime.
        #[arg(long, conflicts_with_all = ["quick", "backups"])]
        retire_damaged: bool,
    },
    /// Free the space of what no backup needs. It is only marked at first, and deleted by another
    /// run at least 72 hours later.
    Prune {
        #[arg(long)]
        repo: PathBuf,
        /// Report what would be done, but change nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Write a new index from the packs, for example after an index file was lost or damaged.
    RebuildIndex {
        #[arg(long)]
        repo: PathBuf,
    },
}

fn chunk_size(value: &str) -> Result<ChunkSize, &'static str> {
    let bytes = value.parse().ok();
    bytes
        .and_then(|bytes| ChunkSize::new(bytes).ok())
        .ok_or("expected a power of two from 65536 to 4194304")
}

fn sector_size(value: &str) -> Result<u32, &'static str> {
    let bytes = value.parse().ok();
    bytes
        .filter(|&bytes| SectorSize::new(bytes).is_some())
        .ok_or("expected 512 or 4096")
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return usage(&error),
    };
    let context = commands::context(&cli.command);
    match commands::run(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            let message = failure.message(&context);
            // Nothing is left to do if standard error cannot be written.
            let _ = writeln!(io::stderr(), "error: {}", text::escape(&message));
            ExitCode::from(failure.exit_code())
        }
    }
}

/// Prints help or what is wrong with the arguments, which the message repeats.
fn usage(error: &clap::Error) -> ExitCode {
    let rendered = error.render().to_string();
    // An argument with a line break must not be able to add lines of its own.
    let hostile = env::args_os().any(|arg| arg.to_string_lossy().chars().any(char::is_control));
    let message = if hostile {
        text::escape(rendered.trim_end()) + "\n"
    } else {
        rendered
            .split('\n')
            .map(text::escape)
            .collect::<Vec<_>>()
            .join("\n")
    };
    if error.use_stderr() {
        let _ = write!(io::stderr(), "{message}");
        return ExitCode::from(failure::USAGE);
    }
    match write!(io::stdout(), "{message}") {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(failure::OTHER),
    }
}
