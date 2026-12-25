//! The steps of a prune, and that each is durable before the next one (repository-maintenance
//! FR-28, BR-08).

mod common;

use imgtool_format::header::ObjectId;
use imgtool_repo::storage::ObjectName;

use common::everything::Everything;
use common::fault_storage::Op;
use common::pruned::prune;
use common::tombstoned::tombstones;
use common::verified::{open_logged, sorted};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    DeletePacks,
    PublishIndex,
    DeleteIndexes,
    DeleteTombstones,
    PublishTombstones,
    PublishPacks,
    Other,
}
use Step::*;

/// Dead packs get their tombstones before the repack, and the emptied ones after it. The repack
/// works in batches of new packs, each with its index; see [`is_in_order`].
const ORDER: [Step; 8] = [
    DeletePacks,
    PublishIndex,
    DeleteIndexes,
    DeleteTombstones,
    PublishTombstones,
    PublishPacks,
    PublishIndex,
    PublishTombstones,
];

/// The step that an operation belongs to and the file whose name it changes.
fn change(op: &Op) -> Option<(Step, ObjectName)> {
    let (step, name) = match op {
        Op::Remove(name) => match name {
            ObjectName::Pack(_) => (DeletePacks, name),
            ObjectName::Index(_) => (DeleteIndexes, name),
            ObjectName::Tombstone(_) => (DeleteTombstones, name),
            ObjectName::Tmp(_) => return None,
            ObjectName::Config | ObjectName::Manifest(_) => (Other, name),
        },
        Op::Publish(_, name) => match name {
            ObjectName::Pack(_) => (PublishPacks, name),
            ObjectName::Index(_) => (PublishIndex, name),
            ObjectName::Tombstone(_) => (PublishTombstones, name),
            ObjectName::Config | ObjectName::Manifest(_) | ObjectName::Tmp(_) => (Other, name),
        },
        _ => return None,
    };
    Some((step, *name))
}

/// Follows a log. Content is flushed before it is published, and on some systems a rename only
/// counts after another flush of the file.
#[derive(Default)]
struct Follower {
    steps: Vec<Step>,
    unflushed_content: Vec<ObjectId>,
    unflushed_files: Vec<ObjectName>,
    unflushed_names: Vec<ObjectName>,
}

impl Follower {
    fn expect_durable(&self) -> Result<(), String> {
        let mut names = self.unflushed_files.iter().chain(&self.unflushed_names);
        let error = |name| Err(format!("{name} is not durable after {:?}", self.steps));
        names.next().map_or(Ok(()), error)
    }

    fn follow(&mut self, op: &Op) -> Result<(), String> {
        match op {
            Op::Write(id, _) => self.unflushed_content.push(*id),
            Op::Sync(id) => self.unflushed_content.retain(|other| other != id),
            Op::Publish(id, name) if self.unflushed_content.contains(id) => {
                return Err(format!("{name} is published before it was flushed"));
            }
            Op::Publish(_, name) => self.start_change(op)?.unflushed_files.push(*name),
            Op::Remove(_) => drop(self.start_change(op)?),
            Op::SyncPublished(name) => self.unflushed_files.retain(|other| other != name),
            Op::SyncNames(names) => self.unflushed_names.retain(|name| !names.contains(name)),
            _ => {}
        }
        Ok(())
    }

    /// Nothing of the step before may still have to be made durable.
    fn start_change(&mut self, op: &Op) -> Result<&mut Self, String> {
        let Some((step, name)) = change(op) else {
            return Ok(self);
        };
        if self.steps.last() != Some(&step) {
            self.expect_durable()?;
            self.steps.push(step);
        }
        self.unflushed_names.push(name);
        Ok(self)
    }
}

/// Whether these are the steps of [`ORDER`], with its last three once for each batch of the repack.
/// A batch whose packs all had a tombstone already writes none.
fn is_in_order(steps: &[Step]) -> bool {
    let Some(mut rest) = steps.strip_prefix(&ORDER[..5]) else {
        return false;
    };
    let mut marks = 0;
    while let Some(next) = rest.strip_prefix(&ORDER[5..7]) {
        let marked = next.strip_prefix(&ORDER[7..]);
        marks += usize::from(marked.is_some());
        rest = marked.unwrap_or(next);
    }
    rest.is_empty() && marks > 0
}

/// Checks the order of the steps, and that each is durable before the next one starts.
fn check_order(log: &[Op]) -> Result<(), String> {
    let mut follower = Follower::default();
    log.iter().try_for_each(|op| follower.follow(op))?;
    follower.expect_durable()?;
    match is_in_order(&follower.steps) {
        true => Ok(()),
        false => Err(format!("{:?}", follower.steps)),
    }
}

fn log_of_prune(scenario: &Everything) -> Vec<Op> {
    let dir = scenario.copy();
    let (repository, faults) = open_logged(dir.path());
    let opened = faults.log().len();
    prune(&repository).unwrap();
    faults.log().split_off(opened)
}

/// The scenario does what it says.
#[test]
fn one_prune_does_everything() {
    let scenario = Everything::new();
    let dir = scenario.copy();
    scenario.check(dir.path(), "before");
    let (repository, faults) = open_logged(dir.path());

    let report = prune(&repository).unwrap();

    let expected = &scenario.expected;
    assert_eq!(report.deleted, expected.deleted);
    assert_eq!(report.repacked, expected.repacked);
    assert_eq!(report.retired, expected.retired);
    let log = faults.log();
    let removed = |name: &ObjectName| log.contains(&Op::Remove(*name));
    assert!(expected.superseded_indexes.iter().all(removed));
    assert!(expected.used_up_tombstones.iter().all(removed));
    let packs: Vec<_> = report.damaged.iter().map(|it| it.pack).collect();
    assert_eq!(packs.len(), 1);
    assert!(sorted(expected.repacked.clone()).contains(&packs[0]));
    scenario.check(dir.path(), "after");
    scenario.check_repeated(dir.path(), "after");
}

#[test]
fn removals_wait_for_durable_replacements() {
    let log = log_of_prune(&Everything::new());

    assert_eq!(check_order(&log), Ok(()));
}

/// The test above would notice each of these.
#[test]
fn wrong_order_is_noticed() {
    let log = log_of_prune(&Everything::new());
    let first = |wanted: Step| {
        let is_wanted = |op: &Op| change(op).is_some_and(|(step, _)| step == wanted);
        log.iter().position(is_wanted).unwrap()
    };

    // A superseded index is deleted before the new one is published.
    let mut wrong = log.clone();
    let removal = wrong.remove(first(DeleteIndexes));
    wrong.insert(first(PublishIndex), removal);
    assert!(check_order(&wrong).is_err());

    // One of the flushes that the steps rely on is missing.
    let start = first(DeletePacks);
    let is_flush = |op: &Op| matches!(op, Op::Sync(_) | Op::SyncPublished(_) | Op::SyncNames(_));
    let flushes = (start..log.len()).filter(|&position| is_flush(&log[position]));
    let flushes: Vec<_> = flushes.collect();
    assert!(flushes.len() >= 2 * ORDER.len());
    for position in flushes {
        let mut wrong = log.clone();
        let flush = wrong.remove(position);
        assert!(check_order(&wrong).is_err(), "{flush:?}");
    }
}

/// After an interruption, a later prune may have no reason to read the bad copy again.
#[test]
fn bad_pack_is_marked_before_anything_is_copied() {
    let scenario = Everything::new();
    let dir = scenario.copy();
    let (repository, faults) = open_logged(dir.path());
    let report = prune(&repository).unwrap();
    let bad = report.damaged[0].pack;
    let is_copied = |op: &Op| change(op).is_some_and(|(step, _)| step == PublishPacks);
    let copied = faults.log().iter().position(is_copied).unwrap();
    let dir = scenario.copy();
    let (repository, faults) = open_logged(dir.path());
    faults.stop_after(copied);

    assert!(prune(&repository).is_err());

    assert!(tombstones(dir.path(), &repository).concat().contains(&bad));
}
