//! Virtual disks for tests. Each is a new, empty image that is detached and deleted when it is
//! dropped, also by a panic (write-guard FR-11, FR-12).

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{fmt, fs, io, process, thread};

use skugga_guard::MARKER;
use skugga_guard::ledger::{Entry, FOLDERS, FileIdentity};

use super::ledger::{self, Ledger, Making};

pub mod aside;
pub mod disks;
pub mod fixed;
pub mod image;
pub mod names;
mod nested;
pub mod programs;
pub mod queries;
pub mod volumes;
#[cfg(windows)]
pub mod windows_disks;

use image::Image;
use programs::{Deletion, Machine, Programs, Request};

/// Another test with a disk takes a minute or more, because of the pauses of `diskpart`.
const LEDGER_LIMIT: Duration = Duration::from_secs(20 * 60);
/// A test that has the ledger may give others rights for a moment.
const RIGHTS_LIMIT: Duration = Duration::from_secs(2);
/// Windows may need a moment to add or remove a disk, and to close the file of the image.
const DISK_LIMIT: Duration = Duration::from_secs(15);

/// Makes the images of one test. Only one exists on the computer at any time, so an image that
/// is in the ledger at the start belongs to a run that was killed.
pub struct Harness {
    directory: PathBuf,
    making: Making,
    ledger: RefCell<Ledger>,
    machine: Box<dyn Machine>,
}

impl Harness {
    /// Fails on every computer other than a hosted runner.
    #[cfg(windows)]
    pub fn start() -> Result<Self, String> {
        Self::start_with(None)
    }

    /// As [`Harness::start`], and the harness can delete a snapshot, with this function.
    #[cfg(windows)]
    pub fn start_deleting(deletion: Deletion) -> Result<Self, String> {
        Self::start_with(Some(deletion))
    }

    #[cfg(windows)]
    fn start_with(deletion: Option<Deletion>) -> Result<Self, String> {
        let program_data = explain("the folder for all users", skugga_os::program_data())?;
        let variable = |name: &str| std::env::var(name).ok();
        Self::for_computer(
            &program_data,
            variable,
            ledger::FOR_ADMINISTRATORS,
            deletion,
        )
    }

    /// Changes nothing if the computer is refused. `variable` reads an environment variable.
    pub fn for_computer(
        program_data: &Path,
        variable: impl Fn(&str) -> Option<String>,
        making: Making,
        deletion: Option<Deletion>,
    ) -> Result<Self, String> {
        let [product, images] = FOLDERS.map(Path::new);
        let product = program_data.join(product);
        let directory = product.join(images);
        let programs = Programs::new(&directory, variable, deletion)?;
        explain("the folder of skugga", (making.folder)(&product))?;
        let harness = Self::new(&directory, making, Box::new(programs))?;
        // After the start, which makes sure that no other harness does the same.
        match (making.file)(&product.join(MARKER)) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                Err(format!("the marker: {error}"))
            }
            _ => Ok(harness),
        }
    }

    /// Waits for other tests with a disk, and removes what a killed run left.
    pub fn new(
        directory: &Path,
        making: Making,
        machine: Box<dyn Machine>,
    ) -> Result<Self, String> {
        // Before anything is made in them.
        if let Some(above) = directory.parent() {
            wait_until_protected(above, making)?;
        }
        explain("the directory for images", (making.folder)(directory))?;
        wait_until_protected(directory, making)?;
        let ledger = explain("the ledger", Ledger::open(directory, making, LEDGER_LIMIT))?;
        // Again, because nobody else changes the rights from now on.
        for folder in directory.ancestors().take(2) {
            expect_protected(folder, making)?;
        }
        let harness = Self {
            directory: directory.to_owned(),
            making,
            ledger: RefCell::new(ledger),
            machine,
        };
        // From the end, because a parent cannot be deleted while its child is attached.
        for entry in explain("the ledger", ledger::read(directory))?
            .into_iter()
            .rev()
        {
            harness.remove_leftover(entry)?;
        }
        Ok(harness)
    }

    /// Makes an image and writes it down in the ledger. It is not attached yet.
    pub fn create(&self, name: &str) -> Result<Vhdx<'_>, String> {
        let vhdx = self.create_unlisted(name)?;
        self.record(&vhdx)?;
        Ok(vhdx)
    }

    /// Makes an image that is not in the ledger. Only for tests of the guard (write-guard FR-11).
    /// A run that is killed leaves it behind.
    pub fn create_unlisted(&self, name: &str) -> Result<Vhdx<'_>, String> {
        let vhdx = self.name_image(name)?;
        self.machine.run(Request::Create(&vhdx.image))?;
        Ok(vhdx)
    }

    /// Makes a differencing image, and writes it down in the ledger. It must be dropped before
    /// its parent.
    pub fn create_child<'a>(&'a self, name: &str, parent: &'a Vhdx) -> Result<Vhdx<'a>, String> {
        let child = self.name_image(name)?;
        self.machine.run(Request::CreateChild {
            child: &child.image,
            parent: &parent.image,
        })?;
        self.record(&child)?;
        Ok(child)
    }

    /// The image does not exist yet.
    fn name_image(&self, name: &str) -> Result<Vhdx<'_>, String> {
        let image = self.image_at(self.directory.join(file_name(name)?))?;
        Ok(self.vhdx(image))
    }

    fn vhdx(&self, image: Image) -> Vhdx<'_> {
        Vhdx {
            harness: self,
            image,
            may_be_attached: Cell::new(false),
        }
    }

    fn record(&self, vhdx: &Vhdx) -> Result<(), String> {
        let identity = explain("the new image", FileIdentity::of(vhdx.path()))?;
        let entry = Entry {
            path: vhdx.path().to_owned(),
            identity: identity.ok_or("no image was made")?,
        };
        explain("the ledger", self.ledger.borrow_mut().add(entry))
    }

    /// What Windows says about all attached images, with their paths.
    pub fn attached(&self) -> Result<String, String> {
        self.machine.run(Request::List)
    }

    fn remove_leftover(&self, entry: Entry) -> Result<(), String> {
        let image = self.image_at(entry.path)?;
        let identity = explain("an old image", FileIdentity::of(image.path()))?;
        if identity == Some(entry.identity) {
            return self.remove(&image, true);
        }
        // Deleted already, or another file has its name now.
        self.forget(&image)
    }

    /// Keeps the entry if the image cannot be deleted, so that the next start tries again.
    fn remove(&self, image: &Image, may_be_attached: bool) -> Result<(), String> {
        // Fails if it is not attached. If it still is, it cannot be deleted.
        let detached = may_be_attached.then(|| self.machine.run(Request::Detach(image)));
        let limit = match detached {
            Some(Ok(_)) => DISK_LIMIT,
            _ => Duration::ZERO,
        };
        match delete(image.path(), limit) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                let image = image.path().display();
                let attached = self.attached();
                Err(format!(
                    "{image} stays: {error}; detaching: {detached:?}; attached: {attached:?}"
                ))
            }
            _ => self.forget(image),
        }
    }

    fn forget(&self, image: &Image) -> Result<(), String> {
        explain("the ledger", self.ledger.borrow_mut().remove(image.path()))
    }
}

fn delete(image: &Path, limit: Duration) -> io::Result<()> {
    let is_final = |result: &io::Result<()>| match result {
        Err(error) => error.kind() == io::ErrorKind::NotFound,
        Ok(()) => true,
    };
    retry(limit, || fs::remove_file(image), is_final)
}

/// Tries until the result is final, or the time is over. Then it is returned as it is.
fn retry<T>(limit: Duration, mut attempt: impl FnMut() -> T, is_final: impl Fn(&T) -> bool) -> T {
    let started = Instant::now();
    loop {
        let result = attempt();
        if is_final(&result) || started.elapsed() >= limit {
            return result;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Another one for each image.
fn file_name(name: &str) -> Result<String, String> {
    let time = explain("the clock", SystemTime::now().duration_since(UNIX_EPOCH))?;
    let (process, time) = (process::id(), time.as_nanos());
    Ok(format!("{name}-{process}-{time}.vhdx"))
}

/// An image that this test made.
pub struct Vhdx<'a> {
    harness: &'a Harness,
    image: Image,
    may_be_attached: Cell<bool>,
}

impl Vhdx<'_> {
    pub fn path(&self) -> &Path {
        self.image.path()
    }

    pub fn attach(&self) -> Result<(), String> {
        self.attach_by(Request::Attach(&self.image))
    }

    /// Windows can then write neither to the disk nor to the image.
    pub fn attach_read_only(&self) -> Result<(), String> {
        self.attach_by(Request::AttachReadOnly(&self.image))
    }

    fn attach_by(&self, request: Request) -> Result<(), String> {
        // Also if it fails, because it may do so after the image was attached.
        self.may_be_attached.set(true);
        self.run(request)
    }

    pub fn detach(&self) -> Result<(), String> {
        self.run(Request::Detach(&self.image))?;
        self.may_be_attached.set(false);
        Ok(())
    }

    /// Detaches and deletes the image, and makes another one with the same path. The ledger does
    /// not learn of it. Only for tests of the guard.
    pub fn replace(&self) -> Result<(), String> {
        self.detach()?;
        explain("the old image", delete(self.path(), DISK_LIMIT))?;
        self.run(Request::Create(&self.image))
    }

    fn run(&self, request: Request) -> Result<(), String> {
        self.harness.machine.run(request).map(drop)
    }

    /// The number of the disk that the attached image is.
    pub fn disk_number(&self) -> Result<u32, String> {
        self.harness.machine.disk_of(&self.image)
    }

    fn machine(&self) -> &dyn Machine {
        &*self.harness.machine
    }
}

impl Drop for Vhdx<'_> {
    fn drop(&mut self) {
        let attached = self.may_be_attached.get();
        expect_cleaned_up(self.harness.remove(&self.image, attached));
    }
}

fn expect_cleaned_up(result: Result<(), String>) {
    match result {
        Ok(()) => {}
        // A second panic would end the process without the message of the first one.
        Err(error) if thread::panicking() => eprintln!("{error}"),
        Err(error) => panic!("{error}"),
    }
}

fn wait_until_protected(folder: &Path, making: Making) -> Result<(), String> {
    retry(
        RIGHTS_LIMIT,
        || expect_protected(folder, making),
        Result::is_ok,
    )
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
