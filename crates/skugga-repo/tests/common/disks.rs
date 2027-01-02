//! Disks and volumes that a test may change. Right before each change, the write guard has to
//! accept the disk (write-guard FR-15, BR-06).

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};

use super::image::AttachedDisk;
use super::names::{Letter, SnapshotId, VolumeName};
use super::programs::{Change, Machine, Request, Start};
use super::queries::volume_of_snapshot;
use super::volumes::NewVolume;
use super::{DISK_LIMIT, Vhdx, retry};

/// Every kind of change that a test can ask for.
#[derive(Debug, Clone, Copy)]
pub enum Kind<'a> {
    /// Makes one partition of the whole disk, and formats that with NTFS.
    Format,
    /// Makes an empty folder a mount point of the volume.
    Mount(&'a Path),
    AssignLetter,
    RemoveLetter,
    /// Marks the volume for a check.
    SetDirty,
    Dismount,
    /// Allows the snapshots of the volume only 320 MiB, which is the least. It must have none yet.
    LimitShadowStorage,
    /// Refused unless the snapshot is one of a volume that was made here.
    DeleteSnapshot(SnapshotId),
    /// Makes a partition in the free space of the disk, and formats that. All other kinds are about
    /// the volume that was made first.
    AddVolume(NewVolume),
    /// Takes the disk offline. Windows removes its volumes, so the disk forgets them.
    Offline,
    /// Brings the disk online. One that has volumes from before a restore took it offline is
    /// refused, because they are gone: ask with a new [`Disk`].
    Online,
    /// Makes Windows refuse every write to the disk, which stays online.
    ReadOnly,
    /// Checks a volume without repair. It may be one that was not made here, as after a restore,
    /// but has to lie on this disk alone.
    CheckVolume(&'a VolumeName),
}

/// A change whose disk has just passed the check. It is started at once, or not at all. Only
/// [`Disk`] makes one, so no test can ask for a change of anything else.
#[derive(Debug)]
pub struct Checked<'a>(Change<'a>);

impl<'a> Checked<'a> {
    fn new(change: Change<'a>, disk: &Disk) -> Result<Self, String> {
        disk.expect_permitted()?;
        Ok(Self(change))
    }

    pub fn start(&self) -> Start {
        self.0.start()
    }
}

/// The disk of an image that this test made and attached.
pub struct Disk<'a> {
    vhdx: &'a Vhdx<'a>,
    number: u32,
    /// Those that were made here, in this order.
    volumes: RefCell<Vec<VolumeName>>,
    /// Of the first volume.
    letter: Cell<Option<Letter>>,
}

impl<'a> Disk<'a> {
    pub fn of(vhdx: &'a Vhdx) -> Result<Self, String> {
        Ok(Self {
            vhdx,
            number: vhdx.disk_number()?,
            volumes: RefCell::default(),
            letter: Cell::default(),
        })
    }

    pub fn change(&self, kind: Kind) -> Result<(), String> {
        // Also before the programs that only answer a question.
        self.expect_permitted()?;
        match kind {
            Kind::Format => self.format(),
            Kind::Mount(folder) => self.mount(folder),
            Kind::AssignLetter => self.assign_letter(),
            Kind::RemoveLetter => self.remove_letter(),
            Kind::SetDirty => self.start(Change::SetDirty(&self.volume()?)),
            Kind::Dismount => self.start(Change::Dismount(&self.volume()?)),
            Kind::LimitShadowStorage => self.start(Change::LimitShadowStorage(&self.volume()?)),
            Kind::DeleteSnapshot(id) => self.delete_snapshot(id),
            Kind::AddVolume(new) => self.add_volume(new),
            Kind::Offline => self.set_offline(true),
            Kind::Online => self.set_offline(false),
            Kind::ReadOnly => self.set_read_only(),
            Kind::CheckVolume(volume) => self.check_volume(volume),
        }
    }

    /// The root folder of the volume that was made first, by its GUID.
    pub fn root(&self) -> Result<PathBuf, String> {
        self.volume().map(|volume| volume.root())
    }

    /// The root folder of the only volume of a disk that had it already when it was attached. Windows
    /// may need a moment to find it.
    pub fn find_root(&self) -> Result<PathBuf, String> {
        let found = retry(DISK_LIMIT, || self.find_volume(), Result::is_ok);
        found.map(|volume| volume.root())
    }

    /// Those of all volumes, in the order in which they were made.
    pub fn roots(&self) -> Vec<PathBuf> {
        self.volumes.borrow().iter().map(VolumeName::root).collect()
    }

    /// The root folder of the volume, by its letter, which was checked to lead there still.
    pub fn letter_root(&self) -> Result<PathBuf, String> {
        let root = self.letter.get().ok_or("the disk has no letter")?.root();
        self.expect_volume_at(&root, &self.volume()?)?;
        Ok(root)
    }

    /// Gives the letter of this disk to another one, as somebody else could. This disk still
    /// takes it for its own. Only for tests of the harness.
    pub fn lose_letter_to(&self, other: &Disk) -> Result<(), String> {
        let letter = self.letter.get().ok_or("the disk has no letter")?;
        self.change(Kind::RemoveLetter)?;
        self.letter.set(Some(letter));
        other.expect_permitted()?;
        if other.adopt_letter()? {
            other.remove_letter()?;
        }
        other.give(letter)
    }

    fn machine(&self) -> &dyn Machine {
        self.vhdx.machine()
    }

    fn volume(&self) -> Result<VolumeName, String> {
        let volume = self.volumes.borrow().first().cloned();
        volume.ok_or_else(|| "the disk is not formatted".to_owned())
    }

    /// Whether the image is still attached as the same disk, every volume lies on that disk alone,
    /// the letter leads to its volume, and the write guard accepts the disk.
    fn expect_permitted(&self) -> Result<(), String> {
        let machine = self.machine();
        let number = machine.disk_of(&self.vhdx.image)?;
        if number != self.number {
            let before = self.number;
            return Err(format!("the image was disk {before}, and is disk {number}"));
        }
        for volume in &*self.volumes.borrow() {
            self.expect_own(volume)?;
        }
        if let Some(letter) = self.letter.get() {
            self.expect_volume_at(&letter.root(), &self.volume()?)?;
        }
        // Last, so that nothing is asked between it and the change.
        machine.check(number)
    }

    fn expect_own(&self, volume: &VolumeName) -> Result<(), String> {
        let number = self.number;
        let disks = self.machine().disks_with(volume)?;
        if disks != [number] {
            return Err(format!(
                "{volume:?} is on {disks:?}, not only on disk {number}"
            ));
        }
        Ok(())
    }

    fn start(&self, change: Change) -> Result<(), String> {
        let checked = Checked::new(change, self)?;
        self.machine().change(checked).map(drop)
    }

    fn format(&self) -> Result<(), String> {
        if !self.volumes.borrow().is_empty() {
            return Err("the disk is formatted already".to_owned());
        }
        let disk = AttachedDisk::new(&self.vhdx.image, self.number);
        let selected = self.machine().run(Request::Selected(disk))?;
        let selected = selected_disk(&selected).map_err(|error| {
            let attached = self.machine().run(Request::List);
            format!("{error}; attached: {attached:?}")
        })?;
        if selected != self.number {
            let number = self.number;
            return Err(format!("disk {selected} is selected, not disk {number}"));
        }
        self.start(Change::Format(disk))?;
        self.remember_volume()
    }

    fn add_volume(&self, new: NewVolume) -> Result<(), String> {
        let disk = AttachedDisk::new(&self.vhdx.image, self.number);
        self.start(Change::AddVolume(disk, new))?;
        self.remember_volume()
    }

    fn set_offline(&self, offline: bool) -> Result<(), String> {
        let disk = AttachedDisk::new(&self.vhdx.image, self.number);
        self.start(Change::SetOffline(disk, offline))?;
        if offline {
            self.volumes.borrow_mut().clear();
            self.letter.set(None);
        }
        Ok(())
    }

    fn set_read_only(&self) -> Result<(), String> {
        let disk = AttachedDisk::new(&self.vhdx.image, self.number);
        self.start(Change::SetReadOnly(disk))
    }

    fn check_volume(&self, volume: &VolumeName) -> Result<(), String> {
        self.expect_own(volume)?;
        self.start(Change::CheckVolume(volume))
    }

    fn remember_volume(&self) -> Result<(), String> {
        let volume = self.find_volume()?;
        self.volumes.borrow_mut().push(volume);
        Ok(())
    }

    /// The only volume that lies on this disk and on no other, and is not known yet.
    fn find_volume(&self) -> Result<VolumeName, String> {
        let names = self.machine().volumes()?;
        let volumes = names
            .lines()
            .filter_map(|line| VolumeName::parse(line.trim()));
        // Windows does not name the disks of every volume, such as an empty drive for CDs.
        let is_new_here = |volume: &VolumeName| {
            let is_known = self.volumes.borrow().contains(volume);
            let disks = self.machine().disks_with(volume);
            !is_known && disks.is_ok_and(|disks| disks == [self.number])
        };
        match &volumes.filter(is_new_here).collect::<Vec<_>>()[..] {
            [volume] => Ok(volume.clone()),
            found => Err(format!(
                "one new volume was expected, not {found:?}: {names}"
            )),
        }
    }

    fn mount(&self, folder: &Path) -> Result<(), String> {
        let volume = self.volume()?;
        expect_empty(folder)?;
        self.start(Change::Mount(&volume, folder))?;
        self.expect_volume_at(folder, &volume)
    }

    fn assign_letter(&self) -> Result<(), String> {
        // Windows may have given one, and a volume has only one.
        if self.adopt_letter()? {
            return Ok(());
        }
        let found: Vec<_> = Letter::all()
            .map(|letter| (letter, self.machine().volume_at(&letter.root())))
            .collect();
        let free = found.iter().find(|(_, volume)| *volume == Ok(None));
        let (letter, _) = free.ok_or_else(|| format!("no letter is free: {found:?}"))?;
        self.give(*letter)
    }

    /// Finds the letter that the volume has already. Returns whether there is one.
    fn adopt_letter(&self) -> Result<bool, String> {
        let volume = Some(self.volume()?);
        let leads_here = |letter: &Letter| {
            let found = self.machine().volume_at(&letter.root());
            found.is_ok_and(|found| found == volume)
        };
        self.letter.set(Letter::all().find(leads_here));
        Ok(self.letter.get().is_some())
    }

    fn give(&self, letter: Letter) -> Result<(), String> {
        let volume = self.volume()?;
        self.start(Change::AssignLetter(&volume, letter))?;
        self.expect_volume_at(&letter.root(), &volume)?;
        self.letter.set(Some(letter));
        Ok(())
    }

    fn remove_letter(&self) -> Result<(), String> {
        let letter = self.letter.get().ok_or("the disk has no letter")?;
        self.start(Change::RemoveLetter(letter))?;
        self.letter.set(None);
        Ok(())
    }

    fn delete_snapshot(&self, id: SnapshotId) -> Result<(), String> {
        let volume = volume_of_snapshot(&self.machine().snapshots()?, id)?;
        if !self.volumes.borrow().contains(&volume) {
            return Err(format!("snapshot {id} is of {volume:?}, not of this disk"));
        }
        self.start(Change::DeleteSnapshot(id))
    }

    fn expect_volume_at(&self, path: &Path, volume: &VolumeName) -> Result<(), String> {
        let found = self.machine().volume_at(path)?;
        if found.as_ref() == Some(volume) {
            return Ok(());
        }
        let path = path.display();
        Err(format!("{path} leads to {found:?}, not to {volume:?}"))
    }
}

/// Refuses a link, and a folder whose content would be hidden.
fn expect_empty(folder: &Path) -> Result<(), String> {
    let explain = |error| format!("{}: {error}", folder.display());
    let is_folder = fs::symlink_metadata(folder).map_err(explain)?.is_dir();
    if !folder.is_absolute() || !is_folder {
        return Err(format!("{} is no folder", folder.display()));
    }
    match fs::read_dir(folder).map_err(explain)?.next() {
        None => Ok(()),
        Some(_) => Err(format!("{} is not empty", folder.display())),
    }
}

/// The number of the disk that `diskpart` has selected, from its list of all disks. The mark is a
/// star at the start of the line; stars at its end say something else.
pub fn selected_disk(output: &str) -> Result<u32, String> {
    let marked: Vec<_> = output.lines().filter(|it| it.starts_with('*')).collect();
    let number = match marked[..] {
        // The mark, the word for "disk" and the number.
        [line] => line.split_whitespace().nth(2),
        _ => None,
    };
    let number = number.and_then(|number| number.parse().ok());
    number.ok_or_else(|| format!("one selected disk was expected: {output}"))
}
