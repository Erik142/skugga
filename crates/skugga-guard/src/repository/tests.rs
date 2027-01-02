mod volumes;

use skugga_os::BackingImage;

use super::*;
use crate::facts::BusType;
use crate::places::{FolderEntry, VolumeName};

const ID: [u8; 16] = [1; 16];

/// A computer whose volume `\\?\Volume{7}` is on disk 7. What it does not know is an error.
#[derive(Default)]
struct Fake {
    /// Where paths lead to: to another path, or to a server or a file that is `gone` or `absent`. One
    /// that starts with a volume leads to itself, if it is not listed.
    links: Vec<(&'static str, &'static str)>,
    shares: Vec<(&'static str, &'static str)>,
    /// The files of the virtual disks.
    images: Vec<(u32, &'static str)>,
    /// The folders with something in them. A name that ends with `>` is that of a link.
    folders: Vec<(&'static str, Vec<&'static str>)>,
    /// Says nothing about its shares.
    hides_shares: bool,
}

impl Computer for Fake {
    fn windows_folder(&self) -> io::Result<String> {
        unreachable!("not asked for a repository")
    }

    fn system_partition(&self) -> io::Result<String> {
        unreachable!("not asked for a repository")
    }

    fn page_files(&self) -> io::Result<Vec<String>> {
        unreachable!("not asked for a repository")
    }

    fn disks_of(&self, volume: &VolumeName) -> io::Result<Vec<u32>> {
        let VolumeName::Device(name) = volume else {
            panic!("{volume:?} was not resolved");
        };
        let number = name.strip_prefix(r"\\?\Volume{").unwrap();
        Ok(vec![number.trim_end_matches('}').parse().unwrap()])
    }

    fn bus_type(&self, _: u32) -> io::Result<BusType> {
        Ok(BusType(17))
    }

    fn backing_images(&self, disk: u32) -> io::Result<Vec<BackingImage>> {
        let own = self.images.iter().filter(|(it, _)| *it == disk);
        let image = |&(_, path): &(u32, &str)| BackingImage {
            path: path.into(),
            ancestors: 0,
        };
        Ok(own.map(image).collect())
    }

    fn final_path(&self, path: &Path) -> io::Result<String> {
        let path = path.to_str().unwrap();
        if path.contains("gone") {
            return Err(ErrorKind::HostUnreachable.into());
        }
        if path.contains("absent") {
            return Err(ErrorKind::NotFound.into());
        }
        let known = self.links.iter().find(|(from, _)| *from == path);
        match known {
            Some((_, "gone")) => Err(ErrorKind::HostUnreachable.into()),
            Some((_, "absent")) => Err(ErrorKind::NotFound.into()),
            Some((_, to)) => Ok((*to).to_owned()),
            None if path.starts_with(r"\\?\Volume{") => Ok(path.to_owned()),
            None => Err(ErrorKind::NotFound.into()),
        }
    }

    fn entries(&self, folder: &Path) -> io::Result<Vec<FolderEntry>> {
        let folder = folder.to_str().unwrap();
        assert!(!folder.contains("gone"), "{folder} is not there");
        let found = self.folders.iter().find(|(it, _)| *it == folder);
        let names = found.map(|(_, names)| names.clone()).unwrap_or_default();
        let entry = |name: &str| FolderEntry {
            name: name.trim_end_matches('>').to_owned(),
            is_link: name.ends_with('>'),
        };
        Ok(names.into_iter().map(entry).collect())
    }

    fn shared_folder(&self, name: &str) -> io::Result<Option<String>> {
        if self.hides_shares {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let known = self.shares.iter().find(|(share, _)| *share == name);
        Ok(known.map(|(_, folder)| (*folder).to_owned()))
    }
}

/// A folder is named after what is in it.
fn read_id(path: &Path) -> io::Result<Option<[u8; 16]>> {
    let path = path.to_str().unwrap();
    match path.trim_end_matches('\\').rsplit('\\').next().unwrap() {
        "same" => Ok(Some(ID)),
        "other" => Ok(Some([2; 16])),
        "none" => Ok(None),
        "locked" => Err(ErrorKind::PermissionDenied.into()),
        _ => panic!("{path} is not the folder of a repository"),
    }
}

/// The disks of the repository. `None` if they are unknown.
fn disks(fake: &Fake, path: &str) -> Option<Vec<u32>> {
    let place = RepositoryPlace {
        path: path.into(),
        id: ID,
        read_id,
    };
    place.disks(fake).ok()
}

/// Shares a folder of volume 6 as `data`, and the whole volume as `E$`.
fn with_shares() -> Fake {
    Fake {
        links: vec![
            (r"E:\shared", r"\\?\Volume{6}\shared"),
            (r"E:\", r"\\?\Volume{6}\"),
        ],
        shares: vec![("data", r"E:\shared"), ("E$", r"E:\")],
        ..Fake::default()
    }
}

#[test]
fn local_repository_is_on_the_disks_that_its_path_leads_to() {
    let mut fake = Fake {
        // A mount point or a junction on another volume, and a mapped drive.
        links: vec![
            (r"C:\link\repo", r"\\?\Volume{3}\same"),
            (r"D:\repo", r"\\?\Volume{4}\same"),
        ],
        ..Fake::default()
    };
    assert_eq!(disks(&fake, r"C:\link\repo"), Some(vec![3]));
    assert_eq!(disks(&fake, r"D:\repo"), Some(vec![4]));
    assert_eq!(disks(&fake, r"\\?\Volume{5}\same"), Some(vec![5]));

    fake.images = vec![(3, r"\\?\Volume{8}\a.vhdx"), (8, r"\\?\Volume{9}\b.vhdx")];
    assert_eq!(disks(&fake, r"C:\link\repo"), Some(vec![3, 8, 9]));
}

/// The path may lead to another folder by now than when the repository was opened.
#[test]
fn local_folder_without_the_open_repository_is_unknown() {
    let fake = Fake::default();
    for folder in ["other", "none", "locked"] {
        let path = format!(r"\\?\Volume{{5}}\{folder}");
        assert_eq!(disks(&fake, &path), None, "{path}");
    }
}

/// Those are other file systems behind a path like that of a share. They have no shares, so that
/// this computer has none of the name says nothing.
#[test]
fn server_that_is_not_reached_by_smb_is_unknown() {
    let mut fake = with_shares();
    for server in [
        "host@SSL",
        "host@8080",
        "host@SSL@8443",
        "wsl.localhost",
        "WSL.LocalHost",
        "wsl.localhost.",
        "wsl$",
    ] {
        for share in ["data", "elsewhere"] {
            let path = format!(r"\\?\UNC\{server}\{share}\same");
            fake.links.push(("X:", path.leak()));
            assert_eq!(disks(&fake, "X:"), None, "{server}, {share}");
            fake.links.pop();
        }
    }
}

#[test]
fn share_of_this_computer_counts_unless_another_repository_is_there() {
    let mut fake = with_shares();
    let here = Some(vec![6]);
    let nowhere = Some(Vec::new());
    for (path, expected) in [
        (r"\\?\UNC\localhost\data\a\same", &here),
        (r"\\?\UNC\any.server\data\same", &here),
        (r"\\?\UNC\server\E$\shared\same", &here),
        // It cannot be examined.
        (r"\\?\UNC\server\data\locked", &here),
        (r"\\?\UNC\server\E$\locked", &here),
        (r"\\?\UNC\server\data\other", &nowhere),
        (r"\\?\UNC\server\data\none", &nowhere),
        (r"\\?\UNC\server\E$\other", &nowhere),
        // This computer has no such share.
        (r"\\?\UNC\server\elsewhere\same", &nowhere),
    ] {
        fake.links.push(("X:", path));
        assert_eq!(disks(&fake, "X:"), *expected, "{path}");
        fake.links.pop();
    }
}

#[test]
fn repository_can_be_the_shared_folder_itself() {
    let fake = Fake {
        links: vec![
            (r"X:\", r"\\?\UNC\server\repo"),
            (r"E:\same", r"\\?\Volume{6}\same"),
        ],
        shares: vec![("repo", r"E:\same")],
        ..Fake::default()
    };
    assert_eq!(disks(&fake, r"X:\"), Some(vec![6]));
}

/// The server follows such a link, and its client does not learn of it.
#[test]
fn link_below_a_shared_folder_is_followed() {
    let mut fake = with_shares();
    fake.links.extend([
        (r"X:\same", r"\\?\UNC\server\data\link\same"),
        (r"\\?\Volume{6}\shared\link\same", r"\\?\Volume{7}\same"),
    ]);
    fake.images = vec![(7, r"\\?\Volume{8}\a.vhdx")];
    assert_eq!(disks(&fake, r"X:\same"), Some(vec![7, 8]));
}

/// The share of this computer decides, whatever the server is.
#[test]
fn server_that_does_not_answer_is_judged_by_the_path_alone() {
    let fake = with_shares();
    for (path, expected) in [
        (r"\\gone\data\same", Some(vec![6])),
        (r"\\?\UNC\gone\data\same", Some(vec![6])),
        (r"\\gone\data\other", Some(Vec::new())),
        (r"\\gone\elsewhere\same", Some(Vec::new())),
        // A mapped drive, and forms whose share or folder is not certain.
        (r"X:\gone\same", None),
        (r"\\gone\data\..\E$\same", None),
        (r"\\gone\data\.\same", None),
        (r"\\gone\data/same", None),
        (r"\\gone\\data\same", None),
        (r"\\gone\data\\same", None),
        (r"\\gone", None),
        (r"\\gone\", None),
        (r"\\gone@SSL\data\same", None),
        (r"\\gone@SSL\elsewhere\same", None),
        (r"\\?\gone\same", None),
        (r"\\.\gone\same", None),
    ] {
        assert_eq!(disks(&fake, path), expected, "{path}");
    }
    // Only this error says that the server is not there.
    assert_eq!(disks(&fake, r"\\server\data\same"), None);
}

type Trouble = (&'static str, fn(&mut Fake));

const TROUBLES: [Trouble; 6] = [
    ("a path that leads nowhere", |it| it.links.clear()),
    ("silence about the shares", |it| it.hides_shares = true),
    ("a shared folder that cannot be opened", |it| {
        it.shares[0].1 = r"F:\";
    }),
    ("the same repository in a folder of no volume", |it| {
        it.links.push((r"\\?\Volume{6}\shared\same", r"\Device\"));
    }),
    ("a backing file on a server", |it| {
        it.images = vec![(6, r"\\server\share\a.vhdx")];
    }),
    ("a share that leads to itself", |it| {
        let share = r"\\?\UNC\server\data\same";
        it.links.push((r"\\?\Volume{6}\shared\same", share));
    }),
];

#[test]
fn repository_that_cannot_be_found_is_unknown() {
    for (what, spoil) in TROUBLES {
        let mut fake = with_shares();
        fake.links
            .insert(0, (r"X:\same", r"\\?\UNC\server\data\same"));
        assert_eq!(disks(&fake, r"X:\same"), Some(vec![6]), "{what}");
        spoil(&mut fake);
        assert_eq!(disks(&fake, r"X:\same"), None, "{what}");
    }
}

/// Has the repository in `root`, in which `link` leads to `target`.
fn with_link(root: &str, link: &str, target: &'static str) -> Fake {
    const NAMES: [(&str, &[&str]); 6] = [
        (
            "",
            &[
                "repo.cfg",
                "packs",
                "index",
                "manifests",
                "tombstones",
                "locks",
                "tmp",
            ],
        ),
        (r"\packs", &["ab", "cd", "readme"]),
        (r"\index", &["a.idx"]),
        (r"\manifests", &["a.man"]),
        (r"\tombstones", &["a.tomb"]),
        (r"\locks", &["readers"]),
    ];
    let mut fake = with_shares();
    let path = |below: &str| -> &'static str { format!("{root}{below}").leak() };
    for (folder, names) in NAMES {
        let mark = |name: &&'static str| match format!(r"{folder}\{name}") == link {
            true => &*format!("{name}>").leak(),
            false => *name,
        };
        let names = names.iter().map(mark).collect();
        fake.folders.push((path(folder), names));
    }
    fake.links.push((path(link), target));
    fake.images = vec![(7, r"\\?\Volume{8}\a.vhdx")];
    fake
}

/// What is behind such a link would be lost to the repository, so that disk may not be written either.
#[test]
fn every_place_that_may_not_be_lost_is_a_part_of_the_repository() {
    const ROOT: &str = r"\\?\Volume{5}\same";
    for link in [
        r"\repo.cfg",
        r"\packs",
        r"\packs\ab",
        r"\packs\cd",
        r"\index",
        r"\index\a.idx",
        r"\manifests",
        r"\manifests\a.man",
        r"\tombstones",
        r"\tombstones\a.tomb",
        r"\locks",
        r"\locks\readers",
    ] {
        for (target, expected) in [
            (r"\\?\Volume{7}\x", Some(vec![5, 7, 8])),
            (r"\\?\Volume{9}\x", Some(vec![5, 9])),
            (r"\\?\Volume{5}\x", Some(vec![5])),
            // A share of this computer, if it has something there.
            (r"\\?\UNC\server\data\x", Some(vec![5, 6])),
            (r"\\?\UNC\server\data\absent", Some(vec![5])),
            (r"\\?\UNC\server\elsewhere\x", Some(vec![5])),
            // It cannot be found out where these lead to.
            (r"\\?\UNC\server\data\gone", None),
            (r"\\?\UNC\wsl.localhost\data\x", None),
            (r"\Device\", None),
            ("gone", None),
            ("absent", None),
        ] {
            let fake = with_link(ROOT, link, target);
            assert_eq!(disks(&fake, ROOT), expected, "{link} to {target}");
        }
    }
    let fake = with_link(ROOT, r"\tmp", r"\\?\Volume{7}\x");
    assert_eq!(
        disks(&fake, ROOT),
        Some(vec![5]),
        "tmp holds only leftovers"
    );
}

#[test]
fn links_of_a_repository_on_a_server_are_followed_too() {
    const ELSEWHERE: &str = r"\\?\UNC\server\elsewhere\same";
    const HERE: &str = r"\\?\Volume{6}\shared\same";
    for link in [r"\packs", r"\packs\ab"] {
        let mut fake = with_link(ELSEWHERE, link, r"\\?\Volume{7}\x");
        fake.links.push((r"X:\", ELSEWHERE));
        assert_eq!(disks(&fake, r"X:\"), Some(vec![7, 8]), "{link}");

        // The server followed this one, and the repository is not on this computer.
        let itself = format!("{ELSEWHERE}{link}").leak();
        let mut fake = with_link(ELSEWHERE, link, itself);
        fake.links.push((r"X:\", ELSEWHERE));
        assert_eq!(disks(&fake, r"X:\"), Some(Vec::new()), "{link}");

        let mut fake = with_link(HERE, link, r"\\?\Volume{7}\x");
        fake.links.push((r"X:\", r"\\?\UNC\server\data\same"));
        assert_eq!(disks(&fake, r"X:\"), Some(vec![6, 7, 8]), "{link}");
    }
}
