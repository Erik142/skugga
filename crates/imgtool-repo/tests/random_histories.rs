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

use common::fault_storage::{Faults, Loss, NameLoss};
use common::fixture::{
    CHUNK_SIZE, back_up, back_up_without_reuse, backup_ids, chunk_size, create, damage_copy, flip,
    names, noise_chunks, pack_files, read_chunks,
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
        4 => seeds().prop_map(Step::BackUp),
        3 => seeds().prop_map(Step::BackUpAgain),
        1 => (seeds(), 0..40_usize).prop_map(|(seeds, after)| Step::InterruptedBackUp(seeds, after)),
        3 => (any::<Index>(), stop(12)).prop_map(|(which, stop)| Step::Forget(which, stop)),
        6 => stop(160).prop_map(Step::Prune),
        4 => Just(Step::Age),
        1 => stop(60).prop_map(Step::RetireDamaged),
        3 => any::<Index>().prop_map(Step::DamageCopy),
        1 => any::<Index>().prop_map(Step::DamageTombstone),
        1 => any::<Index>().prop_map(Step::ReplaceIndex),
    ]
}

type Chunks = Vec<Vec<u8>>;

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
            self.faults.lose_names(loss);
            self.faults.lose_unflushed(Loss::Drop);
        }
        result
            .map_err(|error| assert!(is_storage(&error), "{error:?}"))
            .ok()
    }

    fn step(&mut self, step: &Step) {
        match step {
            Step::BackUp(seeds) => {
                let chunks = chunks_of(seeds);
                let id = back_up(&self.repository, "", &chunks).unwrap();
                self.backups.insert(id, chunks);
                self.faults.settle();
            }
            Step::BackUpAgain(seeds) => self.back_up_again(chunks_of(seeds)),
            Step::InterruptedBackUp(seeds, after) => {
                self.interrupt_backup(chunks_of(seeds), *after)
            }
            Step::Forget(which, stop) => self.forget(which, *stop),
            Step::Prune(stop) => drop(self.run(*stop, prune)),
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
        self.faults.settle();
    }

    fn interrupt_backup(&mut self, chunks: Chunks, after: usize) {
        let stop = Some(Stop { after, loss: None });
        self.run(stop, |repository| back_up(repository, "", &chunks));
        self.faults.settle();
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
        let is_done = self.run(stop, |it| it.forget(&[id])).is_some();
        // If it was interrupted, the backup is either gone or complete.
        let is_listed = backup_ids(&self.repository).contains(&id);
        assert!(!is_done || !is_listed);
        if !is_listed {
            self.backups.remove(&id);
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

    /// By blob, in packs that an index lists.
    fn intact_copies(&self) -> BTreeMap<[u8; 32], Vec<(ObjectName, PackEntry)>> {
        let listed = listed_packs(self.root(), &self.repository);
        let listed: BTreeSet<_> = listed.into_iter().map(ObjectName::Pack).collect();
        let mut packs = pack_files(self.root());
        packs.retain(|(name, ..)| listed.contains(name));
        let mut copies = BTreeMap::<_, Vec<_>>::new();
        for copy in packs.into_iter().flat_map(|pack| self.intact_entries(pack)) {
            let id = *copy.1.info.id.as_bytes();
            copies.entry(id).or_default().push(copy);
        }
        copies
    }

    fn intact_entries(
        &self,
        (name, _, mut entries): (ObjectName, u64, Vec<PackEntry>),
    ) -> Vec<(ObjectName, PackEntry)> {
        let file = fs::read(path(self.root(), name)).unwrap();
        entries.retain(|entry| {
            let record = &file[entry.offset as usize..];
            entry.decode_blob(record, chunk_size()).is_ok()
        });
        entries.into_iter().map(|entry| (name, entry)).collect()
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
        steps in vec(step(), 1..24),
    ) {
        let mut history = History::new(chunks_per_pack * CHUNK_SIZE);
        for step in &steps {
            history.step(step);
            history.check();
        }
        history.finish();
    }
}
