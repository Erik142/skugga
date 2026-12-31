//! Which reads a backup makes for the content of partitions (parallel-source-reads FR-03 to
//! FR-05).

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
mod probe;
#[path = "support/stored_units.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_units;

use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use backup_content::{StoredStream, read_streams};
use images::{Image, SECTOR};
use ntfs_partition::{NtfsPartition, stamped};
use probe::{Event, Probe};
use skugga_engine::backup::{Backup, BackupOptions, Control};
use skugga_engine::progress::Progress;
use skugga_repo::cancel::CancelToken;
use skugga_repo::{CreateOptions, Repository};
use stored_units::{Expected, Kind};
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;
const MIB: usize = 1 << 20;
const CHUNKS_PER_REGION: usize = 1024;
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";

fn back_up(source: &Probe<'_>, chunk_size: usize, workers: usize) -> Vec<StoredStream> {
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
    let report = backup.run(NonZeroUsize::new(workers).unwrap()).unwrap();
    read_streams(&repository, &report.backup_id)
}

/// The requests for the content of the partition that starts here, sorted, with their positions in
/// it.
fn requests(source: &Probe<'_>, start: usize) -> Vec<Range<usize>> {
    let requests = source.requests().into_iter();
    let mut requests: Vec<_> = requests
        .map(|it| it.start - start..it.end - start)
        .collect();
    requests.sort_by_key(|request| request.start);
    requests
}

/// Checks the limits of requests, given by their position in the partition.
fn check_requests(requests: &[Range<usize>], chunk_size: usize, len: usize, case: &str) {
    let region = CHUNKS_PER_REGION * chunk_size;
    for request in requests {
        let case = format!("{case}: {request:?}");
        assert!(request.start.is_multiple_of(chunk_size), "{case}");
        let is_end = request.end.is_multiple_of(chunk_size) || request.end == len;
        assert!(is_end, "{case}");
        assert_eq!(request.start / region, (request.end - 1) / region, "{case}");
        assert!(request.len() <= chunk_size.max(MIB), "{case}");
    }
}

#[test]
fn four_requests_are_in_flight() {
    let image = Image::new(&[stamped(256 * CHUNK)]);
    let in_flight = AtomicUsize::new(0);
    let most = AtomicUsize::new(0);
    let all_met = Event::default();
    let is_late = AtomicBool::new(false);
    let source = Probe::new(image.bytes, |range| {
        if range.len() < CHUNK {
            return Ok(());
        }
        let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        most.fetch_max(now, Ordering::SeqCst);
        if now == 4 {
            all_met.set();
        }
        // Once one has waited in vain, the others need not.
        if !is_late.load(Ordering::SeqCst) && !all_met.wait() {
            is_late.store(true, Ordering::SeqCst);
        }
        // Time for a fifth one to show up.
        thread::sleep(Duration::from_millis(5));
        in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(())
    });

    back_up(&source, CHUNK, 1);

    assert!(!is_late.load(Ordering::SeqCst), "no 4 at the same time");
    assert_eq!(most.load(Ordering::SeqCst), 4);
}

#[test]
fn unused_chunks_are_never_read() {
    // More than one region. The system files are at the start.
    let chunks = CHUNKS_PER_REGION + 100;
    let volume = NtfsPartition {
        sector_size: SECTOR,
        cluster_size: 4096,
        clusters: chunks * CHUNK / 4096,
        tail: 0,
        flags: 0,
    };
    let system = (volume.metadata().end * 4096).div_ceil(CHUNK);
    // Used chunks between two unused ones.
    for run in [1, 40] {
        let case = format!("runs of {run}");
        let is_used = |chunk: usize| chunk < system || !chunk.is_multiple_of(run + 1);
        let bitmap = (0..chunks).flat_map(|chunk| [if is_used(chunk) { 0xFF } else { 0 }; 2]);
        let content = volume.build(bitmap.collect(), &[]);
        let expected = Expected::new(&content.bytes, 4096, &content.used, CHUNK);
        let image = Image::with_types(SECTOR, &[(BASIC_DATA, content.bytes)]);
        let start = image.partitions[0].start;
        let source = Probe::new(image.bytes, |_| Ok(()));

        let streams = back_up(&source, CHUNK, 4);

        expected.check(&streams[0], &case);
        let requests = requests(&source, start);
        check_requests(&requests, CHUNK, volume.len(), &case);
        let read = requests
            .iter()
            .flat_map(|it| (it.start..it.end).step_by(CHUNK));
        let used = (0..chunks).filter(|&chunk| expected.kinds[chunk] != Kind::Unused);
        let used = used.map(|chunk| chunk * CHUNK);
        assert!(read.eq(used), "{case}: each used chunk is read once");
        assert!(expected.kinds.contains(&Kind::Unused), "{case}");
        for chunk in expected.unused_chunks(CHUNK) {
            let chunk = start + chunk.start..start + chunk.end;
            let touches = |read: &Range<usize>| read.start < chunk.end && chunk.start < read.end;
            assert!(!source.reads().iter().any(touches), "{case}: {chunk:?}");
        }
    }
}

#[test]
fn requests_are_bounded() {
    for (chunk_size, chunks, longest) in [
        (CHUNK, CHUNKS_PER_REGION + 9, MIB),
        (256 << 10, 9, MIB),
        (MIB, 9, MIB),
        (4 * MIB, 9, 4 * MIB),
    ] {
        let case = format!("{} KiB", chunk_size >> 10);
        let len = (chunks - 1) * chunk_size + chunk_size / 2;
        let image = Image::new(&[stamped(len)]);
        let start = image.partitions[0].start;
        let source = Probe::new(image.bytes, |_| Ok(()));

        back_up(&source, chunk_size, 4);

        let requests = requests(&source, start);
        check_requests(&requests, chunk_size, len, &case);
        let mut end = 0;
        for request in &requests {
            assert_eq!(request.start, end, "{case}: gap or overlap");
            end = request.end;
        }
        assert_eq!(end, len, "{case}");
        let lens = requests.iter().map(ExactSizeIterator::len);
        assert_eq!(lens.max(), Some(longest), "{case}");
    }
}
