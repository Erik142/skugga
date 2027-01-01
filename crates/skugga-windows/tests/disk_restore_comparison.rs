//! The comparison of a restored volume with its snapshot. It decides whether a restore is right, so
//! it must find every wrong one.

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::fs::File;
use std::panic::{self, AssertUnwindSafe};

use common::compare_disk::{Compared, compare_restored};
use common::folder::Folder;
use common::reference::{RawVolume, ReferenceCopy, Shape, WINDOW};

const CLUSTER: usize = 4096;
/// The last window has a part of a byte of the bitmap, and a tail.
const CLUSTERS: usize = 3 * WINDOW / CLUSTER + 13;
const TAIL: usize = 512;
/// Nothing is used in this window.
const FREE_WINDOW: usize = 1;
const SHADOW_STORAGE: &str =
    r"\System Volume Information\{1}{3808876b-c176-4e48-b7ae-04046e6cc752}::$DATA";

/// Every third cluster is used, and what follows the last one.
struct Snapshot {
    bytes: Vec<u8>,
    owners: Vec<(u64, String)>,
}

fn is_used(unit: usize) -> bool {
    unit == CLUSTERS || unit.is_multiple_of(3) && unit * CLUSTER / WINDOW != FREE_WINDOW
}

impl Snapshot {
    fn new() -> Self {
        let bytes = (0..CLUSTERS * CLUSTER + TAIL).map(|at| (at % 251) as u8);
        Self {
            bytes: bytes.collect(),
            owners: Vec::new(),
        }
    }

    fn copy(&self, folder: &Folder) -> ReferenceCopy {
        let file = File::create_new(folder.path().join("copy")).unwrap();
        ReferenceCopy::take(self, file)
    }

    /// A right restore to a disk that was full of other data.
    fn restored(&self) -> Vec<u8> {
        let mut bytes = self.bytes.clone();
        let units = bytes.chunks_mut(CLUSTER).enumerate();
        let unused = units.filter(|(unit, _)| !is_used(*unit));
        unused.for_each(|(_, content)| content.fill(0xFF));
        bytes
    }
}

impl RawVolume for Snapshot {
    fn shape(&self) -> Shape {
        Shape {
            len: self.bytes.len() as u64,
            cluster_size: CLUSTER as u64,
            clusters: CLUSTERS as u64,
        }
    }

    fn bitmap(&self) -> Vec<u8> {
        let mut bitmap = vec![0; CLUSTERS.div_ceil(8)];
        for cluster in (0..CLUSTERS).filter(|&it| is_used(it)) {
            bitmap[cluster / 8] |= 1 << (cluster % 8);
        }
        bitmap
    }

    fn read(&self, offset: u64, len: usize) -> Vec<u8> {
        self.bytes[offset as usize..][..len].to_vec()
    }

    fn owners(&self, clusters: &[u64]) -> Vec<(u64, String)> {
        let owners = self.owners.iter().cloned();
        owners.filter(|(it, _)| clusters.contains(it)).collect()
    }
}

fn compare(copy: &ReferenceCopy, target: &[u8]) -> Compared {
    compare_restored(copy, |offset, len| {
        target[offset as usize..][..len].to_vec()
    })
}

fn wrong(units: &[u64], skipped: usize) -> Compared {
    Compared {
        wrong: units.to_vec(),
        skipped,
    }
}

/// Disk-restore AC-01.
#[test]
fn every_wrong_used_unit_of_a_restored_volume_is_found() {
    let folder = Folder::new("restored-units");
    let snapshot = Snapshot::new();
    let copy = snapshot.copy(&folder);
    let mut target = snapshot.restored();
    assert_eq!(compare(&copy, &target), wrong(&[], 0));
    for unit in 0..=CLUSTERS {
        // One wrong bit at the end of the unit.
        let last = ((unit + 1) * CLUSTER).min(target.len()) - 1;
        target[last] ^= 1;
        let expected: &[u64] = if is_used(unit) { &[unit as u64] } else { &[] };
        assert_eq!(compare(&copy, &target), wrong(expected, 0), "unit {unit}");
        target[last] ^= 1;
    }
    let nothing = compare(&copy, &vec![0xFF; target.len()]);
    assert_eq!(nothing.wrong.len() as u64, copy.used_units());
}

/// The exception of vss-backup AC-01, and nothing else.
#[test]
fn only_what_windows_names_as_shadow_storage_is_skipped() {
    let folder = Folder::new("restored-shadow");
    let mut snapshot = Snapshot::new();
    snapshot.owners = vec![
        (3, SHADOW_STORAGE.to_owned()),
        (6, r"\file::$DATA".to_owned()),
    ];
    let mut copy = snapshot.copy(&folder);
    let right = snapshot.restored();
    let mut target = right.clone();
    for unit in [3, 6, 9] {
        target[unit * CLUSTER] ^= 1;
    }
    // Nobody has asked who owns them.
    assert_eq!(compare(&copy, &target), wrong(&[3, 6, 9], 0));
    // The last one has no owner.
    copy.ask_owners(&snapshot, &[3, 6, 9]);
    assert_eq!(compare(&copy, &target), wrong(&[6, 9], 1));
    assert_eq!(compare(&copy, &right), wrong(&[], 0));
}

#[test]
fn target_that_returns_too_little_is_no_match() {
    let folder = Folder::new("restored-short");
    let snapshot = Snapshot::new();
    let copy = snapshot.copy(&folder);
    let target = snapshot.restored();
    let short = AssertUnwindSafe(|| {
        compare_restored(&copy, |offset, len| {
            target[offset as usize..][..len - 1].to_vec()
        })
    });
    assert!(panic::catch_unwind(short).is_err());
}
