//! What a restore reads, and that it writes everything once (restore-in-pack-order AC-02, AC-03,
//! AC-05, AC-15, AC-17).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/layout.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod layout;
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
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;
#[path = "support/watched.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod watched;

use std::io;

use backup_run::{new_repository, new_repository_with, run};
use images::{Image, SECTOR, noise};
use layout::Layout;
use ntfs_partition::NtfsPartition;
use restored_image::assert_same_image;
use skugga_engine::Error;
use skugga_engine::source::MemorySource;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::ObjectName;
use stored_backup::{CHUNK, StoredBackup};
use watched::{Event, Watch};

const UNKNOWN: [u8; 16] = [7; 16];
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
/// Most of its chunks are unused.
const NTFS: NtfsPartition = NtfsPartition {
    sector_size: SECTOR,
    cluster_size: 4096,
    clusters: 1000,
    tail: 0,
    flags: 0,
};

/// The events of a restore that succeeds, from `Prepare` on.
fn events_of(stored: &StoredBackup) -> Vec<Event> {
    let watch = Watch::new(|_, _| Ok(()));
    let restored = watch.restore(stored.root.path(), stored.id, &CancelToken::default());
    let restored = restored.unwrap();
    restored.result.unwrap();
    assert_same_image(&restored.bytes, &stored.image, "restored");
    let mut events = watch.events();
    let prepare = events.iter().position(|event| *event == Event::Prepare);
    events.split_off(prepare.unwrap())
}

#[test]
fn fresh_backup_needs_few_requests() {
    let stored = StoredBackup::of(Image::new(&[noise(1, 128 * CHUNK)]));
    let layout = Layout::of(&stored.repository, &stored.id);
    let pack = layout.data[0].pack;
    assert!(layout.data.iter().all(|it| it.pack == pack));

    let events = events_of(&stored);

    let maps = events.iter().filter(|it| layout.is_map_read(it)).count();
    assert_eq!(maps, 1);
    let reads = layout.data_reads(&events).len();
    assert!((1..=3).contains(&reads), "{reads} requests");
    let is_open = |event: &&Event| matches!(event, Event::Open(_));
    // One for the map and one for the data.
    assert_eq!(events.iter().filter(is_open).count(), 2);
}

/// Three runs, each of which changes every third chunk of 20 partitions with 5 chunks each.
fn third_run() -> StoredBackup {
    let mut repository = new_repository_with(CHUNK, 4 * CHUNK as u32);
    let mut partitions: Vec<_> = (0..20).map(|seed| noise(seed, 5 * CHUNK)).collect();
    for run in 0..2 {
        let stored = StoredBackup::first_in(repository, Image::new(&partitions));
        repository = (stored.root, stored.repository);
        let chunks = partitions.iter_mut().flat_map(|it| it.chunks_mut(CHUNK));
        for (number, chunk) in (0..).zip(chunks).skip(run).step_by(3) {
            chunk.copy_from_slice(&noise(1000 * (run as u64 + 1) + number, CHUNK));
        }
    }
    StoredBackup::first_in(repository, Image::new(&partitions))
}

#[test]
fn window_is_read_in_pack_order() {
    let stored = third_run();
    let layout = Layout::of(&stored.repository, &stored.id);
    let first_window = layout.data.iter().filter(|it| it.window == 0).count();
    assert_eq!((layout.maps.len(), first_window), (20, 16 * 5));

    let events = events_of(&stored);

    let second = events
        .iter()
        .enumerate()
        .filter(|it| layout.is_map_read(it.1));
    let second = second.map(|it| it.0).nth(16).unwrap();
    let windows = events.split_at(second);
    // The first window was written before anything of the second one was read.
    let is_write = |event: &&Event| matches!(event, Event::Write(_));
    assert_eq!(windows.0.iter().filter(is_write).count(), first_window);
    for events in [windows.0, windows.1] {
        let reads = layout.data_reads(events);
        let packs: Vec<_> = reads.iter().map(|it| it.0).collect();
        assert!(packs.is_sorted(), "{packs:?}");
        assert!(packs.first() < packs.last());
        let mut pairs = reads.iter().zip(&reads[1..]);
        let is_in_order = pairs.all(|(one, next)| one.0 != next.0 || one.1.end <= next.1.start);
        assert!(is_in_order, "{reads:?}");
    }
}

#[test]
fn repeated_chunk_is_read_once_in_a_window() {
    let repeated = noise(100, CHUNK);
    let other = |seed| noise(seed, CHUNK);
    let mut partitions = vec![
        [&repeated[..], &other(1), &repeated, &repeated].concat(),
        [&other(2)[..], &repeated, &repeated].concat(),
    ];
    partitions.extend((3..17).map(other));
    partitions.push(repeated.clone());
    let image = Image::new(&partitions);
    let stored = StoredBackup::of(image);
    let layout = Layout::of(&stored.repository, &stored.id);
    let is_repeated = |it: &&layout::Placed| stored.image[it.place.bytes()] == repeated;
    let places: Vec<_> = layout.data.iter().filter(is_repeated).collect();
    let windows: Vec<_> = places.iter().map(|it| it.window).collect();
    assert_eq!(windows, [0, 0, 0, 0, 0, 1]);

    let events = events_of(&stored);

    let (pack, record) = (places[0].pack, places[0].record.range());
    let reads = events.iter().filter(|event| event.touches(pack, &record));
    assert_eq!(reads.count(), 2);
    // One place right after the other, in disk order.
    let writes: Vec<_> = places[..5]
        .iter()
        .map(|it| Event::Write(it.place.range()))
        .collect();
    // The other thread can read between them.
    let events: Vec<_> = events
        .into_iter()
        .filter(|it| !it.is_of_storage())
        .collect();
    assert!(events.windows(5).any(|events| events == writes));
}

/// 34 partitions, and so three windows. Each window has chunks of all kinds.
fn all_kinds() -> Image {
    let ntfs = |seed: u8| NTFS.build(vec![seed], &[]).bytes;
    let with_zeros = |seed| [noise(seed, CHUNK), vec![0; 2 * CHUNK], noise(5, CHUNK)].concat();
    let partitions = (0..33_u8).map(|number| match number {
        1 | 17 | 32 => (BASIC_DATA, ntfs(number)),
        _ => (UNKNOWN, with_zeros(u64::from(number) + 10)),
    });
    let mut partitions: Vec<_> = partitions.collect();
    partitions.push((UNKNOWN, with_zeros(9)));
    Image::with_types(SECTOR, &partitions)
}

#[test]
fn every_place_is_written_exactly_once() {
    let (root, repository) = new_repository(CHUNK);
    let backup = run(&MemorySource::new(all_kinds().bytes), &repository).unwrap();
    let layout = Layout::of(&repository, &backup.backup_id);
    for window in 0..3 {
        assert!(layout.data.iter().any(|it| it.window == window));
        for chunks in [&layout.zeros, &layout.unused] {
            assert!(chunks.iter().any(|it| it.0 == window), "{window}");
        }
    }
    let watch = Watch::new(|_, _| Ok(()));

    let restored = watch.restore(root.path(), backup.backup_id, &CancelToken::default());

    let restored = restored.unwrap();
    restored.result.unwrap();
    let mut events = watch.events();
    events.retain(|event| !event.is_of_storage());
    let mut expected = vec![Event::Prepare];
    for window in 0..3 {
        let zeros = layout.zeros.iter().filter(|it| it.0 == window);
        expected.extend(zeros.map(|it| Event::Zeros(it.1.range())));
        let data = layout.data.iter().filter(|it| it.window == window);
        expected.extend(data.map(|it| Event::Write(it.place.range())));
    }
    let len = restored.bytes.len() as u64;
    let sector = SECTOR as u64;
    expected.extend([
        Event::Flush,
        Event::Write(len - 33 * sector..len),
        Event::Flush,
        Event::Write(0..34 * sector),
        Event::Flush,
    ]);
    assert!(events == expected, "{events:?}\n{expected:?}");
}

#[test]
fn no_data_is_read_before_the_target_is_prepared() {
    let stored = StoredBackup::of(Image::new(&[noise(1, 8 * CHUNK)]));
    let layout = Layout::of(&stored.repository, &stored.id);
    let watch = Watch::new(|_, event| match event {
        Event::Prepare => Err(io::Error::other("refused")),
        _ => Ok(()),
    });

    let restored = watch.restore(stored.root.path(), stored.id, &CancelToken::default());

    let restored = restored.unwrap();
    assert!(matches!(restored.result, Err(Error::Target { .. })));
    assert!(restored.bytes.is_empty());
    let events = watch.events();
    assert_eq!(layout.data_reads(&events), []);
    assert_eq!(events.last(), Some(&Event::Prepare));
    let pack = ObjectName::Pack(layout.data[0].pack);
    // The check of the region map did open it.
    assert!(events.contains(&Event::Open(pack)));
}
