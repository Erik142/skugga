use std::cell::Cell;
use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;

use super::super::{FileIdentity, render};
use super::*;

/// A valid ledger in its place below a folder that stands for `%ProgramData%`.
struct Sample {
    base: TempDir,
    entries: Vec<Entry>,
}

impl Sample {
    fn new() -> Self {
        let entries = vec![Entry {
            path: PathBuf::from("/images/a.vhdx"),
            identity: FileIdentity { volume: 1, file: 2 },
        }];
        let sample = Self {
            base: tempfile::tempdir().unwrap(),
            entries,
        };
        let [.., folder, ledger] = sample.places();
        fs::create_dir_all(folder).unwrap();
        fs::write(ledger, render(&sample.entries)).unwrap();
        assert_eq!(sample.read(), sample.entries);
        sample
    }

    /// The two folders and the ledger.
    fn places(&self) -> [PathBuf; 3] {
        let first = self.base.path().join("skugga");
        let second = first.join("test-vhdx");
        let ledger = second.join("ledger.txt");
        [first, second, ledger]
    }

    fn read(&self) -> Vec<Entry> {
        read_below(self.base.path(), |_| Ok(true)).unwrap_or_default()
    }
}

fn symlink(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link).unwrap();
    } else {
        std::os::windows::fs::symlink_file(target, link).unwrap();
    }
}

#[test]
fn missing_or_damaged_ledger_is_empty() {
    let sample = Sample::new();
    let [_, _, ledger] = sample.places();
    let intact = fs::read(&ledger).unwrap();
    fs::write(&ledger, &intact[1..]).unwrap();
    assert_eq!(sample.read(), [], "damaged");
    fs::remove_file(&ledger).unwrap();
    assert_eq!(sample.read(), [], "missing");
    fs::create_dir(&ledger).unwrap();
    assert_eq!(sample.read(), [], "a folder");

    let nothing = tempfile::tempdir().unwrap();
    let read = read_below(nothing.path(), |_| Ok(true));
    assert_eq!(read.unwrap_or_default(), [], "no folder");
}

#[test]
fn linked_ledger_or_folder_is_empty() {
    for index in 0..3 {
        let sample = Sample::new();
        let place = &sample.places()[index];
        let real = sample.base.path().join("real");
        fs::rename(place, &real).unwrap();
        symlink(&real, place);
        assert_eq!(sample.read(), [], "{}", place.display());
    }
}

#[test]
fn ledger_with_a_second_hard_link_is_empty() {
    let sample = Sample::new();
    let [_, _, ledger] = sample.places();
    let second = sample.base.path().join("second");
    fs::hard_link(&ledger, &second).unwrap();
    assert_eq!(sample.read(), []);
    fs::remove_file(second).unwrap();
    assert_eq!(sample.read(), sample.entries);
}

#[test]
fn ledger_and_both_folders_must_be_trusted() {
    let sample = Sample::new();
    let read = |answers: [fn() -> io::Result<bool>; 3]| {
        let asked = Cell::new(0);
        let trusted = |_: &File| answers[asked.replace(asked.get() + 1)]();
        read_below(sample.base.path(), trusted).unwrap_or_default()
    };
    let yes = || Ok(true);
    assert_eq!(read([yes; 3]), sample.entries);
    for index in 0..3 {
        let mut answers: [fn() -> io::Result<bool>; 3] = [yes; 3];
        answers[index] = || Ok(false);
        assert_eq!(read(answers), [], "{index}");
        answers[index] = || Err(io::Error::other("no answer"));
        assert_eq!(read(answers), [], "{index} fails");
    }
}
