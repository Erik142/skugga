//! No history of a repository makes a backup lose anything (repository-maintenance FR-17, FR-21,
//! property).

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::fs;
use std::path::Path;

use imgtool_format::header::ObjectId;
use imgtool_format::pack::PackEntry;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::storage::{ObjectKind, ObjectName};
use imgtool_repo::{Error, Repository};
use proptest::collection::{btree_set, vec};
use proptest::prelude::*;
use proptest::sample::{Index, select};
use tempfile::TempDir;

use common::fault_storage::{Faults, Loss, NameLoss, Op};
use common::fixture::{
    CHUNK_SIZE, back_up, back_up_without_reuse, backup_ids, chunk_size, copies_of, create,
    damage_copy, data_id, flip, names, noise_chunks, pack_files, read_chunks,
};
use common::indexes::{assert_tidy, listed_packs};
use common::pruned::{age_tombstones, prune, prune_until_quiet};
use common::tombstoned::{path, retire};
use common::verified::{open_logged, verify};

/// Backups consist of these chunks, so that they share many.
const SEEDS: u64 = 8;

/// After how many operations the storage stops, and what is lost then.
#[derive(Debug, Clone, Copy)]
struct Stop {
    after: usize,
    loss: Option<NameLoss>,
}

#[derive(Debug, Clone)]
enum Step {
    BackUp(BTreeSet<u64>),
    /// Stores everything again, although it may be there.
    BackUpAgain(BTreeSet<u64>),
    /// Only a kill: a commit does not make its packs durable before its manifest, so that the
    /// newest backup may be lost with its packs. No older one depends on them.
    InterruptedBackUp(BTreeSet<u64>, usize),
    Forget(Index, Option<Stop>),
    Prune(Option<Stop>),
    /// After making all tombstones old enough, because a random order rarely gives a deletion.
    PruneLater(Option<Stop>),
    /// Makes all tombstones old enough.
    Age,
    RetireDamaged(Option<Stop>),
    /// Damages one of the copies of a blob that has another one.
    DamageCopy(Index),
    DamageTombstone(Index),
    /// Damages an index file and lets a new one supersede it.
    ReplaceIndex(Index),
}

/// Runs that need fewer than `operations` operations may complete.
fn stop(operations: usize) -> impl Strategy<Value = Option<Stop>> {
    let loss = select(vec![
        None,
        Some(NameLoss::All),
        Some(NameLoss::Publications),
    ]);
    let stop = (0..operations, loss).prop_map(|(after, loss)| Stop { after, loss });
    prop::option::of(stop)
}

fn step() -> impl Strategy<Value = Step> {
    let seeds = || btree_set(0..SEEDS, 1..5);
    prop_oneof![
        6 => seeds().prop_map(Step::BackUp),
        4 => seeds().prop_map(Step::BackUpAgain),
        1 => (seeds(), 0..40_usize).prop_map(|(seeds, after)| Step::InterruptedBackUp(seeds, after)),
        8 => (any::<Index>(), stop(60)).prop_map(|(which, stop)| Step::Forget(which, stop)),
        4 => stop(160).prop_map(Step::Prune),
        14 => stop(160).prop_map(Step::PruneLater),
        2 => Just(Step::Age),
        1 => stop(60).prop_map(Step::RetireDamaged),
        3 => any::<Index>().prop_map(Step::DamageCopy),
        1 => any::<Index>().prop_map(Step::DamageTombstone),
        1 => any::<Index>().prop_map(Step::ReplaceIndex),
    ]
}

type Chunks = Vec<Vec<u8>>;
/// A pack and what it says about a blob in it.
type Copy = (ObjectName, PackEntry);

fn chunks_of(seeds: &BTreeSet<u64>) -> Chunks {
    seeds
        .iter()
        .flat_map(|&seed| noise_chunks(seed..seed + 1))
        .collect()
}

/// A repository, and what its backups must contain. That is known from what was backed up, and
/// not from the repository.
struct History {
    dir: TempDir,
    repository: Repository,
    faults: Faults,
    backups: BTreeMap<ObjectId, Chunks>,
}

impl History {
    fn new(target_pack_size: u32) -> Self {
        let dir = tempfile::tempdir().unwrap();
        create(dir.path(), target_pack_size);
        let (repository, faults) = open_logged(dir.path());
        Self {
            dir,
            repository,
            faults,
            backups: BTreeMap::new(),
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Runs something that may be interrupted. Returns `None` if it was.
    fn run<T: Debug>(
        &self,
        stop: Option<Stop>,
        run: impl FnOnce(&Repository) -> Result<T, Error>,
    ) -> Option<T> {
        let Some(Stop { after, loss }) = stop else {
            return Some(run(&self.repository).unwrap());
        };
        self.faults.stop_after(self.faults.log().len() + after);
        let result = run(&self.repository);
        self.faults.recover();
        if let Some(loss) = loss {
            self.lose(loss);
        }
        result
            .map_err(|error| assert!(is_storage(&error), "{error:?}"))
            .ok()
    }

    fn lose(&self, loss: NameLoss) {
        self.faults.lose_names(loss);
        self.faults.lose_unflushed(Loss::Drop);
    }

    fn step(&mut self, step: &Step) {
        // What a backup published is not durable before that, if a forget comes next.
        if !matches!(step, Step::Forget(..)) {
            self.faults.settle();
        }
        match step {
            Step::BackUp(seeds) => {
                self.replace_spoiled_blobs();
                let chunks = chunks_of(seeds);
                let id = back_up(&self.repository, "", &chunks).unwrap();
                self.backups.insert(id, chunks);
            }
            Step::BackUpAgain(seeds) => self.back_up_again(chunks_of(seeds)),
            Step::InterruptedBackUp(seeds, after) => {
                self.replace_spoiled_blobs();
                self.interrupt_backup(chunks_of(seeds), *after)
            }
            Step::Forget(which, stop) => self.forget(which, *stop),
            Step::Prune(stop) => drop(self.run(*stop, prune)),
            Step::PruneLater(stop) => {
                age_tombstones(self.root());
                self.run(*stop, prune);
            }
            Step::Age => age_tombstones(self.root()),
            Step::RetireDamaged(stop) => drop(self.run(*stop, retire)),
            Step::DamageCopy(which) => self.damage_copy(which),
            Step::DamageTombstone(which) => self.damage_one_of(ObjectKind::Tombstone, which),
            Step::ReplaceIndex(which) => {
                self.damage_one_of(ObjectKind::Index, which);
                let cancel = CancelToken::default();
                self.repository.rebuild_index(&cancel).unwrap();
            }
        }
    }

    fn back_up_again(&mut self, chunks: Chunks) {
        // Without any backup, there is no index to hide.
        let id = match self.root().join("index").exists() {
            true => back_up_without_reuse(&self.repository, self.root(), &chunks),
            false => back_up(&self.repository, "", &chunks).unwrap(),
        };
        self.backups.insert(id, chunks);
    }

    fn interrupt_backup(&mut self, chunks: Chunks, after: usize) {
        let stop = Some(Stop { after, loss: None });
        self.run(stop, |repository| back_up(repository, "", &chunks));
        let mut listed = backup_ids(&self.repository);
        listed.retain(|id| !self.backups.contains_key(id));
        assert!(listed.len() <= 1, "{listed:?}");
        // It counts as soon as it is listed.
        let new = listed.into_iter().map(|id| (id, chunks.clone()));
        self.backups.extend(new);
    }

    fn forget(&mut self, which: &Index, stop: Option<Stop>) {
        let ids: Vec<_> = self.backups.keys().copied().collect();
        if ids.is_empty() {
            return;
        }
        let id = *which.get(&ids);
        let started = self.faults.log().len();
        let kill = stop.map(|stop| Stop { loss: None, ..stop });
        let is_done = self.run(kill, |it| it.forget(&[id])).is_some();
        let is_removal = |op: &Op| *op == Op::Remove(ObjectName::Manifest(id));
        // Before that, a crash can take away the newest backup, which a commit accepts. From then
        // on, nothing may be lost.
        if self.faults.log()[started..].iter().any(is_removal) {
            let loss = stop.and_then(|stop| stop.loss);
            loss.into_iter().for_each(|loss| self.lose(loss));
        }
        // If it was interrupted, the backup is either gone or complete.
        let is_listed = backup_ids(&self.repository).contains(&id);
        assert!(!is_done || !is_listed);
        if !is_listed {
            self.backups.remove(&id);
        }
    }

    /// A copy of a dead blob can be damaged while prune deletes the intact ones, because nobody
    /// reads it. A backup may then reuse it, because it does not read what it reuses (Q5 of the
    /// specification). That would be no fault of prune, so the user verifies before.
    fn replace_spoiled_blobs(&self) {
        let ids = |copies: Vec<Copy>| copies.into_iter().map(|(_, it)| *it.info.id.as_bytes());
        let intact: BTreeSet<_> = ids(self.listed_copies(true)).collect();
        if ids(self.listed_copies(false)).any(|id| !intact.contains(&id)) {
            retire(&self.repository).unwrap();
        }
    }

    /// Of the copies that an index lists, one that is not damaged has to stay.
    fn damage_copy(&self, which: &Index) {
        let intact = self.intact_copies().into_values();
        let duplicates: Vec<_> = intact.filter(|it| it.len() > 1).flatten().collect();
        if !duplicates.is_empty() {
            damage_copy(self.root(), which.get(&duplicates));
        }
    }

    /// Those that are intact, by blob.
    fn intact_copies(&self) -> BTreeMap<[u8; 32], Vec<Copy>> {
        let mut copies = BTreeMap::<_, Vec<_>>::new();
        for copy in self.listed_copies(true) {
            let id = *copy.1.info.id.as_bytes();
            copies.entry(id).or_default().push(copy);
        }
        copies
    }

    /// The copies in packs that an index lists, or only those that are intact.
    fn listed_copies(&self, only_intact: bool) -> Vec<Copy> {
        let listed = listed_packs(self.root(), &self.repository);
        let listed: BTreeSet<_> = listed.into_iter().map(ObjectName::Pack).collect();
        let mut packs = pack_files(self.root());
        packs.retain(|(name, ..)| listed.contains(name));
        let copies = packs.into_iter().flat_map(|(name, _, entries)| {
            let file = fs::read(path(self.root(), name)).unwrap();
            let copies = entries.into_iter().map(move |entry| (name, entry));
            copies.filter(move |(_, entry)| !only_intact || is_intact(&file, entry))
        });
        copies.collect()
    }

    fn damage_one_of(&self, kind: ObjectKind, which: &Index) {
        let files = names(self.root(), kind);
        if !files.is_empty() {
            flip(self.root(), *which.get(&files), 70);
        }
    }

    fn check(&self) {
        // Another one than that under test, which could remember something.
        let repository = Repository::open(self.root()).unwrap();
        let ids: Vec<_> = self.backups.keys().copied().collect();
        assert_eq!(backup_ids(&repository), ids);
        for (id, chunks) in &self.backups {
            let read = read_chunks(&repository, id).unwrap();
            assert!(read == *chunks, "{id}");
        }
    }

    /// Everything that was interrupted can be completed.
    fn finish(&self) {
        retire(&self.repository).unwrap();
        prune_until_quiet(self.root());
        self.check();
        if !self.backups.is_empty() {
            assert_tidy(self.root(), &self.repository);
            assert_eq!(verify(&self.repository).findings.len(), 0);
        }
    }
}

fn is_intact(pack: &[u8], entry: &PackEntry) -> bool {
    let record = &pack[entry.offset as usize..];
    entry.decode_blob(record, chunk_size()).is_ok()
}

const fn is_storage(error: &Error) -> bool {
    use Error::{PartlyForgotten, Storage, Unverified};
    matches!(
        error,
        Storage { .. } | PartlyForgotten { .. } | Unverified { .. }
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// A failing history is printed as a list of steps, and its seed is stored beside this file,
    /// so that the next run repeats it.
    #[test]
    fn random_histories_never_lose_data(
        chunks_per_pack in 0..4_u32,
        steps in vec(step(), 4..26),
    ) {
        let mut history = History::new(chunks_per_pack * CHUNK_SIZE);
        for step in &steps {
            history.step(step);
            history.check();
        }
        history.finish();
    }
}

/// Nobody reads a copy that no backup needs, and a backup does not read what it reuses (Q5 of the
/// specification). So a damaged one may be all that is left, and may then be reused.
#[test]
fn damaged_copy_of_a_dead_blob_is_no_loss() {
    let mut history = History::new(16 * CHUNK_SIZE);
    let steps = |history: &mut History, steps: &[Step]| {
        for step in steps {
            history.step(step);
            history.check();
        }
    };
    let seeds = |seeds: &[u64]| seeds.iter().copied().collect::<BTreeSet<_>>();
    steps(&mut history, &[Step::BackUp(seeds(&[0, 1, 2]))]);
    let [first] = backup_ids(&history.repository)[..] else {
        panic!("one backup")
    };
    let [bad] = copies_of(history.root(), data_id(&noise_chunks(0..1)[0]))[..] else {
        panic!("one copy")
    };
    steps(&mut history, &[Step::BackUpAgain(seeds(&[0]))]);
    let mut dead = backup_ids(&history.repository);
    dead.retain(|id| *id != first);
    damage_copy(history.root(), &bad);
    // The pack with the bad copy is still needed.
    steps(&mut history, &[Step::BackUp(seeds(&[1, 2]))]);
    dead.push(first);
    history.repository.forget(&dead).unwrap();
    history.backups.retain(|id, _| !dead.contains(id));
    let steps_after = [Step::Prune(None), Step::Age, Step::Prune(None)];
    steps(&mut history, &steps_after);
    assert_eq!(copies_of(history.root(), bad.1.info.id), [bad]);

    steps(&mut history, &[Step::BackUp(seeds(&[0]))]);
    history.finish();
}
