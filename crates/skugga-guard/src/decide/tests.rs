use std::path::PathBuf;

use super::*;
use crate::ledger::FileIdentity;

mod disks;

use disks::{
    DISK, NVME, SIZE, backing, backing_file, confirmed, entry, file_backed_identity, ledger_disk,
    physical_disk, physical_disk_without_serial_number, physical_identity, typed,
};

const NO_ANSWERS: [NoAnswer; 2] = [NoAnswer::Failed, NoAnswer::Missing];

type Change = fn(&mut Facts);
type Fail = fn(&mut Facts, NoAnswer);
type PlaceOf = fn(&mut Places) -> &mut Answer<Vec<u32>>;

/// Changes `good` and checks that this alone makes it refused for `reason`.
fn check_refused(build: Build, good: &Facts, change: impl FnOnce(&mut Facts), reason: Reason) {
    let mut facts = good.clone();
    change(&mut facts);
    let expected = GuardRefused {
        disk: facts.disk.requested,
        reason,
    };
    assert_eq!(decide_for(build, &facts), Err(expected), "{facts:#?}");
}

/// Each protected place, first on the disk and then unknown.
fn check_places(build: Build, good: &Facts) {
    let places: [(Place, PlaceOf); 5] = [
        (Place::Windows, |places| &mut places.windows),
        (Place::Boot, |places| &mut places.boot),
        (Place::PageFile, |places| &mut places.page_files),
        (Place::Repository, |places| &mut places.repository),
        (Place::Source, |places| &mut places.source),
    ];
    for (place, field) in places {
        for disks in [vec![DISK], vec![0, DISK]] {
            let change = |facts: &mut Facts| *field(&mut facts.places) = Ok(disks);
            check_refused(build, good, change, Reason::Protected(place));
        }
        for why in NO_ANSWERS {
            let change = |facts: &mut Facts| *field(&mut facts.places) = Err(why);
            check_refused(build, good, change, Reason::PlaceUnknown { place, why });
        }
    }
}

#[test]
fn each_condition_alone_refuses() {
    let good = ledger_disk();
    let granted = decide(&good).unwrap();
    assert_eq!(granted.disk(), DISK);
    assert_eq!(*granted.identity(), file_backed_identity());

    let cases: [(Reason, Change); 9] = [
        (Reason::PhysicalDisk, |facts| {
            facts.disk.bus_type = Ok(NVME);
            facts.disk.backing_files = Ok(vec![]);
        }),
        (Reason::BackingFiles { count: 2 }, |facts| {
            backing(facts).push(backing_file(entry("/images/b.vhdx", 2)));
        }),
        (Reason::DifferencingDisk, |facts| {
            backing(facts)[0].has_parent = Ok(true);
        }),
        (Reason::NotInLedger, |facts| facts.ledger.clear()),
        // The file was replaced.
        (Reason::NotInLedger, |facts| {
            backing(facts)[0].identity = Ok(entry("", 3).identity);
        }),
        (Reason::NotInLedger, |facts| {
            backing(facts)[0].path = PathBuf::from("/images/c.vhdx");
        }),
        // Path and identity are both in the ledger, but not in one entry.
        (Reason::NotInLedger, |facts| {
            backing(facts)[0].path = PathBuf::from("/images/b.vhdx");
        }),
        (Reason::NotInLedger, |facts| {
            backing(facts)[0].identity = Ok(FileIdentity { volume: 8, file: 1 });
        }),
        (Reason::Protected(Place::Windows), |facts| {
            facts.places.windows = Ok(vec![DISK]);
        }),
    ];
    for (reason, change) in cases {
        check_refused(Build::VirtualDisksOnly, &good, change, reason);
    }
}

/// Each answer in turn.
const QUERIES: [(Query, Fail); 12] = [
    (Query::DiskNumber, |it, why| it.disk.number = Err(why)),
    (Query::BusType, |it, why| it.disk.bus_type = Err(why)),
    (Query::Size, |it, why| it.disk.sizes[0] = Err(why)),
    (Query::Size, |it, why| it.disk.sizes[1] = Err(why)),
    (Query::SectorSize, |it, why| {
        it.disk.sector_sizes[0] = Err(why);
    }),
    (Query::SectorSize, |it, why| {
        it.disk.sector_sizes[1] = Err(why);
    }),
    (Query::SerialNumber, |it, why| {
        it.disk.serial_number = Err(why);
    }),
    (Query::Model, |it, why| it.disk.model = Err(why)),
    (Query::DiskGuid, |it, why| it.disk.disk_guid = Err(why)),
    (Query::BackingFile, |it, why| {
        it.disk.backing_files = Err(why);
    }),
    (Query::BackingFileIdentity, |it, why| {
        backing(it)[0].identity = Err(why);
    }),
    (Query::Parent, |it, why| {
        backing(it)[0].has_parent = Err(why);
    }),
];

/// BR-09.
const DISAGREEMENTS: [(Query, Change); 5] = [
    (Query::BackingFile, |it| it.disk.backing_files = Ok(vec![])),
    (Query::BackingFile, |it| it.disk.bus_type = Ok(NVME)),
    (Query::Size, |it| it.disk.sizes[1] = Ok(SIZE + 512)),
    (Query::SectorSize, |it| it.disk.sector_sizes[1] = Ok(4096)),
    (Query::DiskNumber, |it| it.disk.number = Ok(DISK + 1)),
];

#[test]
fn unknown_answers_refuse() {
    let good = ledger_disk();
    for (query, change) in QUERIES {
        for why in NO_ANSWERS {
            let reason = unanswered(query, why);
            check_refused(Build::VirtualDisksOnly, &good, |it| change(it, why), reason);
        }
    }

    for (query, change) in DISAGREEMENTS {
        let reason = Reason::Disagreement { query };
        check_refused(Build::VirtualDisksOnly, &good, change, reason);
    }

    let unknown_bus = unanswered(Query::BusType, NoAnswer::Missing);
    let change: Change = |it| it.disk.bus_type = Ok(BusType::UNKNOWN);
    check_refused(Build::VirtualDisksOnly, &good, change, unknown_bus);
    check_refused(Build::PhysicalDisks, &physical_disk(), change, unknown_bus);
}

#[test]
fn protected_disks_are_refused() {
    check_places(Build::VirtualDisksOnly, &ledger_disk());
}

/// The user confirmed a disk that differs in one part of its identity.
const OTHER_IDENTITIES: [Change; 6] = [
    |it| {
        confirmed(it).identity.bus_type = BusType(11);
    },
    |it| {
        confirmed(it).identity.size += 512;
    },
    |it| {
        confirmed(it).identity.sector_size = 4096;
    },
    |it| {
        confirmed(it).identity.serial_number = None;
    },
    |it| {
        confirmed(it).identity.disk_guid = None;
    },
    |it| {
        confirmed(it).identity.backing_files = file_backed_identity().backing_files;
    },
];

#[test]
fn physical_disk_rules() {
    let good = physical_disk();
    let granted = decide_for(Build::PhysicalDisks, &good).unwrap();
    assert_eq!(granted.disk(), DISK);
    assert_eq!(*granted.identity(), physical_identity());

    let not_built: Change = |_| {};
    check_refused(
        Build::VirtualDisksOnly,
        &good,
        not_built,
        Reason::PhysicalDisk,
    );
    check_places(Build::PhysicalDisks, &good);
    for why in NO_ANSWERS {
        let change = |it: &mut Facts| it.marker = Err(why);
        let reason = unanswered(Query::Marker, why);
        check_refused(Build::PhysicalDisks, &good, change, reason);
    }
    let cases: [(Reason, Change); 5] = [
        (Reason::Marker, |it| it.marker = Ok(true)),
        (Reason::NotConfirmed, |it| it.confirmed = None),
        (Reason::NotConfirmed, |it| {
            confirmed(it).typed = Typed::SerialNumber("S-124".to_owned());
        }),
        (Reason::NotConfirmed, |it| {
            confirmed(it).typed = Typed::SerialNumber(String::new());
        }),
        // Not enough for a disk that has a serial number.
        (Reason::NotConfirmed, |it| {
            confirmed(it).typed = typed(SIZE, "Fast 1");
        }),
    ];
    for (reason, change) in cases {
        check_refused(Build::PhysicalDisks, &good, change, reason);
    }
    for change in OTHER_IDENTITIES {
        check_refused(Build::PhysicalDisks, &good, change, Reason::IdentityChanged);
    }
}

#[test]
fn disk_without_serial_number_is_confirmed_by_size_and_model() {
    let good = physical_disk_without_serial_number();
    assert!(decide_for(Build::PhysicalDisks, &good).is_ok());

    let cases: [Change; 6] = [
        |it| confirmed(it).typed = typed(SIZE + 512, "Fast 1"),
        |it| confirmed(it).typed = typed(SIZE, "Fast 2"),
        |it| confirmed(it).typed = Typed::SerialNumber("S-123".to_owned()),
        |it| confirmed(it).typed = Typed::SerialNumber(String::new()),
        // Nothing is left that the user could confirm.
        |it| {
            it.disk.model = Ok(None);
            confirmed(it).typed = typed(SIZE, "");
        },
        |it| {
            it.disk.model = Ok(Some("  ".to_owned()));
            confirmed(it).typed = typed(SIZE, "  ");
        },
    ];
    for change in cases {
        check_refused(Build::PhysicalDisks, &good, change, Reason::NotConfirmed);
    }
}

/// Some devices answer with spaces instead of a serial number.
#[test]
fn blank_serial_number_confirms_nothing() {
    let blank = Some("  ".to_owned());
    let mut good = physical_disk_without_serial_number();
    good.disk.serial_number = Ok(blank.clone());
    confirmed(&mut good).identity.serial_number = blank;
    assert!(decide_for(Build::PhysicalDisks, &good).is_ok());

    let change: Change = |it| confirmed(it).typed = Typed::SerialNumber("  ".to_owned());
    check_refused(Build::PhysicalDisks, &good, change, Reason::NotConfirmed);
}

#[test]
fn this_program_cannot_write_physical_disks() {
    let physical = physical_disk();
    assert!(decide_for(Build::PhysicalDisks, &physical).is_ok());
    let refused = GuardRefused {
        disk: DISK,
        reason: Reason::PhysicalDisk,
    };
    assert_eq!(decide(&physical), Err(refused));
    let manifest = include_str!("../../Cargo.toml");
    assert!(
        !manifest.contains("[features]"),
        "a feature could weaken a rule"
    );
}

/// A build for physical disks keeps every rule for virtual ones.
#[test]
fn build_for_physical_disks_needs_the_ledger_too() {
    let good = ledger_disk();
    assert!(decide_for(Build::PhysicalDisks, &good).is_ok());
    let change: Change = |it| it.ledger.clear();
    check_refused(Build::PhysicalDisks, &good, change, Reason::NotInLedger);
}

#[test]
fn first_failed_condition_is_named() {
    let mut facts = ledger_disk();
    facts.places.windows = Ok(vec![DISK]);
    let mut expect = |change: Change, reason| {
        change(&mut facts);
        let refused = decide(&facts).unwrap_err();
        assert_eq!(refused.reason, reason);
    };
    expect(|_| {}, Reason::Protected(Place::Windows));
    expect(|it| it.ledger.clear(), Reason::NotInLedger);
    let parent: Change = |it| backing(it)[0].has_parent = Ok(true);
    expect(parent, Reason::DifferencingDisk);
    let second: Change = |it| backing(it).push(backing_file(entry("/images/b.vhdx", 2)));
    expect(second, Reason::BackingFiles { count: 2 });
    let size = Query::Size;
    let sizes: Change = |it| it.disk.sizes[1] = Ok(1);
    expect(sizes, Reason::Disagreement { query: size });
    let failed: Change = |it| it.disk.disk_guid = Err(NoAnswer::Failed);
    expect(failed, unanswered(Query::DiskGuid, NoAnswer::Failed));
}

#[test]
fn refusal_names_disk_and_condition() {
    let mut facts = ledger_disk();
    facts.places.repository = Ok(vec![DISK]);
    let message = decide(&facts).unwrap_err().to_string();
    assert_eq!(
        message,
        "disk 3 may not be written: it holds the repository"
    );
}
