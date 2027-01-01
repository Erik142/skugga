//! What Windows tells about an open file.
#![cfg(windows)]

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::OwnedHandle;
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::Duration;

use skugga_os::{FileId, Volume};

const MIB: u64 = 1 << 20;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

fn identity(path: &Path) -> FileId {
    skugga_os::file_id(&File::open(path).unwrap()).unwrap()
}

fn links(path: &Path) -> u32 {
    skugga_os::link_count(&File::open(path).unwrap()).unwrap()
}

fn open_directory(path: &Path) -> File {
    OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .unwrap()
}

/// The same path through the administrative share of its drive.
fn over_smb(path: &Path) -> PathBuf {
    let mut components = path.components();
    let Some(Component::Prefix(drive)) = components.next() else {
        panic!("no drive in {}", path.display());
    };
    let drive = drive.as_os_str().to_str().unwrap().replace(':', "$");
    let root = PathBuf::from(format!(r"\\localhost\{drive}\"));
    root.join(components.as_path().strip_prefix(r"\").unwrap())
}

#[test]
fn hard_links_share_an_identity_and_a_copy_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name| dir.path().join(name);
    fs::write(path("file"), "content").unwrap();
    assert_eq!(links(&path("file")), 1);
    fs::hard_link(path("file"), path("link")).unwrap();
    fs::copy(path("file"), path("copy")).unwrap();

    assert_eq!(identity(&path("link")), identity(&path("file")));
    assert_ne!(identity(&path("copy")), identity(&path("file")));
    assert_eq!(links(&path("file")), 2);
    assert_eq!(links(&path("link")), 2);
    assert_eq!(links(&path("copy")), 1);
}

#[test]
fn a_refused_identity_is_unsupported() {
    let (reader, _writer) = io::pipe().unwrap();
    let pipe = File::from(OwnedHandle::from(reader));

    let error = skugga_os::file_id(&pipe).unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
}

#[test]
fn a_file_and_a_directory_here_are_on_local_ntfs() {
    let dir = tempfile::tempdir().unwrap();
    let file = File::create(dir.path().join("file")).unwrap();

    assert_eq!(skugga_os::volume(&file).unwrap(), Volume::LocalNtfs);
    let directory = open_directory(dir.path());
    assert_eq!(skugga_os::volume(&directory).unwrap(), Volume::LocalNtfs);
}

/// Needs an administrator, which the runner is.
#[test]
fn a_file_and_a_directory_on_a_share_are_remote() {
    let dir = tempfile::tempdir().unwrap();
    let share = over_smb(dir.path());
    let file = File::create(share.join("file")).unwrap();

    assert_eq!(skugga_os::volume(&file).unwrap(), Volume::Remote);
    let directory = open_directory(&share);
    assert_eq!(skugga_os::volume(&directory).unwrap(), Volume::Remote);
}

#[test]
fn a_final_path_starts_with_the_volume_or_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let volume = skugga_os::volume_path(dir.path().to_str().unwrap()).unwrap();
    let local = skugga_os::final_path(&open_directory(dir.path())).unwrap();
    assert!(local.starts_with(&format!(r"{volume}\")), "{local}");

    let share = skugga_os::final_path(&open_directory(&over_smb(dir.path()))).unwrap();
    assert!(share.starts_with(r"\\?\UNC\localhost\"), "{share}");
    let name = |path: &str| path.rsplit('\\').next().unwrap().to_owned();
    assert_eq!(name(&share), name(&local));
}

/// Needs an administrator, which the runner is.
#[test]
fn a_shared_folder_is_found_by_the_name_of_the_share() {
    let share = over_smb(&std::env::temp_dir());
    let share = skugga_os::final_path(&open_directory(&share)).unwrap();
    // `localhost`, then the letter of the drive with a dollar sign.
    let share = share.rsplit(r"UNC\").next().unwrap();
    let share = share.split('\\').nth(1).unwrap();
    let folder = share.replace('$', r":\");
    assert_eq!(skugga_os::shared_folder(share).unwrap(), Some(folder));
    let absent = skugga_os::shared_folder("no-such-share").unwrap();
    assert_eq!(absent, None);
}

#[test]
fn a_sparse_file_allocates_only_what_was_written() {
    let dir = tempfile::tempdir().unwrap();
    let mut file = File::create(dir.path().join("sparse")).unwrap();

    skugga_os::set_sparse(&file).unwrap();
    file.set_len(1024 * MIB).unwrap();
    file.write_all(&[1; 4096]).unwrap();
    file.sync_all().unwrap();

    assert_eq!(file.metadata().unwrap().len(), 1024 * MIB);
    let allocated = skugga_os::allocated_size(&file).unwrap();
    assert!((4096..MIB).contains(&allocated), "{allocated}");
}

#[test]
fn a_file_that_is_not_sparse_allocates_its_length() {
    let dir = tempfile::tempdir().unwrap();
    let mut file = File::create(dir.path().join("dense")).unwrap();

    file.write_all(&vec![1; 2 << 20]).unwrap();
    file.sync_all().unwrap();

    let allocated = skugga_os::allocated_size(&file).unwrap();
    assert!((2 * MIB..3 * MIB).contains(&allocated), "{allocated}");
}

#[test]
fn a_write_moves_the_change_time_even_if_the_modification_time_is_put_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    fs::write(&path, "before").unwrap();
    let state = || {
        let file = File::open(&path).unwrap();
        let modified = file.metadata().unwrap().modified().unwrap();
        (modified, skugga_os::change_time(&file).unwrap())
    };
    let (modified, changed) = state();
    assert_eq!(state(), (modified, changed));

    // The clock behind file times can tick as rarely as every 16 ms.
    thread::sleep(Duration::from_millis(100));
    let mut file = OpenOptions::new().write(true).open(&path).unwrap();
    file.write_all(b"after!").unwrap();
    file.set_modified(modified).unwrap();
    drop(file);

    let (modified_after, changed_after) = state();
    assert_eq!(modified_after, modified);
    assert!(changed_after > changed, "{changed_after} {changed}");
}

/// The volume of the temporary files, as Windows names it.
fn temporary_volume() -> String {
    let folder = std::env::temp_dir();
    skugga_os::volume_path(folder.to_str().unwrap()).unwrap()
}

#[test]
fn disks_and_volumes_are_found_without_opening_them() {
    let disks = skugga_os::disk::numbers().unwrap();
    let volumes = skugga_os::volume_names().unwrap();
    println!("disks {disks:?}, volumes {volumes:?}");

    let own = temporary_volume();
    assert!(volumes.contains(&own), "{own}");
    let file_system = skugga_os::file_system(&own).unwrap();
    assert_eq!(file_system.as_deref(), Some("NTFS"));

    let volume = OpenOptions::new().access_mode(0).open(&own).unwrap();
    let extents = skugga_os::volume_extents(&volume).unwrap();
    println!("{own}: {extents:?}");
    assert!(!extents.is_empty());
    for extent in &extents {
        assert!(disks.contains(&extent.disk), "{extent:?}");
        assert!(extent.offset > 0 && extent.len > 0, "{extent:?}");
    }
    let on_disks: Vec<_> = extents.iter().map(|extent| extent.disk).collect();
    assert_eq!(skugga_os::volume_disks(&volume).unwrap(), on_disks);
}

/// Needs an administrator, which the runner is. Opens the volume for reading only.
#[test]
fn a_running_volume_says_which_clusters_it_uses() {
    /// Of the bitmap, in bytes.
    const PIECE: usize = 4096;
    let volume = File::open(temporary_volume()).unwrap();
    let ntfs = skugga_os::ntfs_volume(&volume).unwrap();
    let length = skugga_os::volume_length(&volume).unwrap();
    let is_dirty = skugga_os::is_volume_dirty(&volume).unwrap();
    println!("{ntfs:?}, {length} bytes, dirty: {is_dirty}");
    assert!(ntfs.cluster_count * u64::from(ntfs.cluster_size) <= length);

    // More than one piece, so the first has to end where there is no more room.
    let second = PIECE as u64 * 8;
    assert!(ntfs.cluster_count > second);
    for first_cluster in [0, second] {
        let piece = skugga_os::volume_bitmap(&volume, first_cluster, PIECE).unwrap();
        assert_eq!(piece.first_cluster, first_cluster);
        assert_eq!(piece.clusters_left, ntfs.cluster_count - first_cluster);
        let bytes = piece.clusters_left.div_ceil(8).min(PIECE as u64);
        assert_eq!(piece.bits.len() as u64, bytes);
        // The boot sector is in the first cluster.
        assert!(first_cluster > 0 || piece.bits[0] & 1 == 1);
    }
    skugga_os::allow_reads_after_the_clusters(&volume).unwrap();
}

/// Needs an administrator, which the runner is.
#[test]
fn the_computer_has_a_name_and_an_administrator() {
    let name = skugga_os::computer_name().unwrap();
    // This is the older name, which has at most 15 characters. Its case is not fixed.
    let short = std::env::var("COMPUTERNAME").unwrap();
    println!("{name}, {short}");
    assert!(
        name.to_uppercase().starts_with(&short.to_uppercase()),
        "{name}, {short}"
    );
    assert!(skugga_os::is_administrator().unwrap());
}
