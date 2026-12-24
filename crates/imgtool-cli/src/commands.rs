//! The commands. Standard output gets results only.

use std::cell::Cell;
use std::io::{self, Write};
use std::path::Path;

use imgtool_engine::backup::{BackupOptions, Control, backup};
use imgtool_engine::image::ImageFile;
use imgtool_engine::progress::Progress;
use imgtool_engine::report::{Report, Warning};
use imgtool_format::config::ChunkSize;
use imgtool_format::manifest::SourceKind;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::{CreateOptions, Repository};

use crate::Command;
use crate::text::{escape, utc, with_causes};

/// Why a command failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Failure {
    #[error(transparent)]
    Engine(#[from] imgtool_engine::Error),
    #[error("writing the result failed")]
    Output(#[from] io::Error),
}

impl From<imgtool_repo::Error> for Failure {
    fn from(error: imgtool_repo::Error) -> Self {
        Self::Engine(error.into())
    }
}

pub(crate) fn run(command: Command) -> Result<(), Failure> {
    let out = &mut io::stdout().lock();
    match command {
        Command::Init { repo, chunk_size } => init(out, &repo, chunk_size),
        Command::Backup {
            image,
            repo,
            label,
            sector_size,
        } => {
            let label = label.unwrap_or_else(|| file_name(&image));
            let options = BackupOptions { label, sector_size };
            back_up(out, &image, &repo, &options)
        }
        Command::List { repo } => list(out, &repo),
    }
}

fn init(out: &mut dyn Write, repo: &Path, chunk_size: Option<ChunkSize>) -> Result<(), Failure> {
    let options = CreateOptions {
        chunk_size: chunk_size.unwrap_or(ChunkSize::DEFAULT).bytes(),
        ..CreateOptions::default()
    };
    let repository = Repository::create(repo, &options)?;
    writeln!(out, "created repository {}", repository.id())?;
    Ok(())
}

fn file_name(path: &Path) -> String {
    // A path without one is no regular file, so no backup gets this label.
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn back_up(
    out: &mut dyn Write,
    image: &Path,
    repo: &Path,
    options: &BackupOptions,
) -> Result<(), Failure> {
    let source = ImageFile::open(image)?;
    let repository = Repository::open(repo)?;
    let shown = Cell::new(None);
    let control = Control {
        progress: &|progress| show(&progress, &shown),
        // Ctrl-C ends the process, which is as safe as a crash (image-backup A-02).
        cancel: &CancelToken::default(),
    };
    let report = backup(&source, &repository, options, &control)?;
    for warning in &report.warnings {
        let _ = writeln!(io::stderr(), "warning: {}", escape(&describe(warning)));
    }
    print_report(out, &report)?;
    Ok(())
}

/// One line for each new percentage, which keeps logs short.
fn show(progress: &Progress, shown: &Cell<Option<u128>>) {
    let Progress {
        done,
        total,
        new_bytes,
        ..
    } = *progress;
    let percent = (u128::from(done) * 100)
        .checked_div(u128::from(total))
        .unwrap_or(100);
    if shown.replace(Some(percent)) == Some(percent) {
        return;
    }
    // Progress that cannot be shown must not stop the backup.
    let _ = writeln!(
        io::stderr(),
        "progress: {percent}% ({done} of {total} bytes), {new_bytes} new bytes"
    );
}

fn describe(warning: &Warning) -> String {
    match warning {
        Warning::AllSectorsStored { partition, reason } => {
            format!("partition {partition}: free space was stored too: {reason}")
        }
        Warning::DamagedIndex { file } => {
            format!("{file} is damaged; what only it lists was stored again")
        }
    }
}

fn print_report(out: &mut dyn Write, report: &Report) -> io::Result<()> {
    writeln!(out, "backup: {}", report.backup_id)?;
    writeln!(out, "used bytes: {}", report.used_bytes)?;
    writeln!(out, "new chunks: {}", report.new_chunks)?;
    writeln!(out, "reused chunks: {}", report.reused_chunks)?;
    writeln!(out, "new bytes raw: {}", report.new_raw_bytes)?;
    writeln!(out, "new bytes stored: {}", report.new_stored_bytes)?;
    writeln!(out, "duration: {:.3} s", report.duration.as_secs_f64())?;
    let outside = report.bytes_outside_partitions;
    writeln!(out, "bytes outside partitions: {outside}")
}

/// One line per backup, with the label last because it may contain anything.
fn list(out: &mut dyn Write, repo: &Path) -> Result<(), Failure> {
    let repository = Repository::open(repo)?;
    let backups = repository.backups()?;
    for backup in backups.valid {
        let disk = repository.manifest(&backup.id)?.content().disk.clone();
        let size = disk
            .total_sectors
            .saturating_mul(disk.logical_sector_size.into());
        let source = match backup.info.source {
            SourceKind::Disk => "disk",
            SourceKind::Volume => "volume",
            SourceKind::ImageFile => "image file",
        };
        let (id, time) = (backup.id, utc(backup.info.created));
        let label = escape(&backup.info.label);
        writeln!(out, "{id}  {time}  {source}  {size} bytes  {label}")?;
    }
    for damaged in backups.damaged {
        let cause = escape(&with_causes(&damaged.error));
        writeln!(out, "damaged  {}  {cause}", damaged.file)?;
    }
    Ok(())
}
