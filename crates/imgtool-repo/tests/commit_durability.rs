//! What a successful commit and creation have made durable.

mod common;

use imgtool_repo::storage::{ObjectName, Storage};

use common::fault_storage::{FaultStorage, Loss, NameLoss, Op};
use common::fixture::{back_up, create, noise_chunks, read_chunks};
use common::scenario::Scenario;
use common::verified::open_logged;

/// A power failure after backups that reported success keeps all of them.
/// A power failure after backups that reported success keeps all of them.
#[test]
fn successful_backups_survive_the_loss_of_names() {
    for loss in [NameLoss::All, NameLoss::Publications] {
        back_up_twice_and_lose_names(loss, false);
        back_up_twice_and_lose_names(loss, true);
    }
}

fn back_up_twice_and_lose_names(loss: NameLoss, strict: bool) {
    let dir = tempfile::tempdir().unwrap();
    drop(create(dir.path(), 0));
    let (repository, faults) = open_logged(dir.path());
    if strict {
        faults.names_need_directory_flush();
    }
    let first = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    let second = back_up(&repository, "", &noise_chunks(2..5)).unwrap();

    faults.lose_names(loss);
    faults.lose_unflushed(Loss::Drop);

    let case = format!("{loss:?}, strict {strict}");
    let repository = imgtool_repo::Repository::open(dir.path()).unwrap();
    let read = |id| read_chunks(&repository, &id).unwrap_or_else(|e| panic!("{case}: {e}"));
    assert!(read(first) == noise_chunks(0..3), "{case}");
    assert!(read(second) == noise_chunks(2..5), "{case}");
}

/// Packs of an interrupted run are reused, and nobody has flushed their names.
#[test]
fn reused_packs_of_an_interrupted_run_are_flushed() {
    let scenario = Scenario::new();
    let dir = scenario.copy();
    let storage = FaultStorage::new(dir.path());
    let faults = storage.faults();
    faults.names_need_directory_flush();
    let repository = imgtool_repo::Repository::open_in(Box::new(storage)).unwrap();
    let mut session = repository
        .start_session(&common::scenario::OPTIONS)
        .unwrap();
    let chunks = common::scenario::second_chunks();
    common::fixture::store(&mut session, "lost", &chunks).unwrap();
    drop(session);
    let id = common::scenario::back_up_second(&repository).unwrap();

    faults.lose_names(NameLoss::All);

    assert_eq!(scenario.check(dir.path(), "reused"), Some(id));
}

#[test]
fn creation_flushes_the_name_of_the_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let storage = FaultStorage::new(dir.path());
    let faults = storage.faults();

    imgtool_repo::Repository::create_in(Box::new(storage) as Box<dyn Storage>, &Default::default())
        .unwrap();

    let flushed = Op::SyncNames(vec![ObjectName::Config]);
    assert!(faults.log().contains(&flushed), "{:?}", faults.log());
}
