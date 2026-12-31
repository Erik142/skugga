//! Restores from packs that are damaged or cannot be read (restore-in-pack-order AC-06 to AC-08,
//! AC-18, AC-19).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "support/forged.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod forged;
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

use std::fs;
use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use forged::{FORGED, copy_pack, forge_chunk, forge_copy, store};
use images::{Image, noise};
use layout::{Layout, Placed, damage};
use restored_image::assert_same_image;
use skugga_engine::Error;
use skugga_format::blob::BlobType;
use skugga_format::header::ObjectId;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::ObjectName;
use stored_backup::{CHUNK, StoredBackup};
use watched::{Event, Restored, Watch};

fn restore(stored: &StoredBackup, watch: &Watch) -> Restored {
    let restored = watch.restore(stored.root.path(), stored.id, &CancelToken::default());
    restored.unwrap()
}

/// Restores while every read that touches the range fails.
fn unreadable(pack: ObjectId, range: Range<u64>) -> Watch {
    Watch::new(move |_, event| {
        if event.touches(pack, &range) {
            return Err(io::Error::other("bad sector"));
        }
        Ok(())
    })
}

/// Ten chunks in one pack, and so in one request.
fn one_request() -> (StoredBackup, Layout) {
    let stored = StoredBackup::of(Image::new(&[noise(1, 10 * CHUNK)]));
    let layout = Layout::of(&stored.repository, &stored.id);
    assert_eq!(layout.data.len(), 10);
    (stored, layout)
}

#[derive(Debug, Clone, Copy)]
enum Fault {
    Damaged,
    Unreadable,
    Deleted,
}

#[test]
fn damaged_chunk_with_an_intact_copy_is_restored() {
    for fault in [Fault::Damaged, Fault::Unreadable, Fault::Deleted] {
        let (stored, layout) = one_request();
        copy_pack(stored.root.path(), &stored.repository, layout.data[0].pack);
        // The copy may be the one that is tried first now.
        let layout = Layout::of(&stored.repository, &stored.id);
        let victim = &layout.data[5];
        let name = ObjectName::Pack(victim.pack);
        let mut watch = Watch::new(|_, _| Ok(()));
        match fault {
            Fault::Damaged => damage(stored.root.path(), victim),
            Fault::Unreadable => watch = unreadable(victim.pack, victim.record.range()),
            Fault::Deleted => fs::remove_file(stored.root.path().join(name.to_string())).unwrap(),
        }

        let restored = restore(&stored, &watch);

        restored.result.unwrap();
        assert_same_image(&restored.bytes, &stored.image, &format!("{fault:?}"));
        let is_try = |event: &Event| match fault {
            Fault::Deleted => *event == Event::Open(name),
            _ => event.touches(victim.pack, &victim.record.range()),
        };
        let events = watch.events();
        let prepare = events.iter().position(|event| *event == Event::Prepare);
        assert!(events[prepare.unwrap()..].iter().any(is_try), "{fault:?}");
    }
}

#[test]
fn damaged_chunk_stops_after_the_chunks_before_it() {
    let (stored, layout) = one_request();
    let path = stored.root.path();
    let path = path.join(ObjectName::Pack(layout.data[0].pack).to_string());
    let intact = fs::read(&path).unwrap();
    for victim in [0, 5, 9] {
        fs::write(&path, &intact).unwrap();
        damage(stored.root.path(), &layout.data[victim]);

        let watch = Watch::new(|_, _| Ok(()));
        let restored = restore(&stored, &watch);

        let case = format!("chunk {victim}");
        let expected = layout.image_of_first(&stored.image, victim);
        assert_same_image(&restored.bytes, &expected, &case);
        let cause = restored.cause();
        let name = ObjectName::Pack(layout.data[0].pack);
        assert!(
            matches!(cause, Error::Corrupt { object, .. } if object == name),
            "{case}: {cause:?}"
        );
        // One request, and one single read of the damaged chunk.
        assert_eq!(layout.data_reads(&watch.events()).len(), 2, "{case}");
    }
}

/// A backup that needs all but one record in the middle of a request, and that record.
fn with_dead_record() -> (StoredBackup, Layout, Placed) {
    let (first, layout) = one_request();
    let dead = layout.data[5].clone();
    let mut content = first.image[35 * images::SECTOR..][..10 * CHUNK].to_vec();
    let start = dead.place.start as usize - 35 * images::SECTOR;
    content[start..][..CHUNK].fill(0);
    let stored = StoredBackup::first_in((first.root, first.repository), Image::new(&[content]));
    let layout = Layout::of(&stored.repository, &stored.id);
    assert_eq!(layout.data.len(), 9);
    (stored, layout, dead)
}

#[test]
fn bad_gap_does_not_fail_a_restore() {
    let (stored, layout, dead) = with_dead_record();
    damage(stored.root.path(), &dead);
    // The reads that are expected: one request, and then one for each chunk if that fails.
    for (watch, reads) in [
        (Watch::new(|_, _| Ok(())), 1),
        (unreadable(dead.pack, dead.record.range()), 1 + 9),
    ] {
        let restored = restore(&stored, &watch);

        restored.result.unwrap();
        assert_same_image(&restored.bytes, &stored.image, &format!("{reads} reads"));
        assert_eq!(layout.data_reads(&watch.events()).len(), reads);
    }
}

#[test]
fn requests_go_on_after_a_failed_one() {
    let stored = StoredBackup::of(Image::new(&[noise(1, 128 * CHUNK)]));
    let layout = Layout::of(&stored.repository, &stored.id);
    let first = layout.data[0].clone();
    let has_failed = AtomicBool::new(false);
    let watch = Watch::new(move |_, event| {
        let is_first = event.touches(first.pack, &first.record.range());
        if is_first && !has_failed.swap(true, Ordering::SeqCst) {
            return Err(io::Error::other("fails once"));
        }
        Ok(())
    });

    let restored = restore(&stored, &watch);

    restored.result.unwrap();
    assert_same_image(&restored.bytes, &stored.image, "restored");
    let events = watch.events();
    let single = layout.data[0].record.len();
    let reads = layout.data_reads(&events);
    let (singles, requests): (Vec<_>, Vec<_>) = reads
        .into_iter()
        .partition(|(_, range)| range.end - range.start == single);
    assert_eq!(requests.len(), 3);
    let in_first = |it: &&Placed| it.record.end <= requests[0].1.end;
    assert_eq!(singles.len(), layout.data.iter().filter(in_first).count());
    let prepare = events.iter().position(|event| *event == Event::Prepare);
    let is_open = |event: &&Event| matches!(event, Event::Open(_));
    let opens = events[prepare.unwrap()..].iter().filter(is_open).count();
    // The map, the first request and the other two, and each chunk that is read alone.
    assert_eq!(opens, 1 + 2 + singles.len());
}

#[test]
fn repeated_chunk_of_another_length_is_not_written() {
    // The last chunk is shorter than the blob, which is that of the first one.
    let content = noise(1, CHUNK + 3 * images::SECTOR);
    let mut stored = StoredBackup::of(Image::new(std::slice::from_ref(&content)));
    let (root, repository) = (stored.root.path(), &stored.repository);
    let blob = store(repository, &stored.id, BlobType::Data, &content[..CHUNK]);
    forge_chunk(root, repository, &stored.id, (1, blob));
    // The checks in advance believe an index that says that the length is right.
    forge_copy(root, repository, blob, 3 * images::SECTOR as u32);
    stored.id = FORGED;
    let start = 35 * images::SECTOR;
    let watch = Watch::new(|_, _| Ok(()));

    let restored = restore(&stored, &watch);

    let mut expected = vec![0; stored.image.len()];
    expected[start..][..CHUNK].copy_from_slice(&content[..CHUNK]);
    assert_same_image(&restored.bytes, &expected, "restored");
    let cause = restored.cause();
    let manifest = ObjectName::Manifest(FORGED);
    assert!(
        matches!(cause, Error::Corrupt { object, .. } if object == manifest),
        "{cause:?}"
    );
}
