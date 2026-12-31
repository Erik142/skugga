use skugga_os::PartitionType;
use tempfile::TempDir;

use super::*;

const SERIAL: &str = "S1";
const GUID: [u8; 16] = [3; 16];

/// A disk of which each answer is another value. Nothing fails.
#[derive(Default)]
struct Fake {
    images: Vec<BackingImage>,
    ledger: Vec<Entry>,
}

impl Disk for Fake {
    fn number(&self) -> io::Result<u32> {
        Ok(8)
    }

    fn description(&self) -> io::Result<DiskDescription> {
        Ok(DiskDescription {
            bus_type: 17,
            serial_number: Some(SERIAL.to_owned()),
            model: None,
        })
    }

    fn geometry(&self) -> io::Result<DiskGeometry> {
        Ok(DiskGeometry {
            size: 1000,
            sector_size: 10,
        })
    }

    fn size(&self) -> io::Result<u64> {
        Ok(2000)
    }

    fn sector_size(&self) -> io::Result<u32> {
        Ok(20)
    }

    fn layout(&self) -> io::Result<DiskLayout> {
        Ok(DiskLayout {
            guid: Some(GUID),
            partitions: vec![PartitionType::Mbr(7)],
        })
    }

    fn backing_images(&self) -> io::Result<Vec<BackingImage>> {
        Ok(self.images.clone())
    }

    fn ledger(&self) -> Vec<Entry> {
        self.ledger.clone()
    }
}

fn facts(disk: Fake) -> Facts {
    collect(&Arc::new(disk), 7, &Deadline::start())
}

fn image(path: PathBuf, ancestors: u32) -> BackingImage {
    BackingImage { path, ancestors }
}

/// Two images in a folder.
fn folder() -> TempDir {
    let folder = tempfile::tempdir().unwrap();
    for name in ["a.vhdx", "b.vhdx"] {
        fs::write(folder.path().join(name), name).unwrap();
    }
    folder
}

fn identity(path: &Path) -> FileIdentity {
    FileIdentity::of(path).unwrap().unwrap()
}

#[test]
fn every_answer_becomes_the_fact_of_its_query() {
    let Facts {
        disk,
        ledger,
        places,
        marker,
        confirmed,
    } = facts(Fake::default());
    assert_eq!((disk.requested, disk.number), (7, Ok(8)));
    assert_eq!(disk.bus_type, Ok(BusType(17)));
    assert_eq!(disk.sizes, [Ok(1000), Ok(2000)]);
    assert_eq!(disk.sector_sizes, [Ok(10), Ok(20)]);
    assert_eq!(disk.serial_number, Ok(Some(SERIAL.to_owned())));
    assert_eq!(disk.model, Ok(None));
    assert_eq!(disk.disk_guid, Ok(Some(GUID)));
    assert_eq!(disk.partitions, Ok(vec![PartitionType::Mbr(7)]));
    assert!(disk.backing_files.is_ok_and(|files| files.is_empty()));
    assert_eq!(ledger, []);

    // What is not looked for is not known.
    let missing = Err(NoAnswer::Missing);
    let Places {
        windows,
        boot,
        page_files,
        repository,
        source,
    } = places;
    for place in [windows, boot, page_files, repository, source] {
        assert_eq!(place, missing);
    }
    assert_eq!(marker, Err(NoAnswer::Missing));
    assert!(confirmed.is_none());
}

/// Path, identity and parent of each backing file.
fn backing_files(images: Vec<BackingImage>) -> Vec<(PathBuf, Answer<FileIdentity>, Answer<bool>)> {
    let disk = Fake {
        images,
        ..Fake::default()
    };
    let files = facts(disk).disk.backing_files.unwrap();
    let fields = |file: BackingFile| (file.path, file.identity, file.has_parent);
    files.into_iter().map(fields).collect()
}

#[test]
fn only_the_file_of_a_differencing_disk_itself_counts() {
    let folder = folder();
    let real = fs::canonicalize(folder.path()).unwrap();
    let [a, b] = ["a.vhdx", "b.vhdx"].map(|name| real.join(name));
    let fact = |path: &PathBuf, parent| (path.clone(), Ok(identity(path)), Ok(parent));

    let files = backing_files(vec![image(a.clone(), 0)]);
    assert_eq!(files, [fact(&a, false)]);
    for order in [[(&a, 1), (&b, 0)], [(&b, 0), (&a, 1)]] {
        let images = order.map(|(path, ancestors)| image(path.clone(), ancestors));
        assert_eq!(backing_files(images.to_vec()), [fact(&a, true)]);
    }
    let files = backing_files(vec![image(a.clone(), 0), image(b.clone(), 0)]);
    assert_eq!(files, [fact(&a, false), fact(&b, false)]);
}

#[test]
fn backing_file_that_cannot_be_examined_has_no_identity() {
    let gone = folder().path().join("gone.vhdx");
    let files = backing_files(vec![image(gone.clone(), 0)]);
    let [(path, Err(NoAnswer::Failed(_)), Ok(false))] = &files[..] else {
        panic!("{files:?}");
    };
    assert_eq!(*path, gone);
}

/// Whether the image of the disk counts as one of a ledger with this path and the identity that
/// the file with this path has.
fn is_listed(image_path: PathBuf, listed: PathBuf) -> bool {
    let entry = Entry {
        identity: identity(&fs::canonicalize(&listed).unwrap()),
        path: listed,
    };
    let facts = facts(Fake {
        images: vec![image(image_path, 0)],
        ledger: vec![entry],
    });
    let [file] = &facts.disk.backing_files.unwrap()[..] else {
        panic!("not one file");
    };
    let entry = Entry {
        path: file.path.clone(),
        identity: file.identity.unwrap(),
    };
    facts.ledger.contains(&entry)
}

/// Windows names the volume of a backing file by a GUID, the ledger by a letter.
#[test]
fn paths_are_compared_in_one_form() {
    let folder = folder();
    let path = |name: &str| folder.path().join(name);
    fs::create_dir(path("below")).unwrap();
    fs::hard_link(path("a.vhdx"), path("second.vhdx")).unwrap();
    let detour = path("below").join("..").join("a.vhdx");
    assert!(is_listed(path("a.vhdx"), path("a.vhdx")));
    assert!(is_listed(path("a.vhdx"), detour.clone()));
    assert!(is_listed(detour, path("a.vhdx")));
    assert!(!is_listed(path("a.vhdx"), path("b.vhdx")));
    // The identity alone is not enough.
    assert!(!is_listed(path("a.vhdx"), path("second.vhdx")));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(path("a.vhdx"), path("link.vhdx")).unwrap();
        assert!(!is_listed(path("a.vhdx"), path("link.vhdx")));
    }
}

#[test]
fn ledger_entry_whose_folder_is_gone_is_left_out() {
    let folder = folder();
    let entry = |path: PathBuf| Entry {
        path,
        identity: identity(&folder.path().join("a.vhdx")),
    };
    let here = fs::canonicalize(folder.path()).unwrap().join("a.vhdx");
    let ledger = vec![
        entry(folder.path().join("gone/a.vhdx")),
        entry(here.clone()),
    ];
    let disk = Fake {
        ledger,
        ..Fake::default()
    };
    assert_eq!(facts(disk).ledger, [entry(here)]);
}

fn asked<T: Send + 'static>(
    deadline: &Deadline,
    query: fn() -> io::Result<T>,
) -> (Answer<T>, String) {
    let answer = deadline.query(&Arc::new(()), move |()| query());
    let text = answer.as_ref().err().map(ToString::to_string);
    (answer, text.unwrap_or_default())
}

#[test]
fn failed_query_keeps_its_error_code() {
    let ask = |query| asked::<()>(&Deadline::start(), query);
    let (failed, text) = ask(|| Err(io::Error::from_raw_os_error(5)));
    assert_eq!(failed, Err(NoAnswer::Failed(Some(5))));
    assert_eq!(text, "the query failed with error 5");
    // The kind was changed on the way.
    let (failed, _) = ask(|| {
        let refused = io::Error::from_raw_os_error(53);
        Err(io::Error::new(io::ErrorKind::HostUnreachable, refused))
    });
    assert_eq!(failed, Err(NoAnswer::Failed(Some(53))));
    let (failed, text) = ask(|| Err(io::Error::other("no code")));
    assert_eq!(failed, Err(NoAnswer::Failed(None)));
    assert_eq!(text, "the query failed");
}

#[test]
fn query_without_time_says_so() {
    let over = Deadline(Instant::now());
    let (late, text) = asked(&over, || Ok(()));
    assert_eq!(late, Err(NoAnswer::TimedOut));
    assert_eq!(text, "the query timed out");
}
