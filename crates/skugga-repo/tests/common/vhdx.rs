//! Virtual disks for tests. Each is a new, empty image that is detached and deleted when it is
//! dropped, also by a panic (write-guard FR-11, FR-12).

use std::cell::RefCell;
use std::io::Write;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fmt, fs, io, process, thread};

use skugga_guard::MARKER;
use skugga_guard::ledger::{Entry, FOLDERS, FileIdentity, NAME};

use super::ledger::{self, Ledger, Making};
#[cfg(windows)]
use super::programs::VolumeName;
use super::programs::{Checked, Image, Machine, Programs, Request};

mod nested;

/// Another test with a disk takes a minute or more, because of the pauses of `diskpart`.
const LEDGER_LIMIT: Duration = Duration::from_secs(20 * 60);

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
        let programs = Programs::new(&directory, variable)?;
        explain("the folder of skugga", (making.folder)(&product))?;
        let harness = Self::new(&directory, making, Box::new(ThisComputer(programs)))?;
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
        explain("the directory for images", (making.folder)(directory))?;
        let ledger = explain("the ledger", Ledger::open(directory, making, LEDGER_LIMIT))?;
        // Not before, because the holder of the ledger may be a test that changes the rights.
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
        let vhdx = self.name_image(&self.directory, name)?;
        self.machine.run(Request::Create(&vhdx.image))?;
        Ok(vhdx)
    }

    /// Makes a differencing image, and writes it down in the ledger. It must be dropped before
    /// its parent.
    pub fn create_child<'a>(&'a self, name: &str, parent: &'a Vhdx) -> Result<Vhdx<'a>, String> {
        let child = self.name_image(&self.directory, name)?;
        self.machine.run(Request::CreateChild {
            child: &child.image,
            parent: &parent.image,
        })?;
        self.record(&child)?;
        Ok(child)
    }

    /// Takes the ledger away until the result is dropped, which must be before the images are.
    /// Only for tests of the guard.
    pub fn set_ledger_aside(&self) -> Result<LedgerAside<'_>, String> {
        let place = self.directory.join(NAME);
        let real = self.directory.join("ledger.aside");
        explain("the ledger", fs::rename(&place, &real))?;
        Ok(LedgerAside {
            making: self.making,
            place,
            real,
            harness: PhantomData,
        })
    }

    /// The image does not exist yet.
    fn name_image(&self, folder: &Path, name: &str) -> Result<Vhdx<'_>, String> {
        let time = explain("the clock", SystemTime::now().duration_since(UNIX_EPOCH))?;
        let name = format!("{name}-{}-{}.vhdx", process::id(), time.as_nanos());
        let image = Image::new(folder, folder.join(name))?;
        Ok(Vhdx {
            harness: self,
            image,
        })
    }

    fn record(&self, vhdx: &Vhdx) -> Result<(), String> {
        let identity = explain("the new image", FileIdentity::of(vhdx.path()))?;
        let entry = Entry {
            path: vhdx.path().to_owned(),
            identity: identity.ok_or("diskpart made no image")?,
        };
        explain("the ledger", self.ledger.borrow_mut().add(entry))
    }

    /// What Windows says about all attached images, with their paths.
    pub fn attached(&self) -> Result<String, String> {
        self.machine.run(Request::List)
    }

    fn remove_leftover(&self, entry: Entry) -> Result<(), String> {
        let image = Image::new(&self.folder_of(&entry.path), entry.path)?;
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
        let detached = self.machine.run(Request::Detach(image));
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

/// The computer that the test runs on. Its questions are answered only on Windows.
struct ThisComputer(Programs);

impl Machine for ThisComputer {
    fn run(&self, request: Request) -> Result<String, String> {
        self.0.run(request)
    }

    fn change(&self, change: Checked) -> Result<String, String> {
        self.0.change(&change)
    }

    fn volumes(&self) -> Result<String, String> {
        self.0.volumes()
    }

    #[cfg(windows)]
    fn disk_of(&self, image: &Image) -> Result<u32, String> {
        let own = explain("the image", FileIdentity::of(image.path()))?;
        let own = own.ok_or("the image is gone")?;
        let kept_in = |disk| Ok((disk, own_file(disk)?));
        let files: Result<Vec<_>, String> = existing_disks()?.into_iter().map(kept_in).collect();
        let mut found = files?;
        found.retain(|(_, file)| *file == Some(own));
        match found[..] {
            [(number, _)] => Ok(number),
            _ => Err(format!("one disk was expected, not {found:?}")),
        }
    }

    #[cfg(windows)]
    fn check(&self, disk: u32) -> Result<(), String> {
        skugga_guard::check(disk).map_err(|error| error.to_string())
    }

    #[cfg(windows)]
    fn disks_with(&self, volume: &VolumeName) -> Result<Vec<u32>, String> {
        let volume = explain("a volume", open(volume.device()))?;
        explain("the disks of a volume", skugga_os::volume_disks(&volume))
    }

    #[cfg(windows)]
    fn volume_at(&self, path: &Path) -> Result<Option<VolumeName>, String> {
        let path = path.to_str().ok_or("a path that is not Unicode")?;
        let name = match skugga_os::volume_path(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => explain(path, result)?,
        };
        let volume = VolumeName::parse(&name);
        volume.map(Some).ok_or(format!("{name} is no volume"))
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
        self.run(Request::Attach(&self.image))
    }

    pub fn detach(&self) -> Result<(), String> {
        self.run(Request::Detach(&self.image))
    }

    /// Detaches and deletes the image, and makes another one with the same path. The ledger does
    /// not learn of it. Only for tests of the guard.
    pub fn replace(&self) -> Result<(), String> {
        self.detach()?;
        explain("the old image", fs::remove_file(self.path()))?;
        self.run(Request::Create(&self.image))
    }

    fn run(&self, request: Request) -> Result<(), String> {
        self.harness.machine.run(request).map(drop)
    }

    /// The number of the disk that the attached image is.
    pub fn disk_number(&self) -> Result<u32, String> {
        self.harness.machine.disk_of(&self.image)
    }

    pub fn image(&self) -> &Image {
        &self.image
    }

    pub fn machine(&self) -> &dyn Machine {
        &*self.harness.machine
    }
}

/// The file that the disk itself is kept in, if it is a virtual one.
#[cfg(windows)]
fn own_file(disk: u32) -> Result<Option<FileIdentity>, String> {
    let disk = explain("a disk", open_disk(disk))?;
    let images = explain("a disk", skugga_os::disk::backing_images(&disk))?;
    // The others are its parents.
    let Some(image) = images.iter().max_by_key(|image| image.ancestors) else {
        return Ok(None);
    };
    explain("a backing file", FileIdentity::of(&image.path))
}

/// The numbers of all disks of the computer.
#[cfg(windows)]
pub fn existing_disks() -> Result<Vec<u32>, String> {
    // More than a runner has.
    const NUMBERS: std::ops::Range<u32> = 0..32;
    let mut existing = Vec::new();
    for number in NUMBERS {
        match open_disk(number) {
            Ok(_) => existing.push(number),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("disk {number}: {error}")),
        }
    }
    Ok(existing)
}

#[cfg(windows)]
fn open_disk(number: u32) -> io::Result<fs::File> {
    open(&format!(r"\\.\PhysicalDrive{number}"))
}

/// Without any access, so nothing can be read or changed.
#[cfg(windows)]
fn open(path: &str) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;

    fs::OpenOptions::new().access_mode(0).open(path)
}

/// Puts the real ledger back when it is dropped, also by a panic.
pub struct LedgerAside<'a> {
    making: Making,
    place: PathBuf,
    real: PathBuf,
    /// No other test may use the ledger meanwhile.
    harness: PhantomData<&'a Harness>,
}

impl LedgerAside<'_> {
    /// Where the ledger belongs. Nothing is there at first.
    pub fn place(&self) -> &Path {
        &self.place
    }

    /// Where the real ledger is meanwhile.
    pub fn real(&self) -> &Path {
        &self.real
    }

    /// Puts a file with the rights of a ledger in its place.
    pub fn put(&self, content: &[u8]) -> Result<(), String> {
        self.clear()?;
        let mut file = explain("another ledger", (self.making.file)(&self.place))?;
        explain("another ledger", file.write_all(content))
    }

    /// Removes what is in the place of the ledger.
    pub fn clear(&self) -> Result<(), String> {
        match fs::remove_file(&self.place) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                Err(format!("another ledger: {error}"))
            }
            _ => Ok(()),
        }
    }
}

impl Drop for LedgerAside<'_> {
    fn drop(&mut self) {
        let restored = self.clear().and_then(|()| {
            let renamed = fs::rename(&self.real, &self.place);
            explain("the ledger stays set aside", renamed)
        });
        expect_cleaned_up(restored);
    }
}

impl Drop for Vhdx<'_> {
    fn drop(&mut self) {
        expect_cleaned_up(self.harness.remove(&self.image));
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
