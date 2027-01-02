//! The harness for disk images: what it asks of `diskpart`, its ledger, and its cleanup after a
//! failure (write-guard FR-11, FR-12).

#[path = "vhdx_harness/copies.rs"]
mod copies;
#[path = "vhdx_harness/images.rs"]
mod images;
#[path = "common/ledger.rs"]
mod ledger;
#[path = "common/links.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod links;
#[path = "vhdx_harness/start.rs"]
mod start;
#[path = "common/vhdx.rs"]
#[allow(dead_code, reason = "shared with the tests of the guard")]
mod vhdx;

use std::cell::RefCell;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use std::{fs, mem, slice, thread};

use ledger::{Ledger, PLAIN};
use skugga_guard::MARKER;
use skugga_guard::ledger::{Entry, FOLDERS, FileIdentity, NAME};
use vhdx::Harness;
use vhdx::programs::{Machine, Request};

const LIMIT: Duration = Duration::from_secs(30);

/// Stands for `diskpart`: images are plain files, and it knows which ones are attached.
#[derive(Default)]
struct Disks {
    attached: Vec<PathBuf>,
    /// In this order.
    detached: Vec<PathBuf>,
    failed: usize,
    detach_fails: bool,
    /// Attaches also what is not in the ledger.
    accepts_unlisted: bool,
}

impl Disks {
    fn run(&mut self, request: Request) -> Result<String, String> {
        match request {
            Request::Create(image)
            | Request::CreateLarge(image)
            | Request::CreateSized { image, .. } => {
                fs::write(image.path(), "image").unwrap();
            }
            Request::CreateChild { child, parent } => {
                assert!(parent.path().exists(), "no parent");
                fs::write(child.path(), "child").unwrap();
            }
            Request::Attach(image) | Request::AttachReadOnly(image) => {
                let listed = self.accepts_unlisted || is_listed(image.path());
                assert!(listed, "attached before it was recorded");
                self.attached.push(image.path().to_owned());
            }
            Request::Detach(image) => self.detach(image.path())?,
            Request::Selected(_) | Request::List => {}
        }
        let lines = self.attached.iter().map(|path| path.display().to_string());
        Ok(lines.collect::<Vec<_>>().join("\n"))
    }

    fn detach(&mut self, image: &Path) -> Result<(), String> {
        let found = self.attached.iter().position(|path| path == image);
        match found {
            Some(index) if !self.detach_fails => {
                self.detached.push(self.attached.remove(index));
                Ok(())
            }
            _ => {
                self.failed += 1;
                Err("detach fails".to_owned())
            }
        }
    }
}

/// A computer with these disks. It answers no question, so nothing on them can be changed.
struct Fake(Rc<RefCell<Disks>>);

impl Machine for Fake {
    fn run(&self, request: Request) -> Result<String, String> {
        self.0.borrow_mut().run(request)
    }
}

fn harness(directory: &Path, disks: &Rc<RefCell<Disks>>) -> Result<Harness, String> {
    Harness::new(directory, PLAIN, Box::new(Fake(Rc::clone(disks))))
}

/// Shows that no program is started.
struct NoPrograms;

impl Machine for NoPrograms {
    fn run(&self, _: Request) -> Result<String, String> {
        panic!("a program was started");
    }
}

fn is_listed(image: &Path) -> bool {
    let entries = ledger::read(image.parent().unwrap()).unwrap();
    entries.iter().any(|entry| entry.path == image)
}

fn is_attached(harness: &Harness, path: &Path) -> bool {
    let path = path.to_str().unwrap().to_lowercase();
    let attached = harness.attached().unwrap();
    println!("{attached}");
    attached.to_lowercase().contains(&path)
}

/// Write-guard AC-13, for the real `diskpart` and for the one of this file.
fn check_cleanup_after_a_failure(harness: &Harness) {
    let mut image = PathBuf::new();
    let failure = panic::catch_unwind(AssertUnwindSafe(|| {
        let vhdx = harness.create("failure").unwrap();
        vhdx.attach().unwrap();
        image = vhdx.path().to_owned();
        // Shows that the same checks would notice an image that was left.
        assert!(is_attached(harness, &image), "not reported as attached");
        assert!(is_listed(&image), "not in the ledger");
        panic!("the failure of a test");
    }));
    let failure = failure.unwrap_err();
    assert_eq!(failure.downcast_ref(), Some(&"the failure of a test"));
    assert!(!is_attached(harness, image.parent().unwrap()));
    assert!(!image.exists());
    assert!(!is_listed(&image));
}

/// Leaves an attached image behind, as a process does that is killed.
fn leave_an_image(harness: Harness) -> PathBuf {
    let vhdx = harness.create("leftover").unwrap();
    vhdx.attach().unwrap();
    let image = vhdx.path().to_owned();
    mem::forget(vhdx);
    // Before the lock is gone, because the next holder may be another test, and removes it.
    assert!(image.exists() && is_listed(&image));
    drop(harness);
    image
}

#[cfg(windows)]
#[test]
fn harness_cleans_up_after_a_failure() {
    check_cleanup_after_a_failure(&Harness::start().unwrap());
}

#[cfg(windows)]
#[test]
fn next_start_removes_an_attached_image() {
    let image = leave_an_image(Harness::start().unwrap());
    let harness = Harness::start().unwrap();
    assert!(!is_attached(&harness, image.parent().unwrap()));
    assert!(!image.exists());
    assert!(!is_listed(&image));
}

/// The two folders, and the ledger, which exists as soon as an image was made.
#[cfg(windows)]
fn places_of_the_ledger(image: &Path) -> [PathBuf; 3] {
    let folder = image.parent().unwrap();
    let above = folder.parent().unwrap();
    [above.to_owned(), folder.to_owned(), folder.join(NAME)]
}

#[cfg(windows)]
#[test]
fn only_administrators_can_change_folders_ledger_and_marker() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("rights").unwrap();
    let places = places_of_the_ledger(vhdx.path());
    let marker = places[0].join(MARKER);
    for path in places.iter().chain([&marker]) {
        let protected = skugga_guard::ledger::is_protected(path).unwrap();
        assert!(protected, "{}", path.display());
    }
}

#[cfg(windows)]
fn icacls(path: &Path, arguments: &[&str]) {
    let system = std::env::var_os("SystemRoot").unwrap();
    let program = Path::new(&system).join("System32").join("icacls.exe");
    let mut command = std::process::Command::new(program);
    let output = command.arg(path).args(arguments).output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// Write-guard BR-04, with the ledger that the guard itself reads.
#[cfg(windows)]
#[test]
fn ledger_that_others_can_write_is_empty() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("rights").unwrap();
    let places = places_of_the_ledger(vhdx.path());
    let listed = ledger::read(&places[1]).unwrap();
    assert!(is_listed(vhdx.path()));
    assert_eq!(skugga_guard::ledger::read(), listed);
    for path in &places {
        // The group Users may write to the file, or add files to the folder.
        icacls(path, &["/grant", "*S-1-5-32-545:(WD)"]);
        let doubtful = skugga_guard::ledger::read();
        icacls(path, &["/remove:g", "*S-1-5-32-545"]);
        assert_eq!(doubtful, [], "{}", path.display());
        assert_eq!(skugga_guard::ledger::read(), listed, "{}", path.display());
    }
}

#[test]
fn failure_removes_the_image_of_a_fake_disk() {
    let directory = tempfile::tempdir().unwrap();
    check_cleanup_after_a_failure(&harness(directory.path(), &Rc::default()).unwrap());
}

#[test]
fn next_start_removes_only_images_of_the_ledger() {
    let directory = tempfile::tempdir().unwrap();
    let disks = Rc::default();
    let listed = leave_an_image(harness(directory.path(), &disks).unwrap());
    let unlisted = directory.path().join("unlisted.vhdx");
    fs::write(&unlisted, "").unwrap();
    disks.borrow_mut().attached.push(unlisted.clone());

    drop(harness(directory.path(), &disks).unwrap());
    assert!(!listed.exists() && !is_listed(&listed));
    assert!(unlisted.exists());
    assert_eq!(disks.borrow().attached, [unlisted]);
}

#[test]
fn only_an_attached_image_is_detached() {
    let directory = tempfile::tempdir().unwrap();
    let disks = Rc::<RefCell<Disks>>::default();
    let harness = harness(directory.path(), &disks).unwrap();
    // It would fail, but is not asked for.
    drop(harness.create("never").unwrap());
    let image = harness.create("twice").unwrap();
    image.attach().unwrap();
    image.detach().unwrap();
    let path = image.path().to_owned();
    drop(image);
    assert_eq!(disks.borrow().detached, slice::from_ref(&path));
    assert_eq!(disks.borrow().failed, 0);
    assert!(!path.exists());
}

#[test]
fn next_start_keeps_a_file_that_replaced_an_image() {
    let directory = tempfile::tempdir().unwrap();
    let disks = Rc::default();
    let image = leave_an_image(harness(directory.path(), &disks).unwrap());
    // Kept under another name, so that its identity is not given to the new file.
    fs::rename(&image, image.with_extension("old")).unwrap();
    fs::write(&image, "another file").unwrap();

    drop(harness(directory.path(), &disks).unwrap());
    assert_eq!(fs::read(&image).unwrap(), b"another file");
    assert_eq!(disks.borrow().attached, slice::from_ref(&image));
    assert!(!is_listed(&image));
}

#[test]
fn failed_cleanup_stays_in_the_ledger() {
    let directory = tempfile::tempdir().unwrap();
    let disks = Rc::<RefCell<Disks>>::default();
    let image = leave_an_image(harness(directory.path(), &disks).unwrap());
    // On Windows an attached image cannot be deleted. Here a directory stands for that.
    disks.borrow_mut().detach_fails = true;
    fs::remove_file(&image).unwrap();
    fs::create_dir(&image).unwrap();
    let identity = FileIdentity::of(&image).unwrap().unwrap();
    let path = image.clone();
    let mut ledger = Ledger::open(directory.path(), PLAIN, LIMIT).unwrap();
    ledger.remove(&path).unwrap();
    ledger.add(Entry { path, identity }).unwrap();
    drop(ledger);

    let error = harness(directory.path(), &disks).err().unwrap();
    assert!(error.contains("detach fails"), "{error}");
    assert!(is_listed(&image));
}

#[test]
fn other_computers_are_refused() {
    let actions = ("GITHUB_ACTIONS", "true");
    let hosted = ("RUNNER_ENVIRONMENT", "github-hosted");
    let cases: [&[(&str, &str)]; 6] = [
        &[],
        &[actions],
        &[hosted],
        &[actions, ("RUNNER_ENVIRONMENT", "self-hosted")],
        &[("GITHUB_ACTIONS", "false"), hosted],
        &[("GITHUB_ACTIONS", ""), hosted],
    ];
    let program_data = tempfile::tempdir().unwrap();
    let place = program_data.path().to_str().unwrap();
    let deletion = |id| panic!("{id} is deleted");
    let start = |variables: &[(&str, &str)]| {
        let variables = [variables, &[("SystemRoot", place)]].concat();
        let find = |name: &str| variables.iter().find(|it| it.0 == name);
        let variable = |name: &str| find(name).map(|it| it.1.to_owned());
        Harness::for_computer(program_data.path(), variable, PLAIN, Some(deletion))
    };
    for case in cases {
        let error = start(case).err().unwrap_or_default();
        assert!(error.contains("GitHub-hosted"), "{case:?}: {error}");
        assert_eq!(fs::read_dir(place).unwrap().count(), 0, "{case:?}");
    }
    // Starts no program, because no image is left. The second start finds everything made.
    let marker = program_data.path().join(FOLDERS[0]).join(MARKER);
    for _ in 0..2 {
        start(&[actions, hosted]).unwrap();
        assert!(marker.is_file());
    }
}

fn entry(directory: &Path, name: &str) -> Entry {
    let path = directory.join(name);
    fs::write(&path, "").unwrap();
    let identity = FileIdentity::of(&path).unwrap().unwrap();
    Entry { path, identity }
}

#[test]
fn ledger_changes_exclude_each_other() {
    let directory = tempfile::tempdir().unwrap();
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let entries = names.map(|name| entry(directory.path(), name));
    let add = |entry: &Entry| {
        let mut ledger = Ledger::open(directory.path(), PLAIN, LIMIT).unwrap();
        ledger.add(entry.clone()).unwrap();
    };
    thread::scope(|scope| {
        for entry in &entries {
            scope.spawn(move || add(entry));
        }
    });
    let mut listed = ledger::read(directory.path()).unwrap();
    listed.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(listed, entries);

    let mut ledger = Ledger::open(directory.path(), PLAIN, LIMIT).unwrap();
    let second = Ledger::open(directory.path(), PLAIN, Duration::ZERO);
    assert!(second.is_err(), "opened twice");
    for entry in &entries[1..] {
        ledger.remove(&entry.path).unwrap();
    }
    assert_eq!(ledger::read(directory.path()).unwrap(), entries[..1]);
}

#[test]
fn damaged_or_linked_ledger_counts_as_empty() {
    let directory = tempfile::tempdir().unwrap();
    let read = || ledger::read(directory.path()).unwrap();
    assert_eq!(read(), []);
    let expected = entry(directory.path(), "a");
    let mut ledger = Ledger::open(directory.path(), PLAIN, LIMIT).unwrap();
    ledger.add(expected.clone()).unwrap();
    let file = directory.path().join(NAME);
    let intact = fs::read_to_string(&file).unwrap();

    for end in 0..intact.len() {
        fs::write(&file, &intact[..end]).unwrap();
        assert_eq!(read(), [], "{:?}", &intact[..end]);
    }
    for damaged in [format!("{intact}\n"), intact.replacen('1', "2", 1)] {
        fs::write(&file, &damaged).unwrap();
        assert_eq!(read(), [], "{damaged:?}");
    }
    let real = directory.path().join("real");
    fs::write(&real, &intact).unwrap();
    fs::remove_file(&file).unwrap();
    links::symlink(&real, &file);
    assert_eq!(read(), []);
    // A change replaces it.
    ledger.add(expected.clone()).unwrap();
    assert_eq!(read(), [expected]);
}
