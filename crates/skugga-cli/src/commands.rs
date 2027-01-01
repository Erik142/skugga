//! The commands. Standard output gets results only.

use std::cell::Cell;
use std::io::{self, Write};
use std::path::Path;

use skugga_engine::backup::Control;
use skugga_engine::progress::{Phase, Progress};
use skugga_engine::report::{RestoreReport, UnreadablePartition};
use skugga_engine::restore::restore;
use skugga_engine::target_file::{Existing, TargetFile};
use skugga_format::config::ChunkSize;
use skugga_format::header::ObjectId;
use skugga_format::manifest::SourceKind;
use skugga_repo::cancel::CancelToken;
use skugga_repo::list::Backup;
use skugga_repo::{CreateOptions, Error, Repository};

use crate::Command;
use crate::backup::back_up;
use crate::disks;
use crate::failure::{Failure, expect_manifests};
use crate::forget::forget;
use crate::output::{Results, settle, warn_of_names};
use crate::prune::{prune, rebuild_index};
use crate::text::{escape, utc, with_causes};
use crate::verify::{retire, verify};

pub(crate) fn run(command: Command) -> Result<(), Failure> {
    let out = &mut io::stdout().lock();
    match command {
        Command::Init { repo, chunk_size } => init(out, &repo, chunk_size),
        Command::Backup(args) => back_up(out, args),
        Command::Disks => disks::list(out),
        Command::Restore {
            backup,
            target,
            repo,
            overwrite,
        } => restore_file(out, &repo, &backup, (&target, overwrite)),
        Command::List { repo } => list(out, &repo),
        Command::Forget { backups, repo, yes } => forget(out, &repo, &backups, yes),
        Command::Verify {
            repo,
            retire_damaged: true,
            ..
        } => retire(out, &repo),
        Command::Verify {
            backups,
            repo,
            quick,
            ..
        } => verify(out, &repo, &backups, quick),
        Command::Prune { repo, dry_run } => prune(out, &repo, dry_run),
        Command::RebuildIndex { repo } => rebuild_index(out, &repo),
    }
}

fn init(out: &mut dyn Write, repo: &Path, chunk_size: Option<ChunkSize>) -> Result<(), Failure> {
    let options = CreateOptions {
        chunk_size: chunk_size.unwrap_or(ChunkSize::DEFAULT).bytes(),
        ..CreateOptions::default()
    };
    let repository = Repository::create(repo, &options)?;
    warn_of_names(&mut io::stderr(), &repository);
    let written = writeln!(out, "created repository {}", repository.id());
    written.map_err(|source| Failure::DoneUnreported {
        done: "the repository was created",
        source,
    })
}

fn restore_file(
    out: &mut dyn Write,
    repo: &Path,
    prefix: &str,
    (target, overwrite): (&Path, bool),
) -> Result<(), Failure> {
    let existing = if overwrite {
        Existing::Overwrite
    } else {
        Existing::Refuse
    };
    let repository = Repository::open(repo)?;
    let backup = find_backup(&repository, prefix)?;
    let mut target = TargetFile::open(target, repo, existing)?;
    let shown = Cell::new(None);
    let control = Control {
        progress: &|progress| show(&progress, &shown),
        // Ctrl-C ends the process. What that leaves of the target has no valid partition table.
        cancel: &CancelToken::default(),
    };
    let report = restore(&repository, &backup, &mut target, &control)?;
    warn_of_unreadable(&mut io::stderr(), &report.unreadable);
    print_restore_report(out, &backup, &report)
        .map_err(|source| Failure::RestoreUnreported { source })
}

/// The only backup whose id starts with `prefix`.
fn find_backup(repository: &Repository, prefix: &str) -> Result<ObjectId, Failure> {
    let matches = repository.backups_with_prefix(prefix)?;
    match matches[..] {
        [] => Err(Failure::UnknownBackup),
        [backup] => Ok(backup),
        _ => Err(Failure::AmbiguousBackup { matches }),
    }
}

/// Like [`find_backup`] for commands that accept a damaged backup, which must be given by its whole
/// id. One of a newer version is not damaged, so that its error says what to do.
pub(crate) fn find_even_damaged(
    repository: &Repository,
    prefix: &str,
) -> Result<ObjectId, Failure> {
    let backup = find_backup(repository, prefix)?;
    if prefix.len() == backup.to_string().len() {
        return Ok(backup);
    }
    match repository.manifest(&backup) {
        Ok(_) => Ok(backup),
        Err(Error::Corrupt { .. }) => Err(Failure::DamagedBackup { backup }),
        Err(error) => Err(error.into()),
    }
}

/// What a command was doing, for its error message. It names the paths.
pub(crate) fn context(command: &Command) -> String {
    match command {
        Command::Init { repo, .. } => format!("cannot create a repository at {}", repo.display()),
        Command::Backup(args) => args.context(),
        Command::Disks => "cannot list the disks".to_owned(),
        Command::Restore {
            backup,
            target,
            repo,
            ..
        } => {
            let (target, repo) = (target.display(), repo.display());
            format!("cannot restore backup {backup} from {repo} to {target}")
        }
        Command::List { repo } => format!("cannot list {}", repo.display()),
        Command::Forget { repo, .. } => format!("cannot forget backups in {}", repo.display()),
        Command::Verify { repo, .. } => format!("cannot verify {}", repo.display()),
        Command::Prune { repo, .. } => format!("cannot prune {}", repo.display()),
        Command::RebuildIndex { repo } => {
            format!("cannot rebuild the index of {}", repo.display())
        }
    }
}

/// One line for each new percentage of a phase, which keeps logs short.
pub(crate) fn show(progress: &Progress, shown: &Cell<Option<(Phase, u128)>>) {
    let Progress {
        phase,
        done,
        total,
        new_bytes,
    } = *progress;
    let percent = (u128::from(done) * 100)
        .checked_div(u128::from(total))
        .unwrap_or(100);
    if shown.replace(Some((phase, percent))) == Some((phase, percent)) {
        return;
    }
    let reached = format!("{percent}% ({done} of {total} bytes)");
    let line = match phase {
        Phase::Store => format!("{reached}, {new_bytes} new bytes"),
        Phase::Check => format!("checking {reached}"),
        Phase::Write => format!("writing {reached}"),
        Phase::ReadBack => format!("reading back {reached}"),
    };
    // Progress that cannot be shown must not stop the operation.
    let _ = writeln!(io::stderr(), "progress: {line}");
}

fn warn_of_unreadable(err: &mut dyn Write, partitions: &[UnreadablePartition]) {
    for partition in partitions {
        let UnreadablePartition {
            number,
            name,
            bytes,
        } = partition;
        // The name comes last because it may contain anything.
        let _ = writeln!(
            err,
            "warning: partition {number}: {bytes} bytes could not be read when the backup was \
             made and are zeros now: {}",
            escape(name)
        );
    }
}

fn print_restore_report(
    out: &mut dyn Write,
    backup: &ObjectId,
    report: &RestoreReport,
) -> io::Result<()> {
    writeln!(out, "restored: {backup}")?;
    writeln!(out, "bytes written: {}", report.written_bytes)?;
    writeln!(out, "duration: {:.3} s", report.duration.as_secs_f64())?;
    for partition in &report.unstored {
        // The name comes last because it may contain anything.
        let (number, name) = (partition.number, escape(&partition.name));
        writeln!(
            out,
            "partition {number} was recorded without content and reads as zeros: {name}"
        )?;
    }
    Ok(())
}

/// One line about a backup, with the label last because it may contain anything.
pub(crate) fn summary(backup: &Backup) -> String {
    let (info, size) = (&backup.info, backup.disk_bytes);
    let source = match info.source {
        SourceKind::Disk => "disk",
        SourceKind::Volume => "volume",
        SourceKind::ImageFile => "image file",
    };
    let (id, time) = (backup.id, utc(info.created));
    let label = escape(&info.label);
    let unreadable = match backup.unreadable_bytes {
        0 => String::new(),
        bytes => format!("  {bytes} bytes unreadable"),
    };
    let writers = match backup.failed_writers {
        0 => String::new(),
        count => format!("  failed writers: {count}"),
    };
    let computer = match info.host.as_str() {
        "" => String::new(),
        host => format!("  computer: {}", escape(host)),
    };
    format!("{id}  {time}  {source}  {size} bytes{unreadable}{writers}{computer}  {label}")
}

fn list(out: &mut dyn Write, repo: &Path) -> Result<(), Failure> {
    let repository = Repository::open(repo)?;
    let backups = repository.backups()?;
    let mut out = Results::new(out);
    for backup in backups.valid {
        writeln!(out, "{}", summary(&backup))?;
    }
    let mut causes = Vec::new();
    for damaged in backups.damaged {
        let cause = escape(&with_causes(&damaged.error));
        writeln!(out, "damaged  {}  {cause}", damaged.file)?;
        causes.push(damaged.error.into());
    }
    let written = out.finish().map_err(Failure::from);
    let verdict = Failure::unless_all_usable(&causes).and_then(|()| expect_manifests(&repository));
    settle(verdict, written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_partitions_with_unreadable_parts_are_escaped() {
        let partition = UnreadablePartition {
            number: 1,
            name: "a\x1b[2J\nb".into(),
            bytes: 512,
        };
        let mut err = Vec::new();
        warn_of_unreadable(&mut err, &[partition]);
        let err = String::from_utf8(err).unwrap();
        assert!(
            err.starts_with("warning: partition 1: 512 bytes "),
            "{err:?}"
        );
        assert_eq!(err.lines().count(), 1, "{err:?}");
        assert!(!err.contains('\x1b'), "{err:?}");
    }
}
