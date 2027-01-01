//! A backup that is restored over a disk with an old GPT, and what an interruption may leave of it.

use crate::fake_target_disk::{Event, FakeTargetDisk};
use crate::gpt_builder::{Entry, GptImage, name};
use crate::images::SECTOR;
use crate::stored_disk::Stored;
use crate::tables::{Tables, tables_of};

/// Size of the backup table of a disk.
const BACKUP_TABLE: usize = 33 * SECTOR;

pub struct Overwritten {
    pub stored: Stored,
    old: Vec<u8>,
}

/// What is on the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Unchanged,
    /// Only the backup table that was there before.
    OldBackupTable,
    /// No partition table that anything could take for one.
    NoTable,
    /// Only the backup table of the restored disk.
    BackupTable,
    Complete,
}

impl Overwritten {
    pub fn new() -> Self {
        let stored = Stored::new(SECTOR);
        let entry = Entry {
            type_guid: [1; 16],
            guid: [2; 16],
            first_lba: 64,
            last_lba: 127,
            attributes: 0,
            name: name("old"),
        };
        let sectors = (stored.source.len() / SECTOR) as u64;
        let mut gpt = GptImage::new(SECTOR, sectors, vec![Some(entry)]);
        gpt.disk_guid = [9; 16];
        let mut old = gpt.build();
        let end = old.len() - BACKUP_TABLE;
        old[64 * SECTOR..end].fill(0xFF);
        let both = Tables {
            primary: true,
            backup: true,
        };
        assert_eq!(tables_of(&old, &old), both);
        Self { stored, old }
    }

    /// An online disk with the old content.
    pub fn disk(&self) -> FakeTargetDisk {
        self.disk_that_was(true)
    }

    pub fn disk_that_was(&self, online: bool) -> FakeTargetDisk {
        let mut disk = self.stored.disk(SECTOR);
        disk.bytes.clone_from(&self.old);
        disk.description.was_online = online;
        disk.is_online = online;
        disk
    }

    /// Everything that a restore without an interruption does.
    pub fn events(&self) -> Vec<Event> {
        let mut disk = self.disk();
        self.stored.restore(&mut disk).unwrap();
        assert_eq!(self.state(&disk, "not interrupted"), State::Complete);
        disk.events
    }

    /// Fails if the disk is in none of the allowed states.
    pub fn state(&self, disk: &FakeTargetDisk, case: &str) -> State {
        let found = &disk.bytes;
        if *found == self.old {
            return State::Unchanged;
        }
        // A signature is enough here, although a header without the rest is not valid.
        if found[510..512] == [0x55, 0xAA] || found[SECTOR..].starts_with(b"EFI PART") {
            assert!(self.is_restored(found), "{case}: looks complete");
            return State::Complete;
        }
        let end = found.len();
        if !found[end - SECTOR..].starts_with(b"EFI PART") {
            return State::NoTable;
        }
        let table = end - BACKUP_TABLE..end;
        if found[table.clone()] == self.old[table.clone()] {
            return State::OldBackupTable;
        }
        let source = &self.stored.source;
        assert!(found[table.clone()] == source[table], "{case}: other table");
        State::BackupTable
    }

    /// Whether all used units and both tables are those of the source.
    fn is_restored(&self, found: &[u8]) -> bool {
        let Stored { source, used, .. } = &self.stored;
        // A sector is used as a whole or not at all. Single bytes would take seconds.
        let sectors = |bytes| <[u8]>::chunks_exact(bytes, SECTOR);
        let mut all = sectors(found).zip(sectors(source)).zip(sectors(used));
        all.all(|((found, source), used)| used[0] == 0 || found == source)
    }

    /// Restores again, without interruption, to a disk that is as it was left.
    pub fn repeat(&self, mut disk: FakeTargetDisk, case: &str) {
        disk.stop_after = None;
        disk.before = Box::new(|_| {});
        disk.events.clear();
        disk.description.was_online = disk.is_online;
        let result = self.stored.restore(&mut disk);
        result.unwrap_or_else(|error| panic!("{case}: {error:?}"));
        assert_eq!(self.state(&disk, case), State::Complete, "{case}");
        assert!(!disk.is_online, "{case}");
    }
}

/// How many events there are up to each flush: after the erasure, the content, the backup table
/// and the primary one.
#[track_caller]
pub fn flushes(events: &[Event]) -> [usize; 4] {
    let positions = (1..).zip(events).filter(|(_, it)| **it == Event::Flush);
    let counts: Vec<_> = positions.map(|(count, _)| count).collect();
    counts.try_into().unwrap()
}
