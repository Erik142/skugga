//! The order and the end of the threads of a restore (restore-in-pack-order AC-09 to AC-12,
//! AC-16, C-06, C-10).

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
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use backup_run::new_repository_with;
use images::{Image, SECTOR, noise};
use layout::{Layout, damage};
use restored_image::assert_same_image;
use skugga_engine::Error;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::ObjectName;
use stored_backup::{CHUNK, StoredBackup};
use watched::{Event, Watch};

/// 40 chunks in packs of 8, and so 5 requests.
fn five_requests() -> (StoredBackup, Layout) {
    let repository = new_repository_with(CHUNK, 8 * CHUNK as u32);
    let stored = StoredBackup::first_in(repository, Image::new(&[noise(1, 40 * CHUNK)]));
    let layout = Layout::of(&stored.repository, &stored.id);
    let mut packs: Vec<_> = layout.data.iter().map(|it| it.pack).collect();
    packs.dedup();
    assert_eq!(packs.len(), 5);
    (stored, layout)
}

/// Sleeps for up to 3 ms, differently for each run and each event.
fn delay(run: u64, number: usize) {
    let random = noise(run << 16 | number as u64, 8)[0];
    thread::sleep(Duration::from_micros(u64::from(random) * 12));
}

/// The writes of a partition table, which are at both ends of the disk.
fn is_table(event: &Event, len: usize) -> bool {
    matches!(event, Event::Write(range) if range.start == 0 || range.end == len as u64)
}

#[test]
fn target_operations_do_not_depend_on_timing() {
    let (stored, layout) = five_requests();
    let data = layout.data.iter().map(|it| Event::Write(it.place.range()));
    let restore = |run| {
        let watch = Watch::new(move |number, event| {
            let _ = event.is_of_storage().then(|| delay(run, number));
            Ok(())
        });
        let restored = watch.restore(stored.root.path(), stored.id, &CancelToken::default());
        let mut events = watch.events();
        events.retain(|event| !event.is_of_storage());
        (restored.unwrap(), events)
    };
    for run in 0..10 {
        let (restored, events) = restore(run);
        restored.result.unwrap();
        assert_same_image(&restored.bytes, &stored.image, "restored");
        assert!(data.clone().eq(events[1..41].iter().cloned()), "run {run}");
        assert_eq!(events.len(), 1 + 40 + 5, "run {run}");
    }

    for victim in [12, 30] {
        damage(stored.root.path(), &layout.data[victim]);
    }
    for run in 10..20 {
        let (restored, events) = restore(run);
        assert!(data.clone().take(12).eq(events[1..].iter().cloned()));
        let cause = restored.cause();
        let name = ObjectName::Pack(layout.data[12].pack);
        assert!(
            matches!(cause, Error::Corrupt { object, .. } if object == name),
            "run {run}: {cause:?}"
        );
    }
}

/// What goes wrong at an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    TargetFails,
    /// All calls from then on.
    StorageFails,
    Cancel,
}

impl Fault {
    /// Whether it counts this event. The order of the events of one side does not depend on
    /// which thread is faster.
    const fn counts(self, event: &Event) -> bool {
        match self {
            Self::TargetFails => !event.is_of_storage(),
            Self::StorageFails => event.is_of_storage(),
            Self::Cancel => true,
        }
    }
}

/// A watch with a fault at an event, of those that the fault counts, and whether it happened.
fn with_fault(fault: Fault, at: usize, cancel: &CancelToken) -> (Watch, Arc<AtomicBool>) {
    let has_happened = Arc::new(AtomicBool::new(false));
    let (cancel, happens) = (cancel.clone(), Arc::clone(&has_happened));
    let counted = AtomicUsize::new(0);
    let watch = Watch::new(move |_, event| {
        let number = fault
            .counts(event)
            .then(|| counted.fetch_add(1, Ordering::SeqCst));
        let is_due = number.is_some_and(|number| match fault {
            Fault::StorageFails => number >= at,
            Fault::TargetFails | Fault::Cancel => number == at,
        });
        if !is_due {
            return Ok(());
        }
        happens.store(true, Ordering::SeqCst);
        if fault == Fault::Cancel {
            cancel.cancel();
            return Ok(());
        }
        Err(io::Error::other("injected fault"))
    });
    (watch, has_happened)
}

#[test]
fn failed_restore_leaves_no_thread_behind() {
    let (stored, _) = five_requests();
    let root = stored.root.path();
    let len = stored.image.len();
    let watch = Watch::new(|_, _| Ok(()));
    let restored = watch.restore(root, stored.id, &CancelToken::default());
    restored.unwrap().result.unwrap();
    let events = watch.events();
    let before_tables = events.iter().take_while(|event| !is_table(event, len));
    let before_tables: Vec<_> = before_tables.collect();

    let faults = [Fault::TargetFails, Fault::StorageFails, Fault::Cancel].into_iter();
    let cases = faults.flat_map(|fault| {
        let count = before_tables.iter().filter(|event| fault.counts(event));
        (0..count.count()).map(move |at| (fault, at))
    });
    let mut watches = Vec::new();
    for (fault, at) in cases {
        let case = format!("{fault:?} at {at}");
        let cancel = CancelToken::default();
        let (watch, has_happened) = with_fault(fault, at, &cancel);

        let restored = watch.restore(root, stored.id, &cancel).unwrap();

        let events = watch.events();
        assert!(has_happened.load(Ordering::SeqCst), "{case}: no fault");
        assert!(!events.iter().any(|event| is_table(event, len)), "{case}");
        let is_incomplete = matches!(restored.result, Err(Error::IncompleteTarget { .. }));
        assert!(restored.result.is_err(), "{case}");
        assert_eq!(is_incomplete, !restored.bytes.is_empty(), "{case}");
        watches.push((watch, events.len(), case));
    }
    for (watch, events, case) in watches {
        assert_eq!(watch.events().len(), events, "{case}: goes on later");
    }
}

#[test]
fn cancel_stops_writing_at_once() {
    let (stored, layout) = five_requests();
    for (chunk, placed) in layout.data.iter().enumerate() {
        let cancel = CancelToken::default();
        let (token, last) = (cancel.clone(), Event::Write(placed.place.range()));
        let watch = Watch::new(move |_, event| {
            // Not everything is read before the first chunk is written, and the write that
            // cancels takes so long that several requests could follow.
            let is_last = *event == last;
            let _ = is_last.then(|| token.cancel());
            let time = u64::from(event.is_of_storage()) * 4 + u64::from(is_last) * 20;
            thread::sleep(Duration::from_millis(time));
            Ok(())
        });

        let restored = watch.restore(stored.root.path(), stored.id, &cancel);

        let cause = restored.unwrap().cause();
        assert!(matches!(cause, Error::Cancelled), "{chunk}: {cause:?}");
        let events = watch.events();
        let is_write = |event: &Event| matches!(event, Event::Write(_));
        let last = events.iter().rposition(is_write).unwrap();
        let writes = events.iter().filter(|event| is_write(event)).count();
        assert_eq!(writes, chunk + 1, "goes on writing");
        let after = &events[last + 1..];
        assert!(after.iter().all(Event::is_of_storage), "{chunk}: {after:?}");
        assert!(layout.data_reads(after).len() <= 1, "{chunk}: {after:?}");
    }
}

#[test]
fn tables_wait_for_the_slowest_chunk() {
    let (stored, layout) = five_requests();
    let slowest = layout.data[39].clone();
    let watch = Watch::new(move |_, event| {
        if event.touches(slowest.pack, &slowest.record.range()) {
            thread::sleep(Duration::from_millis(500));
        }
        Ok(())
    });

    let restored = watch.restore(stored.root.path(), stored.id, &CancelToken::default());

    let restored = restored.unwrap();
    restored.result.unwrap();
    assert_same_image(&restored.bytes, &stored.image, "restored");
    let events = watch.events();
    let (before, end) = events.split_at(events.len() - 5);
    let len = stored.image.len() as u64;
    let sector = SECTOR as u64;
    let expected = [
        Event::Flush,
        Event::Write(len - 33 * sector..len),
        Event::Flush,
        Event::Write(0..34 * sector),
        Event::Flush,
    ];
    assert_eq!(end, expected);
    let is_write = |event: &&Event| matches!(event, Event::Write(_));
    assert_eq!(before.iter().filter(is_write).count(), 40);
}

#[test]
fn thread_that_dies_never_completes_a_restore() {
    let (stored, layout) = five_requests();
    let layout = Arc::new(layout);
    for read in 0..5 {
        let (watched, reads) = (Arc::clone(&layout), AtomicUsize::new(0));
        let watch = Watch::new(move |_, event| {
            let is_due =
                watched.is_data_read(event) && reads.fetch_add(1, Ordering::SeqCst) == read;
            assert!(!is_due, "injected panic");
            Ok(())
        });

        let restored = watch.restore(stored.root.path(), stored.id, &CancelToken::default());

        assert!(restored.is_err(), "read {read}");
        let events = watch.events();
        assert_eq!(layout.data_reads(&events).len(), read + 1);
        let len = stored.image.len();
        assert!(!events.iter().any(|event| is_table(event, len)), "{read}");
    }
}

/// Large chunks take much longer to decode than small ones that are read after them.
#[test]
fn order_does_not_depend_on_how_long_decoding_takes() {
    const LARGE: usize = 4 << 20;
    // Each chunk has its own pack, and the ids of the packs mix large and small ones.
    let repository = new_repository_with(LARGE, 0);
    let len = |number| if number % 2 == 0 { LARGE } else { SECTOR };
    let partitions: Vec<_> = (0..16).map(|number| noise(number, len(number))).collect();
    let stored = StoredBackup::first_in(repository, Image::new(&partitions));
    let layout = Layout::of(&stored.repository, &stored.id);
    let watch = Watch::new(|_, _| Ok(()));

    let restored = watch.restore(stored.root.path(), stored.id, &CancelToken::default());

    restored.unwrap().result.unwrap();
    let mut events = watch.events();
    events.retain(|event| !event.is_of_storage());
    let data = layout.data.iter().map(|it| Event::Write(it.place.range()));
    assert_eq!(events[1..17], data.collect::<Vec<_>>());
}

#[test]
fn cancel_stops_writing_zero_chunks_at_once() {
    let content = [vec![0; 5 * CHUNK], noise(1, CHUNK)].concat();
    let stored = StoredBackup::of(Image::new(&[content]));
    let layout = Layout::of(&stored.repository, &stored.id);
    assert_eq!(layout.zeros.len(), 5);
    for (_, place) in &layout.zeros {
        let cancel = CancelToken::default();
        let (token, last) = (cancel.clone(), Event::Zeros(place.range()));
        let watch = Watch::new(move |_, event| {
            let _ = (*event == last).then(|| token.cancel());
            Ok(())
        });

        let restored = watch.restore(stored.root.path(), stored.id, &cancel);

        let cause = restored.unwrap().cause();
        assert!(matches!(cause, Error::Cancelled), "{cause:?}");
        assert_eq!(watch.events().last(), Some(&Event::Zeros(place.range())));
    }
}
