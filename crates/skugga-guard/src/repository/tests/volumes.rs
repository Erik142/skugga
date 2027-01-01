//! The volumes that hold the repository, for an operation that reads them (vss-backup FR-06).

use super::*;

const MIB: u64 = 1 << 20;

/// The volume `\\?\Volume{7}` starts at 7 MiB of disk 7.
const fn volume(number: u32) -> VolumeExtent {
    VolumeExtent {
        disk: number,
        offset: number as u64 * MIB,
        len: MIB,
    }
}

impl Volumes for Fake {
    fn extents_of(&self, name: &VolumeName) -> io::Result<Vec<VolumeExtent>> {
        Ok(self.disks_of(name)?.into_iter().map(volume).collect())
    }
}

/// Those of the repository. `None` if they are unknown.
fn volumes(fake: &Fake, path: &str) -> Option<Vec<VolumeExtent>> {
    let place = RepositoryPlace {
        path: path.into(),
        id: ID,
        read_id,
    };
    place.volumes(fake).ok()
}

#[test]
fn every_way_leads_to_the_volume_of_the_repository() {
    let mut fake = with_shares();
    fake.links.extend([
        (r"C:\link", r"\\?\Volume{3}\same"),
        (r"X:\", r"\\?\UNC\server\data\same"),
        (r"Y:\", r"\\?\UNC\server\E$\shared\same"),
        (r"Z:\", r"\\?\UNC\server\elsewhere\same"),
    ]);
    for (path, expected) in [
        (r"\\?\Volume{5}\same", vec![volume(5)]),
        (r"C:\link", vec![volume(3)]),
        (r"X:\", vec![volume(6)]),
        (r"Y:\", vec![volume(6)]),
        // On another computer.
        (r"Z:\", Vec::new()),
    ] {
        assert_eq!(volumes(&fake, path), Some(expected), "{path}");
    }
}

#[test]
fn volumes_with_the_files_of_virtual_disks_count_too() {
    let fake = Fake {
        images: vec![(3, r"\\?\Volume{8}\a.vhdx"), (8, r"\\?\Volume{9}\b.vhdx")],
        ..Fake::default()
    };
    let found = volumes(&fake, r"\\?\Volume{3}\same");
    assert_eq!(found, Some([3, 8, 9].map(volume).to_vec()));
}

/// As many as [`LEVELS`] are followed, and one more is refused.
#[test]
fn disks_inside_each_other_are_followed_up_to_the_limit() {
    const FILES: [&str; LEVELS] = [
        r"\\?\Volume{1}\a",
        r"\\?\Volume{2}\a",
        r"\\?\Volume{3}\a",
        r"\\?\Volume{4}\a",
        r"\\?\Volume{5}\a",
        r"\\?\Volume{6}\a",
        r"\\?\Volume{7}\a",
        r"\\?\Volume{8}\a",
    ];
    let mut fake = Fake {
        images: (0..).zip(FILES).take(LEVELS - 1).collect(),
        ..Fake::default()
    };
    let found = volumes(&fake, r"\\?\Volume{0}\same").unwrap();
    assert_eq!(found.len(), LEVELS);
    fake.images = (0..).zip(FILES).collect();
    assert_eq!(volumes(&fake, r"\\?\Volume{0}\same"), None);
}

#[test]
fn volumes_of_a_repository_that_cannot_be_found_are_unknown() {
    for (what, spoil) in TROUBLES {
        let mut fake = with_shares();
        fake.links
            .insert(0, (r"X:\same", r"\\?\UNC\server\data\same"));
        assert_eq!(volumes(&fake, r"X:\same"), Some(vec![volume(6)]), "{what}");
        spoil(&mut fake);
        assert_eq!(volumes(&fake, r"X:\same"), None, "{what}");
    }
    for folder in ["other", "none", "locked"] {
        let path = format!(r"\\?\Volume{{5}}\{folder}");
        assert_eq!(volumes(&Fake::default(), &path), None, "{path}");
    }
}
