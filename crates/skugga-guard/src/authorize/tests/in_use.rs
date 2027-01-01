//! That one restore at a time has a disk (disk-restore FR-21).

use std::sync::atomic::{AtomicBool, Ordering};

use super::writes::done;
use super::*;

fn is_in_use(computer: &FakeComputer) -> bool {
    computer.in_use.load(Ordering::SeqCst)
}

#[test]
fn disk_in_use_is_neither_opened_nor_examined() {
    let images = Images::new();
    let computer = FakeComputer::new(&[]);
    let operation = restore();
    let first = decide_for(&images.disk(&[]), computer.clone(), &operation).unwrap();

    let second = images.disk(&[]);
    let opened = Arc::new(AtomicBool::new(false));
    let open = || {
        let (disk, opened) = (second.clone(), Arc::clone(&opened));
        move || {
            opened.store(true, Ordering::SeqCst);
            Ok(disk)
        }
    };
    let decision = Decision::new(NUMBER, computer.clone(), Some(&operation));
    let error = decision.authorise(open(), open()).unwrap_err();
    assert!(matches!(error, Error::InUse { disk: NUMBER }), "{error:?}");
    assert!(error.to_string().starts_with("invalid argument: "));
    assert!(!opened.load(Ordering::SeqCst));
    assert!(
        is_in_use(&computer),
        "the refusal took the disk from the first"
    );

    drop(first);
    assert!(!is_in_use(&computer));
    decide_for(&second, computer, &operation).unwrap();
}

#[test]
fn disk_that_was_not_authorised_is_free_again() {
    let images = Images::new();
    let asks = REFUSALS.map(|(ask, _)| ask).into_iter();
    for ask in asks.chain([Ask::OpenForWriting, Ask::IsOnline]) {
        for kind in [
            ErrorKind::NotFound,
            ErrorKind::PermissionDenied,
            ErrorKind::Other,
        ] {
            let trouble = [(ask, Trouble::Fails(kind))];
            let computer = FakeComputer::new(&trouble);
            let result = decide_for(&images.disk(&trouble), computer.clone(), &restore());
            assert!(result.is_err(), "{trouble:?}");
            assert!(!is_in_use(&computer), "{trouble:?}");
        }
    }

    let computer = FakeComputer::new(&[]);
    let (operation, disk) = (restore(), images.disk(&[]));
    let (first, second) = (disk.clone(), disk);
    let open_another = move || {
        second.state().size += 512;
        second.open_for_writing()
    };
    let decision = Decision::new(NUMBER, computer.clone(), Some(&operation));
    let result = decision.authorise(move || first.open(), open_another);
    assert_eq!(reason_of(result.unwrap_err()), Reason::IdentityChanged);
    assert!(!is_in_use(&computer));
}

#[test]
fn disk_is_refused_if_it_cannot_be_found_out_whether_it_is_in_use() {
    let images = Images::new();
    for kind in [
        ErrorKind::NotFound,
        ErrorKind::PermissionDenied,
        ErrorKind::Other,
    ] {
        let disk = images.disk(&[(Ask::Lock, Trouble::Fails(kind))]);
        assert_eq!(reason(&disk), failed(Query::InUse), "{kind}");
        assert_eq!(done(&disk), [], "{kind}");
    }
}

/// The harness changes disks that a test restores to.
#[test]
fn check_ignores_that_a_disk_is_in_use_and_does_not_take_it() {
    let images = Images::new();
    for in_use in [true, false] {
        let computer = FakeComputer::new(&[(Ask::Lock, Trouble::Fails(ErrorKind::Other))]);
        computer.in_use.store(in_use, Ordering::SeqCst);
        let _grant = decide_without_others(&images.disk(&[]), computer.clone()).unwrap();
        assert_eq!(is_in_use(&computer), in_use);
    }
}
