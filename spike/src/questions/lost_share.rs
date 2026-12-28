//! Q6: the steps of a listing after the share was removed.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::place::{self, SHARES};
use crate::report::{Facts, code, error_code, say};

const FEW: usize = 3;
/// Too many for one answer of the server.
const MANY: usize = 8000;

/// Returns whether what it found is all there is.
type Step = Box<dyn FnMut() -> io::Result<bool>>;
/// Does what comes before the step while the share is there.
type Prepare = fn(&Path) -> io::Result<Step>;

const STEPS: [(&str, Prepare); 9] = [
    ("root_metadata", |share| {
        let root = share.to_owned();
        fs::metadata(&root)?;
        Ok(Box::new(move || fs::metadata(&root).map(|_| true)))
    }),
    ("directory_metadata", |share| {
        let directory = share.join("few");
        fs::metadata(share)?;
        Ok(Box::new(move || {
            fs::symlink_metadata(&directory).map(|_| true)
        }))
    }),
    ("read_dir", |share| {
        let directory = share.join("few");
        fs::symlink_metadata(&directory)?;
        Ok(Box::new(move || {
            count(fs::read_dir(&directory)?).map(|found| found == FEW)
        }))
    }),
    ("read_dir_known", |share| {
        let directory = share.join("few");
        count(fs::read_dir(&directory)?)?;
        Ok(Box::new(move || {
            count(fs::read_dir(&directory)?).map(|found| found == FEW)
        }))
    }),
    ("read_dir_half", |share| {
        let mut entries = fs::read_dir(share.join("many"))?;
        entries.next().transpose()?;
        let mut found = 1;
        Ok(Box::new(move || {
            found += count(entries.by_ref())?;
            println!("read_dir_half: {found} of {MANY}");
            Ok(found == MANY)
        }))
    }),
    ("entry_metadata", |share| {
        let path = first_entry(share)?;
        Ok(Box::new(move || fs::symlink_metadata(&path).map(|_| true)))
    }),
    ("entry_metadata_known", |share| {
        let path = first_entry(share)?;
        fs::symlink_metadata(&path)?;
        Ok(Box::new(move || fs::symlink_metadata(&path).map(|_| true)))
    }),
    ("open_file", |share| {
        let path = first_entry(share)?;
        Ok(Box::new(move || File::open(&path).map(|_| true)))
    }),
    ("try_exists", |share| {
        let directory = share.join("few");
        fs::metadata(share)?;
        Ok(Box::new(move || directory.try_exists()))
    }),
];

/// Stops at the first error.
fn count(entries: impl Iterator<Item = io::Result<fs::DirEntry>>) -> io::Result<usize> {
    let mut found = 0;
    for entry in entries {
        entry?;
        found += 1;
    }
    Ok(found)
}

fn first_entry(share: &Path) -> io::Result<PathBuf> {
    let entries: io::Result<Vec<_>> = fs::read_dir(share.join("few"))?.collect();
    entries?
        .first()
        .map(fs::DirEntry::path)
        .ok_or_else(|| io::ErrorKind::NotFound.into())
}

/// PASS: no step answers with 2, which `storage/local.rs` takes for a deleted file, and none
/// hides entries. MISLEADS: names the steps that do, so T-68 has to handle them.
/// `complete` is a right answer from the cache of the client.
pub fn listing_steps(directory: &Path, facts: &mut Facts) -> Result<String, String> {
    for (name, files) in [("few", FEW), ("many", MANY)] {
        let directory = directory.join(name);
        say("directory", fs::create_dir(&directory))?;
        for number in 0..files {
            let file = directory.join(format!("{number:060}.pack"));
            say("file", fs::write(file, ""))?;
        }
    }
    let share = place::share(SHARES[0], directory)?;
    let absent = fs::symlink_metadata(share.join(r"few\absent"));
    facts.note("absent_file_on_a_good_share", code(&absent));
    let absent = fs::symlink_metadata(share.join(r"absent\absent"));
    facts.note("absent_directory_on_a_good_share", code(&absent));
    place::unshare(SHARES[0])?;

    let (mut misleading, mut unknown) = (Vec::new(), Vec::new());
    for (name, prepare) in STEPS {
        match after_removal(directory, prepare) {
            Ok(answers) => {
                misleading.extend(misleads(name, &answers).then_some(name));
                facts.note(name, answers.join(","));
            }
            Err(error) => {
                unknown.push(name);
                facts.note(name, format!("[{error}]"));
            }
        }
    }
    Ok(match (misleading.is_empty(), unknown.is_empty()) {
        (false, _) => format!("MISLEADS({})", misleading.join(",")),
        (true, false) => format!("UNANSWERED({})", unknown.join(",")),
        (true, true) => "PASS".to_owned(),
    })
}

/// Takes a step at once, again, and when the client has forgotten what it knew.
fn after_removal(directory: &Path, prepare: Prepare) -> Result<Vec<String>, String> {
    let share = place::share(SHARES[0], directory)?;
    let step = prepare(&share);
    place::unshare(SHARES[0])?;
    let mut step = say("before the removal", step)?;
    let answers = [0, 0, 12].map(|pause| {
        thread::sleep(Duration::from_secs(pause));
        describe(step())
    });
    Ok(answers.to_vec())
}

fn misleads(name: &str, answers: &[String]) -> bool {
    // The rest of a half-read directory is empty once it was read.
    let count = if name == "read_dir_half" {
        1
    } else {
        answers.len()
    };
    let mut relevant = answers.iter().take(count);
    relevant.any(|answer| answer.starts_with("2(") || answer == "HIDES")
}

fn describe(answer: io::Result<bool>) -> String {
    match answer {
        Ok(true) => "complete".to_owned(),
        Ok(false) => "HIDES".to_owned(),
        Err(error) => error_code(&error),
    }
}
