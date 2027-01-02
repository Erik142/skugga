//! A computer whose disks and programs are only lists.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::{fs, mem};

use tempfile::TempDir;

use super::ledger::{self, PLAIN};
use super::vhdx::disks::Checked;
use super::vhdx::image::Image;
use super::vhdx::names::{Letter, SnapshotId, VolumeName};
use super::vhdx::programs::{Machine, Request, Start};
use super::vhdx::{Harness, Vhdx};

/// The first volume that the fake has on a disk. The number of a further one is 100 higher each.
pub fn volume_of(disk: u32) -> VolumeName {
    let name = format!(r"\\?\Volume{{0a000000-0000-0000-0000-{disk:012}}}");
    VolumeName::parse(&name).unwrap()
}

/// The id of the snapshot that the fake has of the first volume on a disk.
pub fn snapshot_of(disk: u8) -> SnapshotId {
    SnapshotId::from([disk; 16])
}

/// What the fake answers, and what it was asked to do.
pub struct State {
    /// The attached images with the numbers of their disks.
    pub disks: Vec<(PathBuf, u32)>,
    next_disk: u32,
    /// The answers of the guard, from the last one on. If none is left, the ledger decides.
    pub answers: Vec<Result<(), String>>,
    /// The disks that `diskpart` marks, if not that of the image.
    pub marked: Option<&'static [u32]>,
    pub volumes: Vec<(VolumeName, Vec<u32>)>,
    pub letters: Vec<(PathBuf, VolumeName)>,
    pub snapshots: Vec<(SnapshotId, VolumeName)>,
    /// The checks of the guard, and all programs that a change needs.
    events: Vec<String>,
}

impl State {
    pub fn programs(&self) -> impl Iterator<Item = &String> {
        self.events.iter().filter(|it| !it.starts_with("check"))
    }

    fn disk_of(&self, image: &Path) -> Result<u32, String> {
        let found = self.disks.iter().find(|(path, _)| path == image);
        found
            .map(|(_, disk)| *disk)
            .ok_or_else(|| "one disk was expected".to_owned())
    }

    fn attach(&mut self, image: &Path) {
        self.disks.push((image.to_owned(), self.next_disk));
        self.next_disk += 1;
    }

    fn detach(&mut self, image: &Path) {
        self.disks.retain(|(path, _)| path != image);
    }

    /// As `mountvol` does.
    fn mount(&mut self, place: &OsStr, volume: Option<VolumeName>) {
        let place = place.to_str().unwrap();
        let is_letter = place.len() == 2;
        let place = PathBuf::from(format!("{place}{}", if is_letter { r"\" } else { "" }));
        self.letters.retain(|(other, _)| *other != place);
        self.letters.extend(volume.map(|volume| (place, volume)));
    }
}

struct Fake(Rc<RefCell<State>>);

impl Fake {
    fn note(&self, event: &str) {
        self.0.borrow_mut().events.push(event.to_owned());
    }

    /// `image` is what the script has in its first quotes.
    fn format(&self, image: Option<&str>) -> Result<(), String> {
        self.note("format");
        let mut state = self.0.borrow_mut();
        let disk = state.disk_of(Path::new(image.unwrap()))?;
        let known = state.volumes.iter().filter(|(_, on)| *on == [disk]);
        let number = known
            .zip(1..)
            .fold(disk, |_, (_, index)| disk + 100 * index);
        state.volumes.push((volume_of(number), vec![disk]));
        Ok(())
    }
}

impl Machine for Fake {
    fn run(&self, request: Request) -> Result<String, String> {
        match request {
            Request::Create(image)
            | Request::CreateLarge(image)
            | Request::CreateSized { image, .. } => fs::write(image.path(), "").unwrap(),
            Request::Attach(image) | Request::AttachReadOnly(image) => {
                self.0.borrow_mut().attach(image.path())
            }
            Request::Detach(image) => self.0.borrow_mut().detach(image.path()),
            Request::Selected(disk) => {
                self.note("selected");
                let state = self.0.borrow();
                let own = [state.disk_of(disk.image().path())?];
                return Ok(list_of_disks(state.marked.unwrap_or(&own)));
            }
            // A failure asks for it.
            Request::List => {}
            Request::CreateChild { .. } => panic!("{request:?}"),
        }
        Ok(String::new())
    }

    fn change(&self, change: Checked) -> Result<String, String> {
        match change.start() {
            Start::Diskpart(script) => self.format(script[0].split('"').nth(1))?,
            Start::PowerShell(script) if script.contains("Set-Disk") => {
                self.note(state_set_by(&script));
            }
            Start::PowerShell(script) => self.format(script.split('\'').nth(1))?,
            start @ Start::NewImage { .. } => panic!("{start:?}"),
            Start::MountVol(arguments) => {
                let volume = arguments[1].to_str().and_then(VolumeName::parse);
                self.note(volume.as_ref().map_or("remove", |_| "mount"));
                self.0.borrow_mut().mount(&arguments[0], volume);
            }
            Start::ChkDsk(_) => self.note("chk"),
            Start::FsUtil(arguments) => self.note(arguments[0].to_str().unwrap()),
            Start::VssAdmin(arguments) => self.note(arguments[0].to_str().unwrap()),
            Start::DeleteSnapshot(deleted) => {
                self.note("delete");
                let mut state = self.0.borrow_mut();
                state.snapshots.retain(|(id, _)| *id != deleted);
            }
        }
        Ok(String::new())
    }

    fn volumes(&self) -> Result<String, String> {
        self.note("volumes");
        let state = self.0.borrow();
        let names = state.volumes.iter().map(|(name, _)| name.root());
        let lines: Vec<_> = names.map(|name| name.display().to_string()).collect();
        Ok(lines.join("\r\n"))
    }

    fn snapshots(&self) -> Result<String, String> {
        self.note("snapshots");
        Ok(list_of_snapshots(&self.0.borrow().snapshots))
    }

    fn disk_of(&self, image: &Image) -> Result<u32, String> {
        self.0.borrow().disk_of(image.path())
    }

    fn check(&self, disk: u32) -> Result<(), String> {
        self.note(&format!("check {disk}"));
        let mut state = self.0.borrow_mut();
        if let Some(answer) = state.answers.pop() {
            return answer;
        }
        let (image, _) = state.disks.iter().find(|(_, it)| *it == disk).unwrap();
        // A nested image is one folder below the ledger.
        let folders = image.ancestors().skip(1).take(2);
        let mut entries = folders.flat_map(|folder| ledger::read(folder).unwrap());
        if entries.any(|entry| entry.path == *image) {
            Ok(())
        } else {
            Err("not in the ledger".to_owned())
        }
    }

    fn disks_with(&self, volume: &VolumeName) -> Result<Vec<u32>, String> {
        let state = self.0.borrow();
        let found = state.volumes.iter().find(|(name, _)| name == volume);
        let disks = found.map(|(_, disks)| disks.clone());
        disks.ok_or_else(|| "no volume".to_owned())
    }

    fn volume_at(&self, path: &Path) -> Result<Option<VolumeName>, String> {
        let state = self.0.borrow();
        let found = state.letters.iter().find(|(place, _)| place == path);
        Ok(found.map(|(_, volume)| volume.clone()))
    }
}

/// What the script that sets the state of a disk asks for.
fn state_set_by(script: &str) -> &'static str {
    match script.rsplit(' ').take(2).collect::<Vec<_>>()[..] {
        ["$true", "-IsOffline"] => "offline",
        ["$false", "-IsOffline"] => "online",
        ["$true", "-IsReadOnly"] => "read-only",
        _ => panic!("{script}"),
    }
}

/// A harness on a fake computer, whose disk 0 has a volume with the last letter. The first image
/// becomes disk 5.
pub struct Setup {
    pub state: Rc<RefCell<State>>,
    pub harness: Harness,
    directory: TempDir,
}

impl Setup {
    pub fn new() -> Self {
        let last = Letter::all().next().unwrap().root();
        let state = Rc::new(RefCell::new(State {
            disks: Vec::new(),
            next_disk: 5,
            answers: Vec::new(),
            marked: None,
            volumes: vec![(volume_of(0), vec![0])],
            letters: vec![(last, volume_of(0))],
            snapshots: [0, 5]
                .map(|disk| (snapshot_of(disk), volume_of(disk.into())))
                .into(),
            events: Vec::new(),
        }));
        let directory = tempfile::tempdir().unwrap();
        let images = directory.path().join("images");
        let machine = Box::new(Fake(Rc::clone(&state)));
        let harness = Harness::new(&images, PLAIN, machine).unwrap();
        fs::create_dir(directory.path().join("folder")).unwrap();
        Self {
            state,
            harness,
            directory,
        }
    }

    pub fn attached_image(&self) -> Vhdx<'_> {
        let image = self.harness.create("image").unwrap();
        image.attach().unwrap();
        image
    }

    /// For a mount point.
    pub fn folder(&self) -> PathBuf {
        self.directory.path().join("folder")
    }

    pub fn take_events(&self) -> Vec<String> {
        mem::take(&mut self.state.borrow_mut().events)
    }
}

/// What `vssadmin list shadows` prints. Each snapshot is in a set of its own.
pub fn list_of_snapshots(snapshots: &[(SnapshotId, VolumeName)]) -> String {
    let mut lines = vec!["vssadmin 1.1 - Volume Shadow Copy Service".to_owned()];
    for (id, volume) in snapshots {
        let volume = volume.root();
        let volume = volume.display();
        lines.extend([
            format!("Contents of shadow copy set ID: {}", snapshot_of(0xEE)),
            "   Contained 1 shadow copies at creation time: 12/31/2026 1:00:00 PM".to_owned(),
            format!("      Shadow Copy ID: {id}"),
            format!("         Original Volume: (T:){volume}"),
            "         Shadow Copy Volume: HarddiskVolumeShadowCopy1".to_owned(),
            String::new(),
        ]);
    }
    lines.join("\r\n")
}

/// What `list disk` prints, with a mark at these disks. The last column has stars of its own.
pub fn list_of_disks(marked: &[u32]) -> String {
    let mut lines = vec!["  Disk ###  Status         Size     Free     Dyn  Gpt".to_owned()];
    for disk in 0..8 {
        let mark = if marked.contains(&disk) { '*' } else { ' ' };
        lines.push(format!(
            "{mark} Disk {disk}    Online          150 GB      0 B        *"
        ));
    }
    lines.join("\r\n")
}
