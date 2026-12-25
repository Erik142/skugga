//! The command `forget`.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;

use imgtool_format::header::ObjectId;
use imgtool_repo::list::Backup;
use imgtool_repo::{Error, Repository};

use crate::commands::{find_even_damaged, summary};
use crate::failure::Failure;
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

    // Checks the ids again, because nothing was locked while the question was open.
    repository.forget(&ids)?;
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
    use super::*;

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
