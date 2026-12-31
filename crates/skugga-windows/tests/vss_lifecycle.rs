//! The life of a real snapshot. It is one of a volume on a disk image of the harness, which refuses
//! every computer other than a hosted runner. Nothing here writes to a disk or volume.
#![cfg(windows)]

#[path = "../../skugga-repo/tests/common/ledger.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod ledger;
#[path = "../../skugga-repo/tests/common/vhdx.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod vhdx;

use std::fs::File;
use std::io::{self, Read};
use std::os::windows::io::AsRawHandle;
use std::ptr::{null, null_mut};
use std::thread;
use std::time::{Duration, Instant};

use skugga_windows::vss::{Call, HResult, Id, Session, Snapshot};
use vhdx::disks::{Disk, Kind};
use vhdx::{Harness, Vhdx};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    GET_LENGTH_INFORMATION, IOCTL_DISK_GET_LENGTH_INFO, IOCTL_DISK_GET_PARTITION_INFO_EX,
    PARTITION_INFORMATION_EX,
};

/// A snapshot that is still there after this time was not released.
const RELEASE_LIMIT: Duration = Duration::from_secs(60);

/// Large enough for what Windows keeps for a snapshot. Without that room, Windows could put it on
/// another volume, which is one of the runner's own.
fn attached(harness: &Harness) -> Vhdx<'_> {
    let vhdx = harness.create_large("snapshot").unwrap();
    vhdx.attach().unwrap();
    vhdx
}

fn formatted<'a>(vhdx: &'a Vhdx) -> Disk<'a> {
    let disk = Disk::of(vhdx).unwrap();
    disk.change(Kind::Format).unwrap();
    disk
}

/// The path of the volume, as VSS wants it.
fn volume_of(disk: &Disk) -> String {
    disk.root().unwrap().into_os_string().into_string().unwrap()
}

/// What the writers say is only printed: one of them can fail on a runner at any time.
fn print_writers(session: &mut Session, when: &str) {
    let writers = session.writers().unwrap();
    assert!(!writers.is_empty(), "no writers {when}");
    let failed: Vec<_> = writers.iter().filter(|it| it.failure.is_some()).collect();
    println!("{} writers {when}, failed: {failed:?}", writers.len());
}

/// Takes all steps up to the snapshot.
fn take_snapshot(volume: &str) -> (Session, Snapshot) {
    let started = Instant::now();
    let mut session = Session::open().unwrap();
    session.gather_metadata().unwrap();
    session.start_set().unwrap();
    let id = session.add_volume(volume).unwrap();
    session.prepare().unwrap();
    print_writers(&mut session, "before the snapshot");
    session.create_snapshots().unwrap();
    print_writers(&mut session, "after the snapshot");
    let snapshot = session.snapshot(id).unwrap();
    println!("{snapshot:?} after {:?}", started.elapsed());
    (session, snapshot)
}

/// A snapshot takes only reads into a buffer that is aligned to the sector.
#[repr(align(4096))]
#[derive(Debug, PartialEq, Eq)]
struct Sector([u8; 512]);

/// Opens the device anew, for reading only.
fn first_sector(device: &str) -> io::Result<Sector> {
    let mut sector = Sector([0; 512]);
    File::open(device)?.read_exact(&mut sector.0)?;
    Ok(sector)
}

/// Sends a control code that has no input and is answered with a `T`, a structure of Windows that
/// may have any content.
fn ask<T: Default>(device: &str, code: u32) -> T {
    let file = File::open(device).unwrap();
    let mut answer = T::default();
    let size = u32::try_from(size_of::<T>()).unwrap();
    let mut returned = 0;
    // SAFETY: the handle is open until the end of this function, and is not used asynchronously,
    // so the call has ended when it returns. There is no input. `answer` is writable for `size`
    // bytes, and `returned` is writable.
    let succeeded = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            code,
            null(),
            0,
            (&raw mut answer).cast(),
            size,
            &raw mut returned,
            null_mut(),
        )
    };
    let error = io::Error::last_os_error();
    assert!(succeeded != 0, "{device}, {code:#x}: {error}");
    assert_eq!(returned, size, "{device}, {code:#x}");
    answer
}

/// The backup asks these on the snapshot itself, about which Microsoft documents nothing.
fn ask_about_clusters(device: &str) {
    let file = File::open(device).unwrap();
    let volume = skugga_os::ntfs_volume(&file).unwrap();
    let is_dirty = skugga_os::is_volume_dirty(&file).unwrap();
    println!("{volume:?}, dirty: {is_dirty}");
    let piece = skugga_os::volume_bitmap(&file, 0, 4096).unwrap();
    assert_eq!(piece.first_cluster, 0);
    assert_eq!(piece.clusters_left, volume.cluster_count);
    assert_eq!(piece.bits[0] & 1, 1, "the boot sector is not used");
}

/// Waits until the device cannot be read any more, and returns why.
fn wait_until_gone(device: &str) -> io::Error {
    let started = Instant::now();
    loop {
        if let Err(error) = first_sector(device) {
            println!("gone {:?} after the release: {error}", started.elapsed());
            return error;
        }
        assert!(started.elapsed() < RELEASE_LIMIT, "{device} is still read");
        thread::sleep(Duration::from_millis(100));
    }
}

/// AC-21.
#[test]
fn snapshot_is_of_type_copy() {
    /// `VSS_CTX_BACKUP`: not persistent, for a backup in which the writers take part.
    const CONTEXT: i32 = 0;
    /// `VSS_BT_COPY`.
    const COPY: i32 = 5;

    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness);
    let disk = formatted(&vhdx);
    let (mut session, _) = take_snapshot(&volume_of(&disk));
    session.complete().unwrap();

    let expected = [
        Call::Open {
            context: CONTEXT,
            backup_type: COPY,
        },
        Call::GatherMetadata,
        Call::StartSet,
        Call::AddVolume,
        Call::Prepare,
        Call::GatherWriterStatus,
        Call::CreateSnapshots,
        Call::GatherWriterStatus,
        Call::Complete,
    ];
    assert_eq!(session.calls(), expected);
}

#[test]
fn snapshot_of_a_harness_volume_is_read_and_released() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness);
    let disk = formatted(&vhdx);
    let volume = volume_of(&disk);
    // Without the backslash it is the volume, and not its root folder.
    let running = volume.trim_end_matches('\\');
    let partition: PARTITION_INFORMATION_EX = ask(running, IOCTL_DISK_GET_PARTITION_INFO_EX);

    let (mut session, snapshot) = take_snapshot(&volume);

    let original = snapshot.original_volume.trim_end_matches('\\');
    assert!(original.eq_ignore_ascii_case(running), "{original}");
    let sector = first_sector(&snapshot.device).unwrap();
    assert_eq!(&sector.0[3..11], b"NTFS    ");
    assert_eq!(sector, first_sector(running).unwrap());
    let length: GET_LENGTH_INFORMATION = ask(&snapshot.device, IOCTL_DISK_GET_LENGTH_INFO);
    println!("{} bytes", length.Length);
    assert_eq!(length.Length, partition.PartitionLength);
    ask_about_clusters(&snapshot.device);
    let unknown = session.snapshot(Id { bytes: [0xA5; 16] });
    assert_eq!(unknown, Err(HResult::SNAPSHOT_NOT_FOUND));

    session.complete().unwrap();
    drop(session);
    wait_until_gone(&snapshot.device);
}
