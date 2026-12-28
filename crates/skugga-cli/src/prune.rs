//! The commands `prune` and `rebuild-index`.

use std::io::{self, Write};
use std::path::Path;

use skugga_repo::cancel::CancelToken;
use skugga_repo::prune::{PruneReport, Undeleted};
use skugga_repo::rebuild::RebuildReport;
use skugga_repo::storage::ObjectName;
use skugga_repo::{Error, Repository};

use crate::failure::{Failure, reported};
use crate::output::{Results, settle, warn_of_names};
use crate::text::{escape, with_causes};
use crate::verify::{print_damage, warn_of_damage};

pub(crate) fn prune(out: &mut dyn Write, repo: &Path, dry_run: bool) -> Result<(), Failure> {
    let repository = Repository::open(repo)?;
    // Ctrl-C ends the process, which is as safe as a crash.
    let cancel = CancelToken::default();
    if dry_run {
        let report = repository.prune_dry_run(&cancel)?;
        let mut out = Results::new(out);
        writeln!(
            out,
            "dry run: nothing was changed; this is what `skugga prune` would do"
        )?;
        let causes = print_prune_report(&mut out, report)?;
        let written = out.finish().map_err(Failure::from);
        return settle(Failure::unless_intact(&causes), written);
    }
    let outcome = repository.prune_reporting(&cancel);
    warn_of_names(&mut io::stderr(), &repository);
    let (report, failed) = reported(outcome)?;
    let undeleted = report.undeleted.len();
    let mut out = Results::new(out);
    let causes = print_prune_report(&mut out, report)?;
    let written = out.finish().map_err(|source| Failure::DoneUnreported {
        done: "the repository was pruned",
        source,
    });
    let verdict = match failed {
        None => Failure::unless_done(&causes, undeleted),
        Some(error) => Failure::after(&causes, error),
    };
    settle(verdict, written)
}

/// Returns what makes the command fail.
fn print_prune_report(
    out: &mut dyn Write,
    report: PruneReport,
) -> io::Result<Vec<skugga_engine::Error>> {
    let mut causes = Vec::new();
    if !report.has_backups {
        writeln!(
            out,
            "nothing was pruned: without any backup, everything would be deleted, and the \
             repository has no backups"
        )?;
        return Ok(causes);
    }
    print_counts(out, &report)?;
    print_undeleted(out, &report.undeleted)?;
    for damaged in report.damaged {
        let object = ObjectName::Pack(damaged.pack);
        if damaged.backups.is_empty() && !report.is_affected_unknown {
            warn_of_damage(&object, &damaged.error);
            continue;
        }
        print_damage(out, &object, &damaged.error, &damaged.backups)?;
        causes.push(damaged.error.into());
    }
    if !causes.is_empty() {
        writeln!(
            out,
            "`skugga verify` checks the rest; a new backup of a source that still has the data \
             stores it again"
        )?;
    }
    let unusable = report.unusable_tombstones;
    for tombstone in &unusable {
        print_damage(out, &tombstone.file, &tombstone.error, &[])?;
    }
    let mut errors = unusable.iter().map(|it| &it.error);
    if errors.any(|error| matches!(error, Error::Corrupt { .. })) {
        writeln!(
            out,
            "`skugga verify --retire-damaged` replaces damaged tombstones"
        )?;
    }
    causes.extend(unusable.into_iter().map(|it| it.error.into()));
    Ok(causes)
}

pub(crate) fn print_undeleted(out: &mut dyn Write, undeleted: &[Undeleted]) -> io::Result<()> {
    for Undeleted { file, error } in undeleted {
        writeln!(out, "not deleted: {file}  {}", escape(&with_causes(error)))?;
    }
    Ok(())
}

fn print_counts(out: &mut dyn Write, report: &PruneReport) -> io::Result<()> {
    writeln!(out, "deleted packs: {}", report.deleted.len())?;
    writeln!(out, "repacked packs: {}", report.repacked.len())?;
    writeln!(out, "retired packs: {}", report.retired.len())?;
    writeln!(out, "bytes freed: {}", report.bytes_freed)?;
    writeln!(out, "bytes waiting: {}", report.bytes_waiting)?;
    if report.is_sweep_skipped {
        writeln!(
            out,
            "nothing was deleted, because somebody was reading from the repository; prune again \
             later"
        )?;
    }
    if report.bytes_waiting > 0 {
        writeln!(
            out,
            "waiting packs are deleted by another `skugga prune` at least 72 hours after they \
             were retired"
        )?;
    }
    Ok(())
}

pub(crate) fn rebuild_index(out: &mut dyn Write, repo: &Path) -> Result<(), Failure> {
    let repository = Repository::open(repo)?;
    // Ctrl-C ends the process, which is as safe as a crash.
    let outcome = repository.rebuild_index(&CancelToken::default());
    warn_of_names(&mut io::stderr(), &repository);
    let report = outcome?;
    let mut out = Results::new(out);
    let causes = print_rebuild_report(&mut out, report)?;
    let written = out.finish().map_err(|source| Failure::DoneUnreported {
        done: "the index was rebuilt",
        source,
    });
    settle(Failure::unless_intact(&causes), written)
}

/// Returns what makes the command fail. A damaged index file does not, because it was replaced.
fn print_rebuild_report(
    out: &mut dyn Write,
    report: RebuildReport,
) -> io::Result<Vec<skugga_engine::Error>> {
    writeln!(out, "indexed packs: {}", report.indexed_packs)?;
    for file in &report.superseded_indexes {
        writeln!(out, "superseded index: {file}")?;
    }
    let packs = report.unreadable_packs.into_iter();
    let packs = packs.map(|it| (it.file, it.error));
    let indexes = report.unreadable_indexes.into_iter();
    let indexes = indexes.map(|it| (it.file, it.error));
    let mut causes = Vec::new();
    for (file, error) in packs.chain(indexes) {
        print_damage(out, &file, &error, &[])?;
        causes.push(error.into());
    }
    Ok(causes)
}
