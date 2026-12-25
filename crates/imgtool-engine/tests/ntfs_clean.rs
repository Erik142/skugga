//! A volume that was not closed cleanly is used completely (disk-layout FR-11, BR-03).

#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "support/ntfs_image.rs"]
mod ntfs_image;
#[path = "support/ntfs_log.rs"]
mod ntfs_log;
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;

use std::io;

use imgtool_engine::Error;
use imgtool_engine::probe::Allocation;
use imgtool_engine::source::{BlockSource, MemorySource};
use imgtool_format::gpt::SectorSize;
use ntfs_builder::Boot;
use ntfs_image::{Damaged, START, bit, marked, partition, small_image, write_volume};
use ntfs_log::{AREA, CLIENTS, RestartPage};
use ntfs_volume::Volume;

const LEN: usize = 100 * 4096 + 512;
/// Records of `small_image`. The second attribute of each is at 128.
const LOG_RECORD: usize = 4 * 4096 + 2 * 1024;
const VOLUME_RECORD: usize = 4 * 4096 + 3 * 1024;
/// The runs of `$LogFile` in `small_image`, in bytes: offset in the partition and length.
const LOG_RUNS: [(usize, usize); 2] = [(10 * 4096, 30 * 4096), (60 * 4096, 20 * 4096)];
const LOG_LEN: usize = 50 * 4096;

const UNCLEAN: &str = "not closed cleanly";
const DIRTY: &str = "not closed cleanly: it is marked as dirty";
const CHKDSK: &str = "not closed cleanly: chkdsk is marked as underway";
const NO_PAGES: &str = "not closed cleanly: $LogFile is not empty and has no two valid restart";
const VERSION: &str = "not closed cleanly: $LogFile has another version";
const OPEN: &str = "not closed cleanly: $LogFile is still open";

/// The small volume with this content of `$LogFile` and other changes.
fn volume(log: &[u8], changes: &[(usize, &[u8])]) -> Vec<u8> {
    let mut image = small_image(800, LEN);
    let (first, second) = log.split_at(LOG_RUNS[0].1);
    for ((at, len), part) in LOG_RUNS.into_iter().zip([first, second]) {
        image[START + at..][..len].copy_from_slice(part);
    }
    for (at, bytes) in changes {
        image[START + at..][..bytes.len()].copy_from_slice(bytes);
    }
    image
}

/// A log with these restart pages, followed by something that is not empty.
fn log(first: &RestartPage, second: &RestartPage) -> Vec<u8> {
    let mut log = [first.build(), second.build()].concat();
    log.resize(LOG_LEN, 0x5A);
    log
}

/// With an empty `expected` the clusters of `$Bitmap`, otherwise all with this reason.
fn assert_result(image: Vec<u8>, expected: &str, what: &str) {
    let source = MemorySource::new(image);
    match Allocation::read(&source, partition(LEN), SectorSize::B512).unwrap() {
        Allocation::Used(used) => {
            assert_eq!(expected, "", "{what}");
            let used = used.within(&source, 0..LEN as u64).unwrap();
            let found: Vec<_> = (0..used.len() * 8).filter(|&at| bit(&used, at)).collect();
            assert_eq!(found, [0, 4, 7, 100], "{what}");
        }
        Allocation::AllUsed { reason } => assert!(
            !expected.is_empty() && reason.contains(expected),
            "{what}: {reason}"
        ),
    }
}

fn older(page: RestartPage) -> RestartPage {
    RestartPage { lsn: 999, ..page }
}

fn version(major: u16, minor: u16) -> RestartPage {
    RestartPage {
        version: (major, minor),
        ..RestartPage::CLEAN
    }
}

#[test]
fn unclean_ntfs_volume_means_all_used() {
    let clean = RestartPage::CLEAN;
    let open = RestartPage {
        marked_clean: false,
        ..clean.clone()
    };
    let without_client = RestartPage {
        in_use: false,
        ..open.clone()
    };
    let checked = RestartPage {
        signature: *b"CHKD",
        ..clean.clone()
    };
    let old_clean = older(clean.clone());
    let old_open = older(open.clone());

    // The first and the second restart page.
    let rows = [
        ("newer first, clean", &clean, &old_open, ""),
        ("newer second, clean", &old_open, &clean, ""),
        ("newer first, no client", &without_client, &old_open, ""),
        ("newer second, no client", &old_open, &without_client, ""),
        ("newer first, open", &open, &old_clean, OPEN),
        ("newer second, open", &old_clean, &open, OPEN),
        ("equal, first clean", &clean, &open, OPEN),
        ("equal, first open", &open, &clean, OPEN),
        ("fast startup, first", &version(2, 0), &old_clean, VERSION),
        ("fast startup, second", &old_clean, &version(2, 0), VERSION),
        ("version 1.0", &version(1, 0), &old_clean, VERSION),
        ("version 1.2", &version(1, 2), &old_clean, VERSION),
        ("version 2.1", &version(2, 1), &old_clean, VERSION),
        ("chkdsk, both", &checked, &checked, NO_PAGES),
        ("chkdsk, first", &checked, &old_clean, NO_PAGES),
        ("chkdsk, second", &clean, &older(checked.clone()), NO_PAGES),
    ];
    for (what, first, second, expected) in rows {
        let log = log(first, second);
        assert_result(volume(&log, &[]), expected, what);
        assert_result(volume(&log, &[(VOLUME_RECORD + 162, &[1])]), DIRTY, what);
    }
}

#[test]
fn restart_pages_with_the_same_number_must_both_be_clean() {
    let clean = RestartPage::CLEAN;
    let without_client = RestartPage {
        in_use: false,
        ..clean.clone()
    };
    for (what, second, expected) in [
        ("both clean", &without_client, ""),
        ("second other version", &version(2, 0), VERSION),
    ] {
        let log = log(&clean, second);
        assert_result(volume(&log, &[]), expected, what);
    }
}

#[test]
fn damaged_restart_page_beside_a_clean_one_means_all_used() {
    let clean = log(&RestartPage::CLEAN, &older(RestartPage::CLEAN));
    assert_result(volume(&clean, &[]), "", "undamaged");
    // The ends of 512 bytes, the check value, and the signature.
    for at in [510, 511, 2558, 4095, 30, 0] {
        for page in [0, 4096] {
            let mut log = clean.clone();
            log[page + at] ^= 1;
            let what = format!("byte {at} of the page at {page}");
            assert_result(volume(&log, &[]), NO_PAGES, &what);
        }
    }
}

#[test]
fn log_is_empty_only_if_every_byte_is_0xff() {
    let empty = vec![0xFF; LOG_LEN];
    assert_result(volume(&empty, &[]), "", "empty");
    let flags = VOLUME_RECORD + 162;
    assert_result(volume(&empty, &[(flags, &[1])]), DIRTY, "dirty");
    assert_result(volume(&empty, &[(flags, &[3])]), DIRTY, "dirty and more");
    assert_result(
        volume(&empty, &[(flags, &[0, 0x40])]),
        CHKDSK,
        "chkdsk underway",
    );
    assert_result(volume(&empty, &[(flags, &[1, 0x40])]), DIRTY, "both");
    // Other flags say nothing about it.
    assert_result(volume(&empty, &[(flags, &[2, 0x80])]), "", "other flags");

    for at in [0, 4, 4096, 65_535, 65_536, 30 * 4096, LOG_LEN - 1] {
        let mut log = empty.clone();
        log[at] = 0xFE;
        assert_result(volume(&log, &[]), NO_PAGES, &format!("byte {at}"));
    }
    assert_result(volume(&vec![0; LOG_LEN], &[]), NO_PAGES, "zeros");
}

/// Each change is made before the page is protected, so that only this field is wrong.
#[test]
fn places_outside_a_restart_page_mean_all_used() {
    let rows: [(usize, u16, &str); 18] = [
        // Page size, by its lower half.
        (16, 512, NO_PAGES),
        (16, 8192, NO_PAGES),
        (16, 4095, NO_PAGES),
        (16, 0, NO_PAGES),
        // Restart area at and behind the end of the page.
        (24, 4096, NO_PAGES),
        (24, 0xFFF8, NO_PAGES),
        // Number of clients.
        (AREA + 8, 0, NO_PAGES),
        (AREA + 8, 2, NO_PAGES),
        (AREA + 8, 0xFFFF, NO_PAGES),
        // First free client and first client in use.
        (AREA + 10, 1, NO_PAGES),
        (AREA + 12, 1, NO_PAGES),
        // Length of the area: up to the end of the page, beyond it, and too short.
        (AREA + 20, 4048, ""),
        (AREA + 20, 4049, NO_PAGES),
        (AREA + 20, CLIENTS as u16 + 159, NO_PAGES),
        // Client array: directly after the header, inside it, not aligned, and too far away.
        (AREA + 22, 48, ""),
        (AREA + 22, 40, NO_PAGES),
        (AREA + 22, 60, NO_PAGES),
        (AREA + 22, 4000, NO_PAGES),
    ];
    for (at, value, expected) in rows {
        let changed = RestartPage {
            changes: vec![(at, value.to_le_bytes().to_vec())],
            ..RestartPage::CLEAN
        };
        let what = format!("{value} at {at}");
        let first = log(&changed, &older(RestartPage::CLEAN));
        assert_result(volume(&first, &[]), expected, &what);
        let second = log(&RestartPage::CLEAN, &older(changed));
        assert_result(volume(&second, &[]), expected, &what);
    }
}

/// The restart area is moved as a whole, so that only its place is wrong.
#[test]
fn restart_area_must_be_aligned_after_the_fixups_and_before_the_first_replaced_bytes() {
    // Its offset, that of the client array in it, and the result.
    for (area, clients, expected) in [
        (56, 64, ""),
        (40, 64, NO_PAGES),
        (52, 60, NO_PAGES),
        (440, 64, ""),
        (448, 64, NO_PAGES),
    ] {
        let page = RestartPage {
            area: Some(area),
            changes: vec![(area + 22, vec![clients])],
            ..RestartPage::CLEAN
        };
        let log = log(&page, &older(RestartPage::CLEAN));
        let what = format!("area at {area}");
        assert_result(volume(&log, &[]), expected, &what);
    }
}

#[test]
fn log_with_restart_pages_and_an_impossible_size_means_all_used() {
    const SIZE: &str = "not closed cleanly: $LogFile has an impossible size";
    let log = log(&RestartPage::CLEAN, &older(RestartPage::CLEAN));
    // Allocated, used and valid length, up to and beyond what the runs hold.
    for (sizes, expected) in [
        ([LOG_LEN, LOG_LEN, LOG_LEN], ""),
        ([LOG_LEN + 1, LOG_LEN + 1, LOG_LEN], SIZE),
        ([LOG_LEN, LOG_LEN, LOG_LEN - 1], SIZE),
        ([LOG_LEN, 0, 0], SIZE),
    ] {
        let bytes: Vec<u8> = sizes
            .iter()
            .flat_map(|&len| (len as u64).to_le_bytes())
            .collect();
        let image = volume(&log, &[(LOG_RECORD + 168, &bytes)]);
        assert_result(image, expected, &format!("{sizes:?}"));
    }
}

#[test]
fn second_restart_page_follows_at_the_page_size() {
    for (size, expected) in [
        (512, ""),
        (1024, ""),
        (65_536, ""),
        // Not a power of two.
        (1536, NO_PAGES),
    ] {
        let page = RestartPage {
            size,
            ..RestartPage::CLEAN
        };
        // Only the second page is newer, so its place matters.
        let open = RestartPage {
            marked_clean: false,
            ..older(page.clone())
        };
        let what = format!("pages of {size} bytes");
        assert_result(volume(&log(&open, &page), &[]), expected, &what);
    }
}

#[test]
fn doubtful_records_of_volume_and_log_mean_all_used() {
    // The flags of `$Volume` are at 162 in its record, in content of 12 bytes at 152.
    let rows: [(usize, &[u8], &str); 14] = [
        (VOLUME_RECORD, b"BAAD", "no signature"),
        (VOLUME_RECORD + 22, &[0], "not in use"),
        (VOLUME_RECORD + 1022, &[0], "not written completely"),
        (VOLUME_RECORD + 56, &[0x20], "attribute list"),
        (VOLUME_RECORD + 128, &[0x60], "flags of the volume"),
        (VOLUME_RECORD + 136, &[1], "flags of the volume"),
        (VOLUME_RECORD + 144, &[11], "flags of the volume"),
        (VOLUME_RECORD + 144, &[17], "flags of the volume"),
        (VOLUME_RECORD + 148, &[0xFF, 0xFF], "flags of the volume"),
        (LOG_RECORD + 22, &[0], "not in use"),
        (LOG_RECORD + 56, &[0x20], "attribute list"),
        (LOG_RECORD + 136, &[0], "inside its file record"),
        // One byte less was written than the log is long, or 0x31FFF of 0x32000 bytes exist.
        (LOG_RECORD + 184, &[0xFF, 0x1F, 3], UNCLEAN),
        (
            LOG_RECORD + 176,
            &[0xFF, 0x1F, 3, 0, 0, 0, 0, 0, 0xFF, 0x1F, 3],
            UNCLEAN,
        ),
    ];
    let log = vec![0xFF; LOG_LEN];
    for (at, bytes, expected) in rows {
        let image = volume(&log, &[(at, bytes)]);
        assert_result(image, expected, &format!("{bytes:02X?} at {at}"));
    }
}

/// The part of the log that was never written reads as zeros, whatever is on the disk.
#[test]
fn unwritten_rest_of_the_log_is_not_empty() {
    let volume = Volume {
        boot: Boot {
            total_sectors: 800,
            ..Boot::DEFAULT
        },
        cluster_size: 4096,
        record_size: 1024,
        mft: vec![(4, 2)],
        bitmap: vec![(7, 1)],
        log: vec![(10, 60)],
        flags: 0,
    };
    let mut image = vec![0; START + LEN];
    write_volume(&mut image, &volume, &marked(&volume, vec![0; 4096]));
    assert_result(image.clone(), "", "60 clusters");
    // 50 clusters were written.
    image[START + LOG_RECORD + 184..][..3].copy_from_slice(&[0, 0x20, 3]);
    assert_result(image, NO_PAGES, "50 of 60 clusters");
}

#[test]
fn read_error_in_volume_or_log_is_not_a_fallback() {
    let empty = vec![0xFF; LOG_LEN];
    let pages = log(&RestartPage::CLEAN, &older(RestartPage::CLEAN));
    let [(first_run, _), (second_run, _)] = LOG_RUNS;
    // Failing byte, and the start of the read that contains it.
    for (what, log, failing, offset) in [
        ("$Volume", &empty, VOLUME_RECORD + 5, VOLUME_RECORD),
        ("record of $LogFile", &empty, LOG_RECORD + 5, LOG_RECORD),
        ("start of the log", &empty, first_run, first_run),
        ("later run", &empty, second_run + 9, second_run),
        ("second page", &pages, first_run + 5000, first_run),
    ] {
        let failing = (START + failing) as u64;
        let source = Damaged {
            content: MemorySource::new(volume(log, &[])),
            range: failing..failing + 1,
        };
        assert_eq!(source.size(), (START + LEN + 5000) as u64);
        let result = Allocation::read(&source, partition(LEN), SectorSize::B512);
        assert!(
            matches!(&result, Err(Error::Source { offset: found, source })
                if *found == (START + offset) as u64
                    && source.kind() == io::ErrorKind::TimedOut),
            "{what}: {result:?}"
        );
    }
}
