use std::io::ErrorKind;

use super::*;
use crate::facts::{Answer, NoAnswer};

const WINDOWS: &str = r"C:\Windows";
const BOOT: &str = r"\Device\HarddiskVolume1";
const PAGE_FILE: &str = r"D:\pagefile.sys";
const FAILED: Answer<Vec<u32>> = Err(NoAnswer::Failed(None));

/// A computer whose Windows is on disk 0, its boot partition on disk 1 and its page file on
/// disk 2, unless a test changes it. What it does not know is an error.
struct Fake {
    windows: Option<&'static str>,
    boot: Option<&'static str>,
    page_files: Option<Vec<&'static str>>,
    /// Which disks a volume lies on. The first entry for a name counts.
    volumes: Vec<(VolumeName, Vec<u32>)>,
    /// The files of the virtual disks. A disk without an entry is a physical one.
    images: Vec<(u32, Vec<&'static str>)>,
    /// The disk of a storage pool.
    pool: Option<u32>,
    /// A disk that says nothing about its files.
    silent: Option<u32>,
    /// Each disk is a virtual one inside the disk with the next number.
    is_endless: bool,
}

impl Fake {
    fn new() -> Self {
        Self {
            windows: Some(WINDOWS),
            boot: Some(BOOT),
            page_files: Some(vec![PAGE_FILE]),
            volumes: vec![
                (below(WINDOWS), vec![0]),
                (device(r"\\?\GLOBALROOT\Device\HarddiskVolume1"), vec![1]),
                (below(PAGE_FILE), vec![2]),
            ],
            images: Vec::new(),
            pool: None,
            silent: None,
            is_endless: false,
        }
    }

    /// Puts a virtual disk on the volume of a new file, which lies on these disks.
    fn keep_in(&mut self, disk: u32, file: &'static str, disks: &[u32]) {
        self.move_to(file, disks);
        match self.images.iter_mut().find(|(it, _)| *it == disk) {
            Some((_, files)) => files.push(file),
            None => self.images.push((disk, vec![file])),
        }
    }

    fn move_to(&mut self, file: &str, disks: &[u32]) {
        self.volumes
            .insert(0, (VolumeName::of(file).unwrap(), disks.to_vec()));
    }

    fn places(self) -> Places {
        find(self, None, &Deadline::start())
    }

    /// The disks of Windows, of the boot partition and of the page files.
    fn found(self) -> [Answer<Vec<u32>>; 3] {
        let places = self.places();
        [places.windows, places.boot, places.page_files]
    }
}

fn name(name: Option<&str>) -> io::Result<String> {
    let name = name.map(str::to_owned);
    name.ok_or_else(|| ErrorKind::PermissionDenied.into())
}

impl Computer for Fake {
    fn windows_folder(&self) -> io::Result<String> {
        name(self.windows)
    }

    fn system_partition(&self) -> io::Result<String> {
        name(self.boot)
    }

    fn page_files(&self) -> io::Result<Vec<String>> {
        let files = self.page_files.as_ref().ok_or(ErrorKind::Other)?;
        Ok(files.iter().map(|&file| file.to_owned()).collect())
    }

    fn disks_of(&self, volume: &VolumeName) -> io::Result<Vec<u32>> {
        if self.is_endless
            && let VolumeName::Device(name) = volume
            && let Some(disk) = name.strip_prefix(r"\\?\Volume{")
        {
            let disk = disk.trim_end_matches('}');
            return Ok(vec![disk.parse().unwrap()]);
        }
        let known = self.volumes.iter().find(|(name, _)| name == volume);
        let (_, disks) = known.ok_or(ErrorKind::NotFound)?;
        Ok(disks.clone())
    }

    fn bus_type(&self, disk: u32) -> io::Result<BusType> {
        let is_pool = self.pool == Some(disk);
        Ok(BusType(if is_pool { 16 } else { 17 }))
    }

    fn backing_images(&self, disk: u32) -> io::Result<Vec<BackingImage>> {
        if self.silent == Some(disk) {
            return Err(ErrorKind::Other.into());
        }
        let image = |path: String| BackingImage {
            path: path.into(),
            ancestors: 0,
        };
        if self.is_endless {
            return Ok(vec![image(format!(r"\\?\Volume{{{}}}\a.vhdx", disk + 1))]);
        }
        let files = self.images.iter().find(|(it, _)| *it == disk);
        let files = files.map(|(_, files)| files.clone()).unwrap_or_default();
        Ok(files.into_iter().map(|it| image(it.to_owned())).collect())
    }

    /// There is no link.
    fn final_path(&self, folder: &Path) -> io::Result<String> {
        Ok(folder.to_str().unwrap().to_owned())
    }

    fn entries(&self, _: &Path) -> io::Result<Vec<FolderEntry>> {
        Ok(Vec::new())
    }

    fn shared_folder(&self, _: &str) -> io::Result<Option<String>> {
        Ok(None)
    }
}

fn below(path: &str) -> VolumeName {
    VolumeName::Below(path.to_owned())
}

fn device(path: &str) -> VolumeName {
    VolumeName::Device(path.to_owned())
}

#[test]
fn each_place_is_on_the_disks_of_its_volume() {
    let found = Fake::new().found();
    assert_eq!(found, [Ok(vec![0]), Ok(vec![1]), Ok(vec![2])]);

    // Several page files, and none at all.
    let mut fake = Fake::new();
    fake.page_files = Some(vec![PAGE_FILE, WINDOWS, PAGE_FILE]);
    assert_eq!(fake.places().page_files, Ok(vec![0, 2]));
    let mut fake = Fake::new();
    fake.page_files = Some(Vec::new());
    assert_eq!(fake.places().page_files, Ok(Vec::new()));
}

#[test]
fn volume_over_several_disks_protects_all_of_them() {
    for (at, file) in [WINDOWS, BOOT, PAGE_FILE].into_iter().enumerate() {
        let mut fake = Fake::new();
        fake.move_to(file, &[7, 5, 7, 9]);
        assert_eq!(fake.found()[at], Ok(vec![5, 7, 9]), "{file}");
    }
}

/// The disks of the repository and of the source, for a repository on the volume of the page file.
fn found_for(fake: Fake, source: Option<u32>) -> [Answer<Vec<u32>>; 2] {
    const ID: [u8; 16] = [4; 16];
    let repository = RepositoryPlace {
        path: PAGE_FILE.into(),
        id: ID,
        read_id: |folder| Ok((folder == Path::new(PAGE_FILE)).then_some(ID)),
    };
    let operation = match source {
        None => Operation::restore(repository),
        Some(disk) => Operation::clone(repository, disk),
    };
    let places = find(fake, Some(&operation), &Deadline::start());
    [places.repository, places.source]
}

#[test]
fn repository_and_source_are_on_disks_of_their_own() {
    let found = found_for(Fake::new(), None);
    assert_eq!(found, [Ok(vec![2]), Ok(Vec::new())]);

    // Source 4 is a virtual disk in a file on disk 6.
    let mut fake = Fake::new();
    fake.keep_in(4, r"\\?\Volume{a}\a.vhdx", &[6]);
    assert_eq!(found_for(fake, Some(4)), [Ok(vec![2]), Ok(vec![4, 6])]);

    let mut fake = Fake::new();
    fake.silent = Some(5);
    assert_eq!(found_for(fake, Some(5)), [Ok(vec![2]), FAILED]);
    let mut fake = Fake::new();
    fake.silent = Some(2);
    assert_eq!(found_for(fake, Some(5)), [FAILED, Ok(vec![5])]);
    let mut fake = Fake::new();
    fake.pool = Some(5);
    assert_eq!(found_for(fake, Some(5)), [Ok(vec![2]), FAILED]);
    let mut fake = Fake::new();
    fake.pool = Some(2);
    assert_eq!(found_for(fake, Some(5)), [FAILED, Ok(vec![5])]);
}

/// What goes wrong, and whether it is with Windows, the boot partition and the page files.
type Trouble = (&'static str, fn(&mut Fake), [bool; 3]);

const TROUBLES: [Trouble; 12] = [
    ("no folder", |it| it.windows = None, [true, false, false]),
    ("no partition", |it| it.boot = None, [false, true, false]),
    ("no files", |it| it.page_files = None, [false, false, true]),
    (
        "a name of another form",
        |it| it.boot = Some(r"multi(0)disk(0)rdisk(0)partition(1)"),
        [false, true, false],
    ),
    (
        "one page file of two is on an unknown volume",
        |it| it.page_files = Some(vec![PAGE_FILE, r"X:\pagefile.sys"]),
        [false, false, true],
    ),
    (
        "a volume on no disk",
        |it| it.move_to(WINDOWS, &[]),
        [true, false, false],
    ),
    (
        "a silent disk",
        |it| it.silent = Some(1),
        [false, true, false],
    ),
    (
        "a disk of a storage pool",
        |it| it.pool = Some(2),
        [false, false, true],
    ),
    (
        "a backing file on a disk of a storage pool",
        |it| {
            it.keep_in(0, r"\\?\Volume{a}\a.vhdx", &[3]);
            it.pool = Some(3);
        },
        [true, false, false],
    ),
    (
        "a backing file on an unknown volume",
        |it| it.images = vec![(2, vec![r"\\?\Volume{x}\a.vhdx"])],
        [false, false, true],
    ),
    (
        "a backing file on no disk",
        |it| it.keep_in(2, r"\\?\Volume{x}\a.vhdx", &[]),
        [false, false, true],
    ),
    (
        "a backing file on a server",
        |it| it.images = vec![(0, vec![r"\\server\share\a.vhdx"])],
        [true, false, false],
    ),
];

#[test]
fn place_that_cannot_be_found_is_unknown() {
    for (what, spoil, expected) in TROUBLES {
        let mut fake = Fake::new();
        spoil(&mut fake);
        let found = fake.found().map(|disks| disks == FAILED);
        assert_eq!(found, expected, "{what}");
    }
}

#[test]
fn place_on_a_vhdx_also_protects_the_disks_of_its_backing_file() {
    let mut fake = Fake::new();
    // Disk 0 is in a file on disks 3 and 4, of which 4 is in a file on disk 5.
    fake.keep_in(0, r"\\?\Volume{a}\outer\a.vhdx", &[3, 4]);
    fake.keep_in(4, r"\\?\Volume{b}\b.vhdx", &[5]);
    // Disk 1 is a differencing disk, and its parent is on another disk.
    fake.keep_in(1, r"\\?\Volume{c}\child.vhdx", &[5]);
    fake.keep_in(1, r"\\?\Volume{d}\parent.vhdx", &[6]);
    let found = fake.found();
    assert_eq!(
        found,
        [Ok(vec![0, 3, 4, 5]), Ok(vec![1, 5, 6]), Ok(vec![2])]
    );
}

#[test]
fn cycle_and_endless_chain_are_unknown() {
    let mut fake = Fake::new();
    fake.keep_in(0, r"\\?\Volume{a}\a.vhdx", &[3]);
    fake.keep_in(3, r"\\?\Volume{b}\b.vhdx", &[4, 0]);
    assert_eq!(fake.found(), [FAILED, Ok(vec![1]), Ok(vec![2])]);

    let mut fake = Fake::new();
    fake.is_endless = true;
    assert_eq!(fake.found(), [FAILED, FAILED, FAILED]);
}

#[test]
fn longest_chain_that_is_followed_has_eight_disks() {
    const FILES: [&str; 8] = [
        r"\\?\Volume{a}\x",
        r"\\?\Volume{b}\x",
        r"\\?\Volume{c}\x",
        r"\\?\Volume{d}\x",
        r"\\?\Volume{e}\x",
        r"\\?\Volume{f}\x",
        r"\\?\Volume{g}\x",
        r"\\?\Volume{h}\x",
    ];
    for (files, expected) in [(7, Ok((10..18).collect())), (8, FAILED)] {
        let mut fake = Fake::new();
        fake.move_to(WINDOWS, &[10]);
        for (disk, file) in (10..).zip(&FILES[..files]) {
            fake.keep_in(disk, file, &[disk + 1]);
        }
        assert_eq!(fake.places().windows, expected, "{files}");
    }
}

#[test]
fn volume_is_found_in_every_form_of_a_name() {
    let boot = device(r"\\?\GLOBALROOT\Device\HarddiskVolume3");
    let volume = device(r"\\?\Volume{0a-1}");
    for (name, expected) in [
        (r"\Device\HarddiskVolume3", Some(&boot)),
        (r"\Device\HarddiskVolume3\", Some(&boot)),
        (r"\Device\HarddiskVolume3\a\pagefile.sys", Some(&boot)),
        (r"\\?\Volume{0a-1}", Some(&volume)),
        (r"\\?\Volume{0a-1}\a\b.vhdx", Some(&volume)),
        (r"C:\Windows", Some(&below(r"C:\Windows"))),
        (r"d:\pagefile.sys", Some(&below(r"d:\pagefile.sys"))),
        (r"\??\C:\pagefile.sys", Some(&below(r"C:\pagefile.sys"))),
        // Would mean the current folder, or a folder of the current drive.
        ("", None),
        ("pagefile.sys", None),
        (r"\pagefile.sys", None),
        ("C:", None),
        (r"C:pagefile.sys", None),
        (r"\Device\", None),
        (r"\Device\\pagefile.sys", None),
        (r"\\server\share\a.vhdx", None),
        (r"\\?\UNC\server\share\a.vhdx", None),
        (r"\\?\PhysicalDrive0", None),
        ("(no name)", None),
    ] {
        assert_eq!(VolumeName::of(name).as_ref(), expected, "{name}");
    }
}
