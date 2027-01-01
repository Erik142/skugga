//! The disk that the processes restore to, and what they leave on it.

use std::io::Write;
use std::ops::Range;
use std::time::{Duration, Instant};
use std::{mem, thread};

use skugga_engine::Error;
use skugga_engine::progress::Progress;
use skugga_engine::source::MemorySource;
use skugga_engine::target_disk::TargetDisk;
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_windows::WindowsTarget;

use crate::common::child::Child;
use crate::common::device::Device;
use crate::common::reference::RawVolume;
use crate::common::restoring::{back_up, restore_to};
use crate::common::vhdx::Vhdx;
use crate::common::vhdx::disks::{Disk, Kind};
use crate::gpt_builder::{Entry, GptImage, name};
use crate::images::SECTOR;
use crate::restored_image::assert_same_image;
use crate::synthetic;

const MIB: usize = 1 << 20;
/// Windows may need a moment to close what a killed process had open.
const RELEASE_LIMIT: Duration = Duration::from_secs(5);
/// Windows may still write to a disk for a moment after it was brought online.
const SETTLE_LIMIT: Duration = Duration::from_secs(15);

/// What is on the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Unchanged,
    /// Without a valid primary table.
    Incomplete,
    Complete,
}

/// The disk of an image, and what is restored to it.
pub struct Target<'a> {
    vhdx: &'a Vhdx<'a>,
    pub number: u32,
    repository: &'a Repository,
    backup: ObjectId,
    pub old: Vec<u8>,
    pub restored: Vec<u8>,
}

impl<'a> Target<'a> {
    pub fn new(vhdx: &'a Vhdx, repository: &'a Repository) -> Self {
        let (image, restored) = synthetic::small();
        Self {
            vhdx,
            number: vhdx.disk_number().unwrap(),
            repository,
            backup: back_up(&MemorySource::new(image.bytes), repository),
            old: old_content(&restored),
            restored,
        }
    }

    fn authorise(&self) -> Result<WindowsTarget, Error> {
        WindowsTarget::authorise(self.number, self.repository)
    }

    /// Writes the old content to the disk and brings it online. Returns what it then holds, which
    /// Windows may have changed.
    pub fn reset(&self) -> Vec<u8> {
        let mut target = self.authorise().unwrap();
        target.take_offline().unwrap();
        for (start, piece) in (0_u64..).step_by(MIB).zip(self.old.chunks(MIB)) {
            target.write_at(start, piece).unwrap();
        }
        target.flush().unwrap();
        drop(target);
        let disk = Disk::of(self.vhdx).unwrap();
        disk.change(Kind::Online).unwrap();
        let before = settled_content(self.number);
        assert!(may_have_table(&before));
        before
    }

    /// A child that restores to the disk. `test` must start with [`restore_as_child`].
    pub fn start(&self, test: &str) -> Child {
        let child = Child::start(test, self.repository.directory().unwrap());
        tell(&child, &format!("{} {}", self.number, self.backup));
        child
    }

    /// Fails if the disk looks complete, but is not.
    pub fn state(&self, before: &[u8], case: &str) -> State {
        let found = content(self.number);
        if found == before {
            return State::Unchanged;
        }
        if may_have_table(&found) {
            assert_same_image(&found, &self.restored, case);
            return State::Complete;
        }
        State::Incomplete
    }

    /// Whether the disk is online, as soon as no killed process has it any more.
    pub fn is_online_after_release(&self, case: &str) -> bool {
        let deadline = Instant::now() + RELEASE_LIMIT;
        let mut result = self.authorise();
        // That the disk is in use. Any other error of this kind stays.
        while matches!(result, Err(Error::InvalidArgument { .. })) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
            result = self.authorise();
        }
        let target = result.unwrap_or_else(|error| panic!("{case}: {error:?}"));
        target.describe().was_online
    }

    pub fn restore(&self) -> Result<(), Error> {
        let ignored = |_: Progress| {};
        restore_to(self.repository, &self.backup, self.number, &ignored).map(drop)
    }
}

/// A GPT with one partition of a type that Windows does not know. Where the restored disk has
/// something, the old one has something else. It is zero where a restore writes nothing, so that a
/// restored disk can be compared as a whole.
fn old_content(restored: &[u8]) -> Vec<u8> {
    /// In the part of the first partition that is stored as zeros.
    const ZEROS: Range<usize> = 12 * MIB..13 * MIB;
    let partition = MIB..restored.len() - MIB;
    let entry = Entry {
        type_guid: [3; 16],
        guid: [4; 16],
        first_lba: (partition.start / SECTOR) as u64,
        last_lba: (partition.end / SECTOR) as u64 - 1,
        attributes: 0,
        name: name("old"),
    };
    let sectors = (restored.len() / SECTOR) as u64;
    let mut gpt = GptImage::new(SECTOR, sectors, vec![Some(entry)]);
    gpt.disk_guid = [5; 16];
    let mut old = gpt.build();
    let new = restored[partition.clone()].chunks(SECTOR);
    for (old, new) in old[partition].chunks_mut(SECTOR).zip(new) {
        if new.iter().any(|&byte| byte != 0) {
            old.fill(0xFF);
        }
    }
    old[ZEROS].fill(0xFF);
    old
}

/// Whether the disk has the signature of an MBR or of a primary GPT, valid or not.
fn may_have_table(disk: &[u8]) -> bool {
    disk[510..512] == [0x55, 0xAA] || disk[SECTOR..].starts_with(b"EFI PART")
}

pub fn content(disk: u32) -> Vec<u8> {
    let disk = Device::disk(disk);
    disk.read(0, usize::try_from(disk.size()).unwrap())
}

/// Waits until Windows no longer writes to the disk.
fn settled_content(disk: u32) -> Vec<u8> {
    let started = Instant::now();
    let mut latest = content(disk);
    while started.elapsed() < SETTLE_LIMIT {
        thread::sleep(Duration::from_millis(500));
        let previous = mem::replace(&mut latest, content(disk));
        if previous == latest {
            return latest;
        }
    }
    panic!("the disk keeps changing");
}

pub fn tell(child: &Child, line: &str) {
    writeln!(child.input.as_ref().unwrap(), "{line}").unwrap();
}
