//! The parts of the reference reader that need no Windows. It decides whether a backup is right,
//! so it must find every wrong one.

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::collections::HashSet;
use std::fs::{self, File};
use std::panic::{self, AssertUnwindSafe};

use common::compare::{ChangedChunks, Comparison, Difference, changed_chunks, compare_all};
use common::evidence::{distance, grouped, likeness, lines};
use common::files::read_files;
use common::folder::Folder;
use common::reference::{RawVolume, ReferenceCopy, Shape, WINDOW, Whole, is_shadow_storage};

const CLUSTER: usize = 4096;
/// The last window has a part of a byte of the bitmap, and a tail.
const CLUSTERS: usize = 3 * WINDOW / CLUSTER + 13;
const TAIL: usize = 512;
const CHUNK: usize = 256 << 10;
const SHADOW_STORAGE: &str =
    r"\System Volume Information\{1}{3808876B-C176-4e48-B7AE-04046E6CC752}::$DATA";

#[derive(Clone)]
struct Fake {
    bytes: Vec<u8>,
    bitmap: Vec<u8>,
    owners: Vec<(u64, String)>,
}

impl Fake {
    /// No byte is zero, except in the second window. Every third cluster is used, and none in the
    /// third window.
    fn new() -> Self {
        let bytes = (0..CLUSTERS * CLUSTER + TAIL).map(|at| (at % 251) as u8 + 1);
        let mut bytes: Vec<_> = bytes.collect();
        bytes[WINDOW..2 * WINDOW].fill(0);
        let per_window = WINDOW / CLUSTER;
        let mut bitmap = vec![0; CLUSTERS.div_ceil(8)];
        let used = (0..CLUSTERS).step_by(3);
        for cluster in used.filter(|it| it / per_window != 2) {
            bitmap[cluster / 8] |= 1 << (cluster % 8);
        }
        Self {
            bytes,
            bitmap,
            owners: Vec::new(),
        }
    }

    fn is_used(&self, unit: usize) -> bool {
        unit >= CLUSTERS || self.bitmap[unit / 8] >> (unit % 8) & 1 != 0
    }

    /// The content and the bitmap of a right backup.
    fn backup(&self) -> (Vec<u8>, Vec<u8>) {
        let mut bytes = self.bytes.clone();
        let units = bytes.chunks_mut(CLUSTER).enumerate();
        let unused = units.filter(|(unit, _)| !self.is_used(*unit));
        unused.for_each(|(_, content)| content.fill(0));
        let mut used = self.bitmap.clone();
        used[CLUSTERS / 8] |= 1 << (CLUSTERS % 8);
        (bytes, used)
    }

    fn copy(&self, folder: &Folder, name: &str) -> ReferenceCopy {
        let file = File::create_new(folder.path().join(name)).unwrap();
        ReferenceCopy::take(self, file)
    }
}

impl RawVolume for Fake {
    fn shape(&self) -> Shape {
        Shape {
            len: self.bytes.len() as u64,
            cluster_size: CLUSTER as u64,
            clusters: CLUSTERS as u64,
        }
    }

    fn bitmap(&self) -> Vec<u8> {
        self.bitmap.clone()
    }

    fn read(&self, offset: u64, len: usize) -> Vec<u8> {
        self.bytes[offset as usize..][..len].to_vec()
    }

    fn owners(&self, clusters: &[u64]) -> Vec<(u64, String)> {
        let owners = self.owners.iter().cloned();
        owners.filter(|(it, _)| clusters.contains(it)).collect()
    }
}

fn compare_counted(copy: &ReferenceCopy, bytes: &[u8], used: &[u8]) -> Comparison {
    compare_all(copy, used, bytes.chunks(CHUNK).map(<[u8]>::to_vec))
}

fn compare(copy: &ReferenceCopy, bytes: &[u8], used: &[u8]) -> Vec<Difference> {
    compare_counted(copy, bytes, used).differences
}

#[test]
fn copy_has_all_that_is_used_and_zeros_for_the_rest() {
    let folder = Folder::new("copy");
    let volume = Fake::new();
    let copy = volume.copy(&folder, "a");
    let (bytes, used) = volume.backup();
    assert_eq!(copy.units(), CLUSTERS as u64 + 1);
    let count: u32 = used.iter().map(|byte| byte.count_ones()).sum();
    assert_eq!(copy.used_units(), count.into());
    // Across the windows, and in one.
    for (offset, len) in [(0, bytes.len()), (WINDOW - 512, WINDOW + 1024), (512, 512)] {
        assert!(
            copy.read(offset as u64, len) == bytes[offset..][..len],
            "{offset}"
        );
    }
    // Neither the window of zeros nor the unused one is kept.
    let kept = fs::metadata(folder.path().join("a")).unwrap().len();
    assert_eq!(kept as usize, bytes.len() - 2 * WINDOW);
    assert_eq!(compare(&copy, &bytes, &used), []);
}

#[test]
fn every_wrong_unit_of_a_backup_is_found() {
    let folder = Folder::new("wrong");
    let volume = Fake::new();
    let copy = volume.copy(&folder, "a");
    let (bytes, used) = volume.backup();
    for unit in 0..=CLUSTERS {
        let number = unit as u64;
        let mut flipped = used.clone();
        flipped[unit / 8] ^= 1 << (unit % 8);
        let expected = match volume.is_used(unit) {
            true => Difference::Missing(number),
            false => Difference::Surplus(number),
        };
        assert_eq!(compare(&copy, &bytes, &flipped), [expected]);

        // One wrong bit at the end of the unit.
        let mut changed = bytes.clone();
        let end = ((unit + 1) * CLUSTER).min(bytes.len());
        changed[end - 1] ^= 1;
        let expected = [Difference::Content(number)];
        assert_eq!(compare(&copy, &changed, &used), expected);
    }
    for len in [bytes.len() - 1, bytes.len() - TAIL, 0] {
        let compared = AssertUnwindSafe(|| compare(&copy, &bytes[..len], &used));
        assert!(panic::catch_unwind(compared).is_err(), "{len} bytes");
    }
}

/// Everything else in a snapshot has to stay as it was, or the comparison would mean nothing.
#[test]
fn only_shadow_storage_may_change_in_a_snapshot() {
    let folder = Folder::new("changed");
    let before = Fake::new();
    let (bytes, used) = before.backup();
    let changed_at = |unit: usize, owner: Option<&str>| {
        let mut volume = before.clone();
        volume.bytes[unit * CLUSTER] ^= 1;
        let owner = owner.map(|owner| (unit as u64, owner.to_owned()));
        volume.owners.extend(owner);
        volume
    };
    let mut copy = before.copy(&folder, "a");
    copy.look_again(&before);
    // Unused, so nobody cares.
    copy.look_again(&changed_at(1, None));
    assert_eq!(copy.unsteady_units(), 0);
    copy.look_again(&changed_at(3, Some(SHADOW_STORAGE)));
    assert_eq!(copy.unsteady_units(), 1);

    let found = |unit: usize| {
        let mut bytes = bytes.clone();
        bytes[unit * CLUSTER] ^= 1;
        compare(&copy, &bytes, &used)
    };
    assert_eq!(found(3), []);
    assert_eq!(found(6), [Difference::Content(6)]);
    let mut missing = used.clone();
    missing[0] &= !(1 << 3);
    let expected = [Difference::Missing(3)];
    assert_eq!(compare(&copy, &bytes, &missing), expected);

    let mut other_bitmap = before.clone();
    other_bitmap.bitmap[0] ^= 2;
    let refused = [
        changed_at(3, Some(r"\file::$DATA")),
        changed_at(3, None),
        changed_at(CLUSTERS, None),
        other_bitmap,
    ];
    for (case, volume) in refused.iter().enumerate() {
        let mut copy = before.copy(&folder, &case.to_string());
        let looked = AssertUnwindSafe(|| copy.look_again(volume));
        assert!(panic::catch_unwind(looked).is_err(), "case {case}");
    }
}

#[test]
fn shadow_storage_is_known_by_folder_and_name() {
    let id = "{3808876b-c176-4e48-b7ae-04046e6cc752}";
    let owners = [
        (SHADOW_STORAGE.to_owned(), true),
        (format!(r"\System Volume Information\12{id}::$DATA"), true),
        (format!(r"\System Volume Information\{id}::$DATA"), true),
        (
            r"\System Volume Information\tracking.log::$DATA".to_owned(),
            false,
        ),
        (format!(r"\{id}::$DATA"), false),
        (format!(r"\a\System Volume Information\{id}::$DATA"), false),
        (r"\$LogFile::$DATA".to_owned(), false),
        (String::new(), false),
    ];
    for (owner, expected) in owners {
        assert_eq!(is_shadow_storage(&owner), expected, "{owner}");
    }
}

/// The snapshot returned the same to both reads of the reference reader, and something else to the
/// backup.
#[test]
fn only_shadow_storage_may_differ_for_the_backup() {
    let folder = Folder::new("seen");
    let mut volume = Fake::new();
    volume.owners = vec![
        (3, SHADOW_STORAGE.to_owned()),
        (6, r"\file::$DATA".to_owned()),
    ];
    let (bytes, used) = volume.backup();
    let wrong = |units: &[usize]| {
        let mut bytes = bytes.clone();
        units.iter().for_each(|unit| bytes[unit * CLUSTER] ^= 1);
        bytes
    };
    let mut copy = volume.copy(&folder, "a");
    // Nobody has asked who owns it.
    assert_eq!(
        compare(&copy, &wrong(&[3]), &used),
        [Difference::Content(3)]
    );

    // The last one has no owner.
    copy.ask_owners(&volume, &[3, 6, 9]);
    copy.look_again(&volume);
    assert_eq!(copy.unsteady_units(), 0);
    let found = compare_counted(&copy, &wrong(&[3, 6, 9]), &used);
    assert_eq!(found.differences, [6, 9].map(Difference::Content));
    assert_eq!(found.skipped, 1);
    assert_eq!(compare_counted(&copy, &bytes, &used).skipped, 0);
    // The backup still has to store it.
    let mut missing = used.clone();
    missing[0] &= !(1 << 3);
    let expected = [Difference::Missing(3)];
    assert_eq!(compare(&copy, &bytes, &missing), expected);
}

#[test]
fn equal_chunks_are_counted_only_with_shadow_storage() {
    let folder = Folder::new("chunks");
    let units = CHUNK / CLUSTER;
    // A used unit of the first, the second and the last chunk.
    let [a, b, c] = [3, units + 2, CLUSTERS];
    let mut before = Fake::new();
    before.owners = vec![
        (a as u64, SHADOW_STORAGE.to_owned()),
        (b as u64, SHADOW_STORAGE.to_owned()),
        (c as u64, r"\file::$DATA".to_owned()),
    ];
    let mut after = before.clone();
    after.bytes[a * CLUSTER] ^= 1;
    let mut first = before.copy(&folder, "a");
    let mut second = after.copy(&folder, "b");
    let count = |first: &_, second: &_| {
        let ChangedChunks {
            differing,
            shadow_storage,
        } = changed_chunks(first, second, CHUNK as u32);
        (differing, shadow_storage)
    };
    assert_eq!(count(&first, &second), (1, 0));
    first.ask_owners(&before, &[a as u64, c as u64]);
    // The first chunk differs anyway, and the last one is of another file.
    assert_eq!(count(&first, &second), (1, 0));
    second.ask_owners(&after, &[b as u64]);
    assert_eq!(count(&first, &second), (1, 1));
    assert_eq!(count(&second, &first), (1, 1));
}

/// For a backup of all sectors. A snapshot does not keep what was free.
#[test]
fn whole_copy_has_the_free_clusters_too() {
    let folder = Folder::new("whole");
    let before = Fake::new();
    let file = File::create_new(folder.path().join("a")).unwrap();
    let mut copy = ReferenceCopy::take(&Whole::new(before.clone()), file);
    assert_eq!(copy.used_units(), copy.units());
    let used = {
        let mut used = vec![0xFF; CLUSTERS / 8 + 1];
        used[CLUSTERS / 8] = (1 << (CLUSTERS % 8 + 1)) - 1;
        used
    };
    assert_eq!(compare(&copy, &before.bytes, &used), []);
    // Of free and used clusters, and of the tail.
    let changed = |unit: usize| {
        let mut volume = before.clone();
        volume.bytes[unit * CLUSTER] ^= 1;
        volume
    };
    for unit in [1, 3, CLUSTERS] {
        let expected = [Difference::Content(unit as u64)];
        assert_eq!(compare(&copy, &changed(unit).bytes, &used), expected);
    }
    for unit in [3, CLUSTERS] {
        let volume = Whole::new(changed(unit));
        let looked = AssertUnwindSafe(|| copy.look_again(&volume));
        assert!(panic::catch_unwind(looked).is_err(), "unit {unit}");
    }
    copy.look_again(&Whole::new(changed(1)));
    assert_eq!(copy.second(1), changed(1).bytes[CLUSTER..2 * CLUSTER]);
    assert_eq!(compare(&copy, &changed(1).bytes, &used), []);
    let expected = [Difference::Content(2)];
    assert_eq!(compare(&copy, &changed(2).bytes, &used), expected);
}

#[test]
fn files_are_told_apart_by_path_length_and_content() {
    let folder = Folder::new("files");
    let inner = folder.path().join("a").join("b");
    fs::create_dir_all(&inner).unwrap();
    fs::create_dir(folder.path().join("System Volume Information")).unwrap();
    fs::write(folder.path().join("System Volume Information/c"), "x").unwrap();
    let files = || read_files(folder.path());
    assert!(files().is_empty());

    let path = inner.join("c");
    let mut seen = Vec::new();
    let mut large = vec![0; WINDOW + 1];
    let mut contents = vec![vec![], vec![0], vec![0; WINDOW], large.clone()];
    large[WINDOW] = 1;
    contents.push(large.clone());
    // Two that differ only in a byte that is not zero.
    for byte in [1, 2] {
        large[0] = byte;
        contents.push(large.clone());
    }
    for content in contents {
        fs::write(&path, &content).unwrap();
        let found = files();
        assert_eq!(found, files());
        let [(name, file)] = &found.iter().collect::<Vec<_>>()[..] else {
            panic!("{found:?}");
        };
        assert_eq!(folder.path().join(name), path);
        assert_eq!(file.len, content.len() as u64);
        assert!(!seen.contains(*file), "{} bytes", content.len());
        seen.push(**file);
    }
}

/// What a failed comparison says about a unit comes from these.
#[test]
fn copy_knows_both_reads_and_where_else_a_content_is() {
    let folder = Folder::new("both");
    let before = Fake::new();
    let mut copy = before.copy(&folder, "a");
    let mut after = before.clone();
    after.bytes[3 * CLUSTER] ^= 1;
    after.owners.push((3, SHADOW_STORAGE.to_owned()));
    copy.look_again(&after);
    let of = |volume: &Fake, unit: usize| volume.bytes[unit * CLUSTER..][..CLUSTER].to_vec();
    assert_eq!(copy.first(3), of(&before, 3));
    assert_eq!(copy.second(3), of(&after, 3));
    assert_eq!(copy.second(6), of(&before, 6));
    assert_eq!(
        copy.first(CLUSTERS as u64),
        before.bytes[CLUSTERS * CLUSTER..]
    );

    // The unused units between them have other bytes than the copy, which does not count.
    assert_eq!(copy.differing_used(0, &after.bytes[..WINDOW]), [3]);
    assert_eq!(copy.differing_used(0, &before.bytes[..WINDOW]), []);

    let wanted = HashSet::from([of(&before, 6), of(&after, 3)]);
    let found: Vec<_> = copy.find(&wanted).into_iter().collect();
    assert_eq!(found, [(of(&before, 6), 6)]);
}

#[test]
fn units_of_which_the_same_is_said_are_one_group() {
    let same = |unit| (unit, "a".to_owned());
    let said = [same(1), same(2), same(4), (5, "b".to_owned())];
    let expected = [(1..3, "a"), (4..5, "a"), (5..6, "b")];
    let expected = expected.map(|(units, text)| (units, text.to_owned()));
    assert_eq!(grouped(said), expected);
    assert_eq!(lines([]), "");
    let many = lines((0..50).map(|it| same(it * 2)));
    assert_eq!(many.lines().filter(|it| it.contains("1 units")).count(), 40);
    assert!(many.ends_with("and 10 more groups"), "{many}");

    let known: [(&str, &[u8]); 3] = [("x", &[1, 2]), ("y", &[1, 2]), ("z", &[0, 0])];
    assert_eq!(likeness(&[1, 2], &known), "as x, as y");
    assert_eq!(likeness(&[0, 0], &known), "all 0x00, as z");
    assert_eq!(likeness(&[2, 1], &known), "as nothing known");
    let places = [None, Some(3), Some(9)].map(|origin| distance(7, origin));
    let expected = [
        "no unit of the first read",
        "the unit 4 before",
        "the unit 2 after",
    ];
    assert_eq!(places, expected);
}
