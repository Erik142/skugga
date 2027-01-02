//! A backup of a fake disk with partitions that the user excluded, and one NTFS volume.

use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::Arc;

use skugga_engine::backup::Control;
use skugga_engine::disk::{
    BitLocker, DiskBackup, DiskBackupOptions, DiskDescription, SystemClock, Volume,
};
use skugga_engine::progress::Progress;
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;

use crate::fake_disk::{Answers, FakeDisk, FakeSnapshots};
use crate::gpt_builder::{Entry, GptImage, name};
use crate::ntfs_partition::NtfsPartition;

const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
const CLUSTER: usize = 4096;

pub struct Excluding<'a> {
    pub sector_size: usize,
    /// In bytes, like the places below.
    pub len: u64,
    /// Where the excluded partitions are. They are basic data partitions and get the first numbers.
    pub excluded: &'a [Range<u64>],
    /// Where the volume starts, which is stored. It is shorter than 1 MiB.
    pub volume_at: u64,
    /// Of the volume.
    pub bitlocker: BitLocker,
}

impl Excluding<'_> {
    pub fn back_up(&self, repository: &Repository) -> ObjectId {
        let (stored, snapshots) = self.volume();
        let disk = self.disk(stored);
        let count = u32::try_from(self.excluded.len()).unwrap();
        let backup = DiskBackup {
            disk: &disk,
            snapshots: &snapshots,
            repository,
            options: &DiskBackupOptions {
                label: String::new(),
                exclude: (1..=count).collect(),
            },
            control: &Control {
                progress: &|_: Progress| {},
                cancel: &CancelToken::default(),
            },
            notice: &|_| {},
            clock: &SystemClock,
        };
        backup.run(NonZeroUsize::MIN).unwrap().backup_id
    }

    /// The volume, and its snapshot.
    fn volume(&self) -> (Volume, FakeSnapshots) {
        let volume = NtfsPartition {
            sector_size: self.sector_size,
            cluster_size: CLUSTER,
            clusters: 200,
            tail: self.sector_size,
            flags: 0,
        };
        let content = volume.build(vec![0xFF; 25], &[]);
        let stored = Volume {
            name: "volume".into(),
            offset: self.volume_at,
            len: content.bytes.len() as u64,
            is_ntfs: true,
            bitlocker: self.bitlocker,
        };
        let snapshots = FakeSnapshots {
            answers: vec![(stored.name.clone(), Answers::of(&volume, &content))],
            contents: vec![(stored.name.clone(), Arc::new(content.bytes))],
            ..FakeSnapshots::default()
        };
        (stored, snapshots)
    }

    fn disk(&self, stored: Volume) -> FakeDisk {
        FakeDisk {
            bytes: self.image(stored.len),
            description: DiskDescription {
                size: self.len,
                logical_sector_size: self.sector_size as u32,
                physical_sector_size: self.sector_size as u32,
                model: "fake".into(),
                computer_name: "PC".into(),
                is_online: true,
                volumes: vec![stored],
            },
            holds_repository: false,
        }
    }

    /// The partition tables and zeros.
    fn image(&self, volume_len: u64) -> Vec<u8> {
        let sector = self.sector_size as u64;
        let volume = self.volume_at..self.volume_at + volume_len;
        let places = self.excluded.iter().cloned().chain([volume]);
        let entries = (1..).zip(places).map(|(number, place)| {
            Some(Entry {
                type_guid: BASIC_DATA,
                guid: [number; 16],
                first_lba: place.start / sector,
                last_lba: place.end / sector - 1,
                attributes: 0,
                name: name(&format!("partition {number}")),
            })
        });
        GptImage::new(self.sector_size, self.len / sector, entries.collect()).build()
    }
}
