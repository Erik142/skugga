//! The command `forget`.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;

use skugga_format::header::ObjectId;
use skugga_repo::list::Backup;
use skugga_repo::{Error, Repository};

use crate::commands::{find_even_damaged, summary};
use crate::failure::Failure;
use crate::output::warn_of_names;
use crate::text::{escape, with_causes};

/// `backups` are the starts of ids. Without `yes`, asks on the terminal before deleting.
pub(crate) fn forget(
    out: &mut dyn Write,
    repo: &Path,
    backups: &[String],
    yes: bool,
) -> Result<(), Failure> {
    let repository = Repository::open(repo)?;
    let found = backups.iter().map(|id| find_even_damaged(&repository, id));
    let mut ids = found.collect::<Result<Vec<_>, _>>()?;
    ids.sort_unstable();
    ids.dedup();

    let mut err = io::stderr().lock();
    // What cannot be shown must not be deleted.
    for id in &ids {
        writeln!(err, "to be deleted: {}", describe(&repository, id)?)?;
    }
    if !yes {
        let stdin = io::stdin().lock();
        if !stdin.is_terminal() {
            return Err(Failure::NoTerminal);
        }
        confirm(stdin, &mut err, ids.len())?;
    }

    delete((out, &mut err), &repository, &ids)
}

fn delete(
    (out, err): (&mut dyn Write, &mut dyn Write),
    repository: &Repository,
    ids: &[ObjectId],
) -> Result<(), Failure> {
    // Checks the ids again, because nothing was locked while the question was open.
    let forgotten = repository.forget(ids);
    warn_of_names(err, repository);
    forgotten?;
    let mut lines = ids.iter().map(|id| writeln!(out, "deleted backup: {id}"));
    lines
        .try_for_each(|line| line)
        .map_err(|source| Failure::ForgetUnreported { source })
}

/// One line. Fails for a backup that must not be deleted.
fn describe(repository: &Repository, backup: &ObjectId) -> Result<String, Failure> {
    match repository.manifest(backup) {
        Ok(manifest) => Ok(summary(&Backup::new(&manifest))),
        Err(error @ Error::Corrupt { .. }) => Ok(format!(
            "{backup}  damaged  {}",
            escape(&with_causes(&error))
        )),
        Err(error) => Err(error.into()),
    }
}

/// Asks once. Anything but "y" and "yes" means no, and so does an answer that cannot be read.
fn confirm(mut input: impl BufRead, prompt: &mut dyn Write, count: usize) -> Result<(), Failure> {
    write!(prompt, "delete {count} backups for good? Type y or yes: ")?;
    prompt.flush()?;
    let mut answer = Vec::new();
    let read = input.read_until(b'\n', &mut answer);
    match (read, answer.trim_ascii()) {
        (Ok(_), b"y" | b"yes") => Ok(()),
        _ => Err(Failure::NotConfirmed),
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use skugga_repo::CreateOptions;
    use skugga_repo::storage::{
        DirectoryFlush, FlushError, LocalStorage, ObjectName, Storage, VolumeKind,
    };

    use super::*;

    /// A share that does not offer to flush directories, or fails at it.
    #[derive(Debug)]
    struct Share {
        code: i32,
    }

    impl DirectoryFlush for Share {
        fn flush(&self, _: &Path) -> Result<(), FlushError> {
            Err(FlushError {
                source: io::Error::from_raw_os_error(self.code),
                volume: Some(VolumeKind::Share),
            })
        }
    }

    const BACKUP: ObjectId = ObjectId::from_bytes([7; 16]);
    /// What stays is made durable before anything is deleted.
    const KEPT: ObjectId = ObjectId::from_bytes([8; 16]);

    /// Deletes one of two backups, whose manifests are damaged. Returns the result and the two
    /// outputs.
    fn delete_from_share(code: i32) -> (Result<(), Failure>, String, String) {
        let directory = tempfile::tempdir().unwrap();
        drop(Repository::create(directory.path(), &CreateOptions::default()).unwrap());
        let storage = LocalStorage::new(directory.path());
        for id in [BACKUP, KEPT] {
            drop(storage.create_tmp(&id).unwrap());
            storage.publish(&id, &ObjectName::Manifest(id)).unwrap();
        }
        let storage = storage.with_directory_flush(Box::new(Share { code }));
        let repository = Repository::open_in(Box::new(storage)).unwrap();

        let (mut out, mut err) = (Vec::new(), Vec::new());
        let result = delete((&mut out, &mut err), &repository, &[BACKUP]);

        let left = LocalStorage::new(directory.path()).len(&ObjectName::Manifest(BACKUP));
        let is_deleted = left.is_err_and(|error| error.kind() == ErrorKind::NotFound);
        assert_eq!(is_deleted, result.is_ok(), "{result:?}");
        let [out, err] = [out, err].map(|text| String::from_utf8(text).unwrap());
        (result, out, err)
    }

    #[test]
    fn names_that_are_not_durable_are_a_warning() {
        let (result, out, err) = delete_from_share(1);
        result.unwrap();
        assert_eq!(out, format!("deleted backup: {BACKUP}\n"));
        assert!(err.starts_with("warning: names not durable: "), "{err}");
        assert_eq!(err.lines().count(), 1, "{err}");
    }

    #[test]
    fn a_failed_flush_is_no_warning() {
        let (result, out, err) = delete_from_share(1117);
        assert_eq!(result.unwrap_err().exit_code(), 1);
        assert_eq!((out.as_str(), err.as_str()), ("", ""));
    }

    #[test]
    fn only_y_and_yes_confirm() {
        let cases = [
            ("y\n", true),
            ("yes\r\n", true),
            ("", false),
            ("\n", false),
            ("\ny\n", false),
            ("n\n", false),
            ("no\n", false),
            ("ye\n", false),
            ("yes please\n", false),
            ("yn\n", false),
        ];
        for (input, confirmed) in cases {
            let mut prompt = Vec::new();
            let result = confirm(input.as_bytes(), &mut prompt, 3);
            let prompt = String::from_utf8(prompt).unwrap();
            assert!(prompt.contains("delete 3 backups"), "{prompt}");
            let code = result.err().map(|failure| failure.exit_code());
            assert_eq!(code, (!confirmed).then_some(1), "{input:?}");
        }
    }

    struct Broken;

    impl io::Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("no terminal"))
        }
    }

    #[test]
    fn answer_that_cannot_be_read_does_not_confirm() {
        // It is cut off, so it may not be the whole one.
        let input = io::Read::chain(&b"yes"[..], Broken);
        let result = confirm(io::BufReader::new(input), &mut Vec::new(), 1);
        assert!(matches!(result, Err(Failure::NotConfirmed)), "{result:?}");
    }
}
