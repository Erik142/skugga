//! An attached image and the computer that has it. Neither is real.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use skugga_os::{BackingImage, DiskDescription, DiskGeometry, DiskLayout, PartitionType};
use tempfile::TempDir;

use super::super::{DiskLocks, WritableDisk};
use crate::collect::Disk;
use crate::facts::BusType;
use crate::ledger::{Entry, FileIdentity};
use crate::places::{Computer, FolderEntry, VolumeName};

pub const NUMBER: u32 = 7;

/// What the disk is asked. The order is that of the questions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Lock,
    Open,
    OpenForWriting,
    Number,
    Description,
    Geometry,
    Size,
    SectorSize,
    Layout,
    BackingImages,
    Ledger,
    Windows,
    Boot,
    PageFiles,
    Repository,
    IsOnline,
    TakeOffline,
    BringOnline,
    Read,
    Write,
    Flush,
    RereadTable,
}

#[derive(Debug, Clone, Copy)]
pub enum Trouble {
    Fails(ErrorKind),
    Takes(Duration),
}

/// Everything that needs write access, in the order in which it was done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    OpenedForWriting,
    TakenOffline,
    BroughtOnline,
    /// The position and the content.
    Written(u64, Vec<u8>),
    Flushed,
}

/// What the disk is now. A test can change it at any time.
pub struct State {
    pub troubles: Vec<(Ask, Trouble)>,
    pub is_online: bool,
    pub size: u64,
    pub serial_number: Option<String>,
    pub guid: Option<[u8; 16]>,
    pub partitions: Vec<PartitionType>,
    pub images: Vec<BackingImage>,
    pub ledger: Vec<Entry>,
    pub done: Vec<Done>,
}

/// An attached image that is in the ledger, except for what the troubles say. A clone is another
/// handle to the same disk.
#[derive(Clone)]
pub struct Fake(Arc<Mutex<State>>);

impl Fake {
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    pub fn open(self) -> io::Result<Self> {
        self.answer(Ask::Open, ())?;
        Ok(self)
    }

    pub fn open_for_writing(self) -> io::Result<Self> {
        self.answer(Ask::OpenForWriting, ())?;
        self.state().done.push(Done::OpenedForWriting);
        Ok(self)
    }

    fn answer<T>(&self, ask: Ask, value: T) -> io::Result<T> {
        // Copied, so that a slow answer does not keep the state locked.
        let troubles = self.state().troubles.clone();
        answer(&troubles, ask, value)
    }
}

fn answer<T>(troubles: &[(Ask, Trouble)], ask: Ask, value: T) -> io::Result<T> {
    let trouble = troubles.iter().find(|(it, _)| *it == ask);
    match trouble {
        None => Ok(value),
        Some((_, Trouble::Fails(kind))) => Err((*kind).into()),
        Some((_, Trouble::Takes(time))) => {
            thread::sleep(*time);
            Ok(value)
        }
    }
}

impl Disk for Fake {
    fn number(&self) -> io::Result<u32> {
        self.answer(Ask::Number, NUMBER)
    }

    fn description(&self) -> io::Result<DiskDescription> {
        let description = DiskDescription {
            bus_type: 15,
            serial_number: self.state().serial_number.clone(),
            model: Some("Virtual Disk    ".to_owned()),
        };
        self.answer(Ask::Description, description)
    }

    fn geometry(&self) -> io::Result<DiskGeometry> {
        let geometry = DiskGeometry {
            size: self.state().size,
            sector_size: 512,
        };
        self.answer(Ask::Geometry, geometry)
    }

    fn size(&self) -> io::Result<u64> {
        let size = self.state().size;
        self.answer(Ask::Size, size)
    }

    fn sector_size(&self) -> io::Result<u32> {
        self.answer(Ask::SectorSize, 512)
    }

    fn layout(&self) -> io::Result<DiskLayout> {
        let guid = self.state().guid;
        let partitions = self.state().partitions.clone();
        let layout = DiskLayout { guid, partitions };
        self.answer(Ask::Layout, layout)
    }

    fn backing_images(&self) -> io::Result<Vec<BackingImage>> {
        let images = self.state().images.clone();
        self.answer(Ask::BackingImages, images)
    }

    fn ledger(&self) -> Vec<Entry> {
        let ledger = self.state().ledger.clone();
        self.answer(Ask::Ledger, ledger).unwrap()
    }
}

impl WritableDisk for Fake {
    fn is_online(&self) -> io::Result<bool> {
        let is_online = self.state().is_online;
        self.answer(Ask::IsOnline, is_online)
    }

    fn take_offline(&self) -> io::Result<()> {
        self.answer(Ask::TakeOffline, ())?;
        self.state().done.push(Done::TakenOffline);
        Ok(())
    }

    fn bring_online(&self) -> io::Result<()> {
        self.answer(Ask::BringOnline, ())?;
        self.state().done.push(Done::BroughtOnline);
        Ok(())
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        buf.fill(content_at(offset));
        self.answer(Ask::Read, ())
    }

    fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.answer(Ask::Write, ())?;
        let written = Done::Written(offset, data.to_vec());
        self.state().done.push(written);
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        self.answer(Ask::Flush, ())?;
        self.state().done.push(Done::Flushed);
        Ok(())
    }

    fn reread_table(&self) -> io::Result<()> {
        self.answer(Ask::RereadTable, ())
    }
}

/// Every byte that is read from there.
pub fn content_at(offset: u64) -> u8 {
    u8::try_from(offset / 512).unwrap()
}

/// The computer with the disk. Each place is on a disk of its own.
#[derive(Clone)]
pub struct FakeComputer {
    troubles: Vec<(Ask, Trouble)>,
    pub disks: [(Ask, &'static str, u32); 4],
    /// Whether a restore has the disk. Clones are the same computer.
    pub in_use: Arc<AtomicBool>,
}

impl FakeComputer {
    pub fn new(troubles: &[(Ask, Trouble)]) -> Self {
        Self {
            troubles: troubles.to_vec(),
            disks: [
                (Ask::Windows, r"C:\Windows", 0),
                (Ask::Boot, r"S:\", 1),
                (Ask::PageFiles, r"D:\pagefile.sys", 2),
                (Ask::Repository, r"E:\repository", 3),
            ],
            in_use: Arc::default(),
        }
    }

    fn name(&self, ask: Ask) -> io::Result<String> {
        let (_, name, _) = self.disks.iter().find(|(it, ..)| *it == ask).unwrap();
        answer(&self.troubles, ask, (*name).to_owned())
    }
}

impl Computer for FakeComputer {
    fn windows_folder(&self) -> io::Result<String> {
        self.name(Ask::Windows)
    }

    fn system_partition(&self) -> io::Result<String> {
        self.name(Ask::Boot)
    }

    fn page_files(&self) -> io::Result<Vec<String>> {
        self.name(Ask::PageFiles).map(|file| vec![file])
    }

    fn disks_of(&self, volume: &VolumeName) -> io::Result<Vec<u32>> {
        let is_there = |name: &str| *volume == VolumeName::Below(name.to_owned());
        let place = self.disks.iter().find(|(_, name, _)| is_there(name));
        Ok(vec![place.unwrap().2])
    }

    fn bus_type(&self, _: u32) -> io::Result<BusType> {
        Ok(BusType(17))
    }

    fn backing_images(&self, _: u32) -> io::Result<Vec<BackingImage>> {
        Ok(Vec::new())
    }

    fn final_path(&self, folder: &Path) -> io::Result<String> {
        assert_eq!(folder, Path::new("repository"));
        self.name(Ask::Repository)
    }

    fn entries(&self, _: &Path) -> io::Result<Vec<FolderEntry>> {
        Ok(Vec::new())
    }

    fn shared_folder(&self, _: &str) -> io::Result<Option<String>> {
        unreachable!("the repository is on no server")
    }
}

impl DiskLocks for FakeComputer {
    fn lock(&self, disk: u32) -> io::Result<Option<Box<dyn Send + Sync>>> {
        assert_eq!(disk, NUMBER);
        answer(&self.troubles, Ask::Lock, ())?;
        if self.in_use.swap(true, Ordering::SeqCst) {
            return Ok(None);
        }
        Ok(Some(Box::new(Lock(Arc::clone(&self.in_use)))))
    }
}

struct Lock(Arc<AtomicBool>);

impl Drop for Lock {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// The folder of the images, which are real files.
pub struct Images(TempDir);

impl Images {
    pub fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        for name in ["a.vhdx", "b.vhdx"] {
            fs::write(folder.path().join(name), "image").unwrap();
        }
        Self(folder)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    pub fn disk(&self, troubles: &[(Ask, Trouble)]) -> Fake {
        let path = self.path("a.vhdx");
        let identity = FileIdentity::of(&path).unwrap().unwrap();
        Fake(Arc::new(Mutex::new(State {
            troubles: troubles.to_vec(),
            is_online: true,
            size: 1 << 26,
            serial_number: None,
            guid: None,
            partitions: Vec::new(),
            images: vec![BackingImage {
                path: path.clone(),
                ancestors: 0,
            }],
            ledger: vec![Entry { path, identity }],
            done: Vec::new(),
        })))
    }
}
