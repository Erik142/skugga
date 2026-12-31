//! The order in which a restore writes, and what it reports if the target or a chunk is bad
//! (image-restore FR-04, FR-13 to FR-15, BR-03).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "support/fault_target.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fault_target;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
mod images;
#[path = "support/layout.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod layout;
#[path = "support/overwritten.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod overwritten;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;
#[path = "support/tables.rs"]
mod tables;
#[path = "support/watched.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod watched;

use std::fs;
use std::io::ErrorKind;

use fault_target::{FaultTarget, Operation};
use layout::Layout;
use overwritten::{Overwritten, State};
use restored_image::assert_same_image;
use skugga_engine::Error;
use skugga_engine::error::TargetOp;
use skugga_engine::report::RestoreReport;
use skugga_engine::target_file::Existing;
use skugga_repo::storage::{LocalStorage, ObjectKind, Storage};
use stored_backup::CHUNK;

/// Restores over the old image, with a fault that `set` chooses. Returns the operations too.
fn restore_with(
    scenario: &Overwritten,
    set: impl FnOnce(&mut FaultTarget),
) -> (Result<RestoreReport, Error>, Vec<Operation>) {
    scenario.reset();
    let target = scenario.backup.open(&scenario.path, Existing::Overwrite);
    let mut target = FaultTarget::new(target.unwrap());
    set(&mut target);
    let result = scenario.backup.restore_to(&mut target);
    (result, target.log)
}

/// Why a restore stopped after it had begun to change the target.
#[track_caller]
fn cause(result: Result<RestoreReport, Error>) -> Error {
    match result {
        Err(Error::IncompleteTarget { source }) => *source,
        other => panic!("expected IncompleteTarget, got {other:?}"),
    }
}

/// The first bytes of the tables in the order in which they are written.
fn table_offsets(scenario: &Overwritten) -> [u64; 2] {
    let len = scenario.backup.image.len();
    [(len - 33 * images::SECTOR) as u64, 0]
}

fn is_table(scenario: &Overwritten, operation: &Operation) -> bool {
    let tables = table_offsets(scenario);
    matches!(operation, Operation::Write { offset, .. } if tables.contains(offset))
}

#[test]
fn tables_are_written_after_flushed_content() {
    let scenario = Overwritten::new();

    let (result, log) = restore_with(&scenario, |_| {});

    result.unwrap();
    assert_eq!(scenario.state("restored"), State::Complete);
    let first_table = log.iter().position(|it| is_table(&scenario, it)).unwrap();
    let (content, tables) = log.split_at(first_table);
    let is_write = |it: &Operation| matches!(it, Operation::Write { .. });
    let first_write = content.iter().position(is_write).unwrap();
    let last_write = content.iter().rposition(is_write).unwrap();
    assert!(content[..first_write].contains(&Operation::Prepare));
    assert!(content[last_write..].contains(&Operation::Flush), "{log:?}");
    assert!(
        tables
            .iter()
            .filter(|it| is_write(it))
            .all(|it| is_table(&scenario, it))
    );
    assert_eq!(log.last(), Some(&Operation::Flush));

    // Preparing leaves nothing of the old image.
    let (result, _) = restore_with(&scenario, |target| target.stop_after = Some(1));
    cause(result);
    let prepared = fs::read(&scenario.path).unwrap();
    assert_eq!(prepared.len(), scenario.backup.image.len());
    let tables = 34 * images::SECTOR;
    let ends = [&prepared[..tables], &prepared[prepared.len() - tables..]];
    assert!(ends.concat().iter().all(|&byte| byte == 0));
}

#[test]
fn failure_to_write_or_flush_the_tables_is_reported_as_incomplete() {
    let scenario = Overwritten::new();
    let (_, log) = restore_with(&scenario, |_| {});
    let [backup, primary] = table_offsets(&scenario);
    // The last operations are: flush, each table followed by a flush.
    for (before_end, expected) in [
        (5, TargetOp::Flush),
        (4, TargetOp::Write { offset: backup }),
        (3, TargetOp::Flush),
        (2, TargetOp::Write { offset: primary }),
        (1, TargetOp::Flush),
    ] {
        let stop_after = log.len() - before_end;
        let (result, _) = restore_with(&scenario, |target| target.stop_after = Some(stop_after));

        let cause = cause(result);

        assert!(
            matches!(cause, Error::Target { op, .. } if op == expected),
            "{before_end}: {cause:?}"
        );
    }
}

#[test]
fn full_target_is_reported_with_offset() {
    let scenario = Overwritten::new();
    let (_, log) = restore_with(&scenario, |_| {});
    let writes = log.iter().filter_map(|operation| match operation {
        Operation::Write { offset, len } => Some((*offset, *len)),
        _ => None,
    });
    let content = writes.filter(|(_, len)| *len == CHUNK);
    let offsets: Vec<_> = content.map(|(offset, _)| offset).collect();
    assert_eq!(offsets.len(), 4);
    for (index, expected) in offsets.into_iter().enumerate() {
        for room in [index * CHUNK, index * CHUNK + 1000, (index + 1) * CHUNK - 1] {
            let (result, _) = restore_with(&scenario, |target| target.room = Some(room));

            let cause = cause(result);

            assert!(
                matches!(&cause, Error::Target { op: TargetOp::Write { offset }, source }
                    if *offset == expected && source.kind() == ErrorKind::StorageFull),
                "{room}: {cause:?}"
            );
            scenario.assert_no_table(&format!("room for {room} bytes"));
        }
    }
}

#[test]
fn corrupt_chunk_is_never_written() {
    let scenario = Overwritten::new();
    let image = &scenario.backup.image;
    let root = scenario.backup.root.path();
    let packs = LocalStorage::new(root).list(ObjectKind::Pack).unwrap();
    let [pack] = &packs[..] else {
        panic!("{packs:?}");
    };
    let path = root.join(pack.name.to_string());
    let intact = fs::read(&path).unwrap();
    // The chunks before the damaged one in the pack are written before the restore stops.
    let layout = Layout::of(&scenario.backup.repository, &scenario.backup.id);
    assert_eq!(layout.data.len(), 4);
    for (chunk, placed) in layout.data.iter().enumerate() {
        let content = &image[placed.place.bytes()];
        // It does not compress, so the pack holds it as it is.
        let found = intact.windows(CHUNK).position(|bytes| bytes == content);
        let mut damaged = intact.clone();
        damaged[found.unwrap() + 1000] ^= 1;
        fs::write(&path, damaged).unwrap();

        let (result, _) = restore_with(&scenario, |_| {});

        let cause = cause(result);
        assert!(
            matches!(cause, Error::Corrupt { object, .. } if object == pack.name),
            "chunk {chunk}: {cause:?}"
        );
        let expected = layout.image_of_first(image, chunk);
        let case = format!("chunk {chunk}");
        assert_same_image(&fs::read(&scenario.path).unwrap(), &expected, &case);
        scenario.assert_no_table(&case);
    }
    fs::write(&path, intact).unwrap();
    scenario.repeat("repaired repository");
}
