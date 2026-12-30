//! Virtual disks for tests. Each is a new, empty image that is detached and deleted when it is
//! dropped, also by a panic (write-guard FR-11, FR-12).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fmt, fs, io, process, thread};

use skugga_guard::MARKER;
use skugga_guard::ledger::{Entry, FOLDERS, FileIdentity};

use super::ledger::{self, Ledger, Making};
use super::programs::{Diskpart, Image, Request};

/// Another test with a disk takes a minute or more, because of the pauses of `diskpart`.
const LEDGER_LIMIT: Duration = Duration::from_secs(20 * 60);

/// Runs `diskpart`, or what stands for it in a test of the harness.
type Run = Box<dyn Fn(Request) -> Result<String, String>>;

/// Makes the images of one test. Only one exists on the computer at any time, so an image that
/// is in the ledger at the start belongs to a run that was killed.
pub struct Harness {
    directory: PathBuf,
    ledger: RefCell<Ledger>,
    run: Run,
}

impl Harness {
    /// Fails on every computer other than a hosted runner.
    #[cfg(windows)]
    pub fn start() -> Result<Self, String> {
        let program_data = explain("the folder for all users", skugga_os::program_data())?;
        let variable = |name: &str| std::env::var(name).ok();
        Self::for_computer(&program_data, variable, ledger::FOR_ADMINISTRATORS)
    }

    /// Changes nothing if the computer is refused. `variable` reads an environment variable.
    pub fn for_computer(
        program_data: &Path,
        variable: impl Fn(&str) -> Option<String>,
        making: Making,
    ) -> Result<Self, String> {
        let [product, images] = FOLDERS.map(Path::new);
        let product = program_data.join(product);
        let directory = product.join(images);
        let diskpart = Diskpart::new(&directory, variable)?;
        explain("the folder of skugga", (making.folder)(&product))?;
        let run = Box::new(move |request: Request| diskpart.run(request));
        let harness = Self::new(&directory, making, run)?;
        // After the start, which makes sure that no other harness does the same.
        match (making.file)(&product.join(MARKER)) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                Err(format!("the marker: {error}"))
            }
            _ => Ok(harness),
        }
    }

    /// Waits for other tests with a disk, and removes what a killed run left.
    pub fn new(directory: &Path, making: Making, run: Run) -> Result<Self, String> {
        explain("the directory for images", (making.folder)(directory))?;
        let ledger = explain("the ledger", Ledger::open(directory, making, LEDGER_LIMIT))?;
        // Not before, because the holder of the ledger may be a test that changes the rights.
        for folder in directory.ancestors().take(2) {
            expect_protected(folder, making)?;
        }
        let harness = Self {
            directory: directory.to_owned(),
            ledger: RefCell::new(ledger),
            run,
        };
        for entry in explain("the ledger", ledger::read(directory))? {
            harness.remove_leftover(entry)?;
        }
        Ok(harness)
    }

    /// Makes an image and writes it down in the ledger. It is not attached yet.
    pub fn create(&self, name: &str) -> Result<Vhdx<'_>, String> {
        let time = explain("the clock", SystemTime::now().duration_since(UNIX_EPOCH))?;
        let name = format!("{name}-{}-{}.vhdx", process::id(), time.as_nanos());
        let image = Image::new(&self.directory, self.directory.join(name))?;
        let vhdx = Vhdx {
            harness: self,
            image,
        };
        (self.run)(Request::Create(&vhdx.image))?;
        let identity = explain("the new image", FileIdentity::of(vhdx.path()))?;
        let entry = Entry {
            path: vhdx.path().to_owned(),
            identity: identity.ok_or("diskpart made no image")?,
        };
        explain("the ledger", self.ledger.borrow_mut().add(entry))?;
        Ok(vhdx)
    }

    /// What Windows says about all attached images, with their paths.
    pub fn attached(&self) -> Result<String, String> {
        (self.run)(Request::List)
    }

    fn remove_leftover(&self, entry: Entry) -> Result<(), String> {
        let image = Image::new(&self.directory, entry.path)?;
        let identity = explain("an old image", FileIdentity::of(image.path()))?;
        if identity == Some(entry.identity) {
            return self.remove(&image);
        }
        // Deleted already, or another file has its name now.
        self.forget(&image)
    }

    /// Keeps the entry if the image cannot be deleted, so that the next start tries again.
    fn remove(&self, image: &Image) -> Result<(), String> {
        // Fails if it is not attached. If it still is, it cannot be deleted.
        let detached = (self.run)(Request::Detach(image));
        match fs::remove_file(image.path()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                let image = image.path().display();
                Err(format!("{image} stays: {error}; detaching: {detached:?}"))
            }
            _ => self.forget(image),
        }
    }

    fn forget(&self, image: &Image) -> Result<(), String> {
        explain("the ledger", self.ledger.borrow_mut().remove(image.path()))
    }
}

/// An image that this test made.
pub struct Vhdx<'a> {
    harness: &'a Harness,
    image: Image,
}

impl Vhdx<'_> {
    pub fn path(&self) -> &Path {
        self.image.path()
    }

    pub fn attach(&self) -> Result<(), String> {
        (self.harness.run)(Request::Attach(&self.image)).map(drop)
    }
}

impl Drop for Vhdx<'_> {
    fn drop(&mut self) {
        match self.harness.remove(&self.image) {
            Ok(()) => {}
            // A second panic would end the process without the message of the first one.
            Err(error) if thread::panicking() => eprintln!("{error}"),
            Err(error) => panic!("{error}"),
        }
    }
}

fn expect_protected(folder: &Path, making: Making) -> Result<(), String> {
    if explain("the rights", (making.is_protected)(folder))? {
        Ok(())
    } else {
        Err(format!("others can change {}", folder.display()))
    }
}

fn explain<T, E: fmt::Display>(what: &str, result: Result<T, E>) -> Result<T, String> {
    result.map_err(|error| format!("{what}: {error}"))
}
