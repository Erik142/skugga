//! Which error a backup returns when reads of the source fail (parallel-source-reads FR-08 and
//! FR-09).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;
#[path = "support/probe.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod probe;

use std::io::{self, ErrorKind};
use std::num::NonZeroUsize;
use std::process;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use images::{Image, SECTOR};
use ntfs_partition::{NtfsPartition, stamped};
use probe::{Event, Probe};
use skugga_engine::Error;
use skugga_engine::backup::{Backup, BackupOptions, Control};
use skugga_engine::progress::Progress;
use skugga_repo::cancel::CancelToken;
use skugga_repo::{CreateOptions, Repository};
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;
/// Chunks in a full request.
const REQUEST: usize = 16;
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";

/// Ends the whole program after a minute. The source borrows from the test, which could not end
/// before a backup that hangs.
fn start_watchdog() -> Sender<()> {
    let (alive, is_done) = mpsc::channel();
    thread::spawn(move || {
        if is_done.recv_timeout(Duration::from_secs(60)) == Err(RecvTimeoutError::Timeout) {
            eprintln!("a backup in read_errors does not end");
            process::abort();
        }
    });
    alive
}

/// Runs a backup that fails with `Source`, and returns the offset and the kind of the error.
fn failed_read(source: &Probe<'_>, chunk_size: usize, workers: usize) -> (usize, ErrorKind) {
    let directory = TempDir::new().unwrap();
    let options = CreateOptions {
        chunk_size: chunk_size as u32,
        ..CreateOptions::default()
    };
    let repository = Repository::create(directory.path(), &options).unwrap();
    let backup = Backup {
        source,
        repository: &repository,
        options: &BackupOptions::default(),
        control: &Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        },
    };
    let watchdog = start_watchdog();
    let result = backup.run(NonZeroUsize::new(workers).unwrap());
    drop(watchdog);
    let list = repository.backups().unwrap();
    assert!(list.valid.is_empty() && list.damaged.is_empty());
    match result {
        Err(Error::Source { offset, source }) => (offset as usize, source.kind()),
        other => panic!("{other:?}"),
    }
}

fn fail(kind: ErrorKind) -> io::Result<()> {
    Err(kind.into())
}

fn fail_if(is_bad: bool, kind: ErrorKind) -> io::Result<()> {
    if is_bad { fail(kind) } else { Ok(()) }
}

#[test]
fn error_names_the_first_bad_chunk_of_a_request() {
    // Chunk size, chunks, the bad ones.
    let rows: [(usize, usize, &[usize]); 5] = [
        (CHUNK, 3 * REQUEST, &[REQUEST]),
        (CHUNK, 3 * REQUEST, &[REQUEST + 5]),
        (CHUNK, 3 * REQUEST, &[2 * REQUEST - 1]),
        (CHUNK, 3 * REQUEST, &[REQUEST + 5, REQUEST + 9]),
        (4 << 20, 3, &[1]),
    ];
    for (chunk_size, chunks, bad) in rows {
        let case = format!("{} KiB, chunks {bad:?}", chunk_size >> 10);
        let image = Image::new(&[stamped(chunks * chunk_size)]);
        let start = image.partitions[0].start;
        let sectors: Vec<_> = bad
            .iter()
            .map(|it| start + it * chunk_size + 1000)
            .collect();
        let source = Probe::new(image.bytes, |range| {
            let is_bad = sectors.iter().any(|sector| range.contains(sector));
            fail_if(is_bad, ErrorKind::TimedOut)
        });

        let error = failed_read(&source, chunk_size, 4);

        let expected = start + bad[0] * chunk_size;
        assert_eq!(error, (expected, ErrorKind::TimedOut), "{case}");
        let reads = source.reads();
        let tries = reads.iter().filter(|read| read.contains(&sectors[0]));
        let expected = if chunk_size == CHUNK { 2 } else { 1 };
        assert_eq!(tries.count(), expected, "{case}: reads of the bad sector");
    }
}

#[test]
fn earlier_bad_chunk_wins_over_a_faster_later_one() {
    let image = Image::new(&[stamped(4 * REQUEST * CHUNK)]);
    let chunk = |index: usize| image.partitions[0].start + index * CHUNK;
    let (early, late) = (chunk(3), chunk(2 * REQUEST + 7));
    let late_failed = Event::default();
    let source = Probe::new(image.bytes.clone(), |range| {
        if range.start == late && range.len() == CHUNK {
            late_failed.set();
        }
        if range.contains(&late) {
            return fail(ErrorKind::TimedOut);
        }
        if range.contains(&early) && range.len() >= CHUNK {
            // The other thread has to report the error, too.
            assert!(late_failed.wait(), "the later request waits");
            thread::sleep(Duration::from_millis(50));
            return fail(ErrorKind::PermissionDenied);
        }
        Ok(())
    });

    let error = failed_read(&source, CHUNK, 4);

    assert_eq!(error, (early, ErrorKind::PermissionDenied));
}

#[test]
fn bad_chunk_wins_over_later_bad_allocation_data() {
    const REGION: usize = 1024 * CHUNK;
    let volume = NtfsPartition {
        sector_size: SECTOR,
        cluster_size: 4096,
        clusters: (REGION + 4 * CHUNK) / 4096,
        tail: 0,
        flags: 0,
    };
    let content = volume.build(vec![0xFF; volume.clusters / 8], &[]);
    let image = Image::with_types(SECTOR, &[(BASIC_DATA, content.bytes)]);
    let start = image.partitions[0].start;
    let bitmap = start + volume.bitmap().start * 4096 + REGION / 4096 / 8;
    let bad = start + REGION - CHUNK;

    let run = |is_chunk_bad: bool, workers| {
        let bitmap_failed = Event::default();
        let source = Probe::new(image.bytes.clone(), |range| {
            let is_bitmap = range.start == bitmap;
            fail_if(is_bitmap, ErrorKind::TimedOut).inspect_err(|_| bitmap_failed.set())?;
            let is_bad = is_chunk_bad && range.contains(&bad);
            assert!(!is_bad || bitmap_failed.wait(), "the bitmap waits");
            fail_if(is_bad, ErrorKind::PermissionDenied)
        });
        failed_read(&source, CHUNK, workers)
    };
    // With one worker, there are far fewer buffers than requests in the first region.
    for workers in [1, 4] {
        let error = run(true, workers);
        assert_eq!(error, (bad, ErrorKind::PermissionDenied), "{workers}");
        let error = run(false, workers);
        assert_eq!(error, (bitmap, ErrorKind::TimedOut), "{workers}");
    }
}

#[test]
fn read_that_fails_only_once_still_fails_the_backup() {
    let image = Image::new(&[stamped(3 * REQUEST * CHUNK)]);
    let start = image.partitions[0].start + REQUEST * CHUNK;
    let has_failed = AtomicBool::new(false);
    let source = Probe::new(image.bytes, |range| {
        if range.start == start && !has_failed.swap(true, Ordering::SeqCst) {
            return fail(ErrorKind::TimedOut);
        }
        Ok(())
    });

    let error = failed_read(&source, CHUNK, 4);

    assert_eq!(error, (start, ErrorKind::TimedOut));
    let again = source.reads().into_iter().filter(|read| {
        read.len() == CHUNK && (start..start + REQUEST * CHUNK).contains(&read.start)
    });
    assert_eq!(again.count(), REQUEST, "read again one by one");
}

#[test]
fn error_is_that_of_the_chunk_and_not_of_the_request() {
    let image = Image::new(&[stamped(3 * REQUEST * CHUNK)]);
    let bad = image.partitions[0].start + (REQUEST + 5) * CHUNK;
    let source = Probe::new(image.bytes, |range| {
        let is_request = range.len() > CHUNK;
        fail_if(range.contains(&bad) && is_request, ErrorKind::TimedOut)?;
        fail_if(range.contains(&bad), ErrorKind::PermissionDenied)
    });

    let error = failed_read(&source, CHUNK, 4);

    assert_eq!(error, (bad, ErrorKind::PermissionDenied));
}

#[test]
fn no_later_request_starts_after_an_error() {
    let image = Image::new(&[stamped(64 * REQUEST * CHUNK)]);
    let start = image.partitions[0].start;
    let bad = start + (REQUEST - 1) * CHUNK;
    let source = Probe::new(image.bytes, |range| {
        let is_request = range.len() == REQUEST * CHUNK;
        if range.contains(&bad) {
            return fail(ErrorKind::TimedOut);
        }
        if is_request || range.len() == CHUNK {
            thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    });

    let error = failed_read(&source, CHUNK, 4);

    assert_eq!(error, (bad, ErrorKind::TimedOut));
    let reads = source.reads();
    let others = reads
        .iter()
        .filter(|read| read.len() == REQUEST * CHUNK && read.start > start);
    let others = others.count();
    assert!(others < 16, "{others} later requests");
}
