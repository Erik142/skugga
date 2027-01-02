## Plan: Store and read backups in a crash-safe repository          spec: reqs/repository-core.md   planned: 2026-12-23   status: planned

Milestone 1. Design: [architecture](docs/architecture.md) (sections 2, 3, 7), [format](docs/format.md), [test plan](docs/test-plan.md). Engineer for every task: `implementer`.

### Assumptions / open risks

Approvals relayed for this plan: format, architecture and test plan approved; licence `MIT OR Apache-2.0`; nightly Rust and cargo-fuzz 0.13.2 installed.

Repository state
- The repository has no commits. `git worktree` needs one, so parallel groups need the user's permission for a baseline commit after T-01 and one per merged task. Without it, run tasks sequentially in id order. Two agents in one working tree are not safe here, since a half-written module breaks the other agent's build.
- No remote is configured and the spec asks for no CI, so the gate runs locally only.
- `cargo-deny` and `cargo audit` are not installed: the dependency check is NOT VERIFIED.

Gaps filled by assumption (change them here if wrong)
- A1 Section order: writers emit sections in the order of the format.md section 8 table (streams and omitted ranges by stream index). Parsers reject other orders and a known section with the wrong critical flag. Parsed values keep the minor version and compatible flags. This is needed for "accepted input re-encodes to identical bytes" (test plan section 4) and is added to format.md.
- A2 format.md section 8 rejects a manifest whose raw extents disagree with its streams. That needs a GPT parser, which arrives with `fuzz_gpt` in M2. M1 treats extent bytes as opaque and checks role, size and range only. **This leaves FR-18 partial for that one rule.**
- A3 "Referenced blob" (FR-10, BR-03) includes the data ids inside each region map, not only the map ids.
- A4 If the read-back after the manifest rename fails, commit returns an error and leaves the manifest in place (BR-01, BR-02).
- A5 A damaged index file does not block opening. A lookup that then fails returns `Corrupt` naming that index; `rebuild_index` supersedes it.
- A6 A writer deduplicates only against index entries whose pack exists with the indexed length.
- A7 Fault model for AC-16: file bytes written after the last flush are lost or cut short; a completed rename stays. Loss of a rename is not simulated.
- A8 NFR-01 means heap retained by the in-memory index after loading 1 000 000 entries, divided by 1 000 000.
- A9 Target pack size and index interval (default 8 GiB) are settable through options, so tests can produce many packs and indexes. A pack size from `repo.cfg` above 1 GiB is `Corrupt`.
- A10 No progress sink in M1 (no requirement asks for one); it arrives with `skugga-engine` in M2.
- A11 Retrying an interrupted creation needs an emptied directory (FR-02 stays strict).
- A12 `libfuzzer-sys` in `fuzz/` counts as approved together with cargo-fuzz. Other crates: only those in architecture.md section 13 for M1.

Risks
- NFR-01: a plain `HashMap` of 1 000 000 entries costs about 100 bytes per blob. T-05 settles the structure before the writer depends on it.
- NFR-04: `sync_all` is `F_FULLFSYNC` on macOS and is slow; the crash sweeps repeat many sessions. Keep fixtures small and optimise dependencies in the test profile.
- zstd is C code: fuzzing does not instrument it with AddressSanitizer by default.
- Not verified by M1: Windows and SMB behaviour of flush, rename and lock; real power loss.

### Definition of Done (all tasks)
- Code formatted, linted and builds; task acceptance tests written first and passing, with exactly the test names in the spec; unit tests for new logic; no skipped or weakened tests; no new warnings; docs updated; no secrets; no commits unless the user allows them.
- **GATE** (run from the repository root after every task):
  `cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`
  (T-01 creates `Cargo.lock`, so its first build runs without `--locked`.)
- A named test that does not appear in the test output counts as a failure (a filtered run with no matches exits 0).
- After T-01, no task edits `Cargo.toml` files of the two crates or either `lib.rs`. A task that needs to stops and reports.
- All tasks must not touch `reqs/**`, or `docs/**` unless listed as owned.

### Execution order
Walking skeleton: T-01.
Then G1 {T-02, T-03, T-04} -> T-05 -> T-06 -> G2 {T-07, T-08} -> G3 {T-09, T-10, T-11} -> T-12.
T-05 needs only T-02, so it may start while T-03 and T-04 still run.
Critical path: T-01 -> T-02 -> T-05 -> T-06 -> T-07 -> T-09 -> T-12.
Without commits, run T-01 to T-12 in id order.

### Tasks

#### T-01 — Walking skeleton: create and reopen a repository          [x] done
- Type: skeleton
- Requirements: FR-01, FR-02, FR-03, FR-19, FR-20, BR-02, NFR-03, NFR-06
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — untrusted input parsing and the `Storage` contract every later task builds on
- Depends on: none
- Files owned (may modify): `Cargo.toml`, `Cargo.lock`, `clippy.toml`, `.gitignore`, `.gitattributes`, `LICENSE-MIT`, `LICENSE-APACHE`, `crates/skugga-format/**`, `crates/skugga-repo/**`, `fuzz/**`, `docs/format.md` (A1 only)     Must not touch: `reqs/**`
- Context: proves the whole path (workspace, zstd C build, local storage, tests, nightly fuzzing) and freezes the layout so later tasks own disjoint files. Format sections 1, 3, 4; architecture sections 2, 3.
- Setup:
  - Edition 2024, `rust-version = "1.91"`, `license = "MIT OR Apache-2.0"`; copyright holder "skugga contributors". `fuzz/` is excluded from the workspace.
  - All M1 dependencies declared now: blake3, zstd (default features off, so no legacy decoders), getrandom, thiserror; proptest and tempfile for tests. Dependencies built optimised in dev and test profiles.
  - Clippy budgets as in `~/.claude/rules/rust.md`. `#![forbid(unsafe_code)]` goes in each `lib.rs`, not in a manifest lint table (test binaries need a counting allocator).
  - `.gitignore` covers `target/`, `.scratch/`, fuzz build output, corpus and artifacts. `.gitattributes` marks `crates/skugga-repo/tests/data/**` binary.
  - Module stubs, all declared: format `{error, header, section, config, blob, pack, index, tombstone, manifest, region_map}`; repo `{error, storage, repository, cancel, mem_index, pack_writer, session, commit, reader, list, rebuild}`.
  - Complete error enums for M1 (every row of the spec's Error Cases).
  - `Storage` trait in full: `create_tmp`, `publish`, `open_read`, `list` (with sizes), `len`, `remove`, `lock` (shared or exclusive, non-blocking, returning a handle that can be confirmed by writing and flushing). Object names are typed, never paths taken from file content.
- Acceptance criteria (verifiable):
  - [ ] AC-01 `creates_repository_that_opens`: given an empty or absent directory, when created and reopened, then the configured chunk size and repository id are returned; default chunk size is 256 KiB.
  - [ ] AC-02 `refuses_create_in_nonempty_directory`: given one file, then `NotEmpty` and the listing is unchanged.
  - [ ] AC-03 `rejects_chunk_size_outside_limits`: 32 KiB, 65 537 bytes and 8 MiB each give `InvalidArgument` and nothing is created.
  - [ ] AC-05 `refuses_unknown_major_or_incompatible_flag`: major 2, and an unknown incompatible flag, both give `Unsupported` (the version is judged before the trailer).
  - [ ] A directory without `repo.cfg` gives `NotARepository`; a damaged `repo.cfg` gives `Corrupt` naming it.
  - [ ] Publishing onto an existing final name fails and leaves the file unchanged (BR-02).
  - [ ] An unknown critical config section is rejected; an unknown non-critical one is skipped.
  - [ ] `repo.cfg` is published last; opening works when `tmp/`, `locks/`, `keys/` and `tombstones/` are absent.
  - [ ] `fuzz_config` (raw mode and fixed-trailer mode) builds with nightly and runs 60 s without a finding.
- Verification: GATE; `cargo test --locked -p skugga-repo --test create`; `cargo +nightly fuzz run fuzz_config -- -max_total_time=60`
- Gate: host    Risk/notes: first crate downloads need network; blake3 and proptest are not in the local cache.

#### T-02 — Blob identity, compression and pack file layout          [x] done
- Type: slice
- Requirements: FR-03, FR-05, FR-07, FR-08, FR-18
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D3 — untrusted input and bounded decompression
- Depends on: T-01
- Files owned (may modify): `crates/skugga-format/src/{blob,pack}.rs` and submodules under `src/{blob,pack}/`, `crates/skugga-format/tests/blob_pack.rs`     Must not touch: other modules, `crates/skugga-repo/**`, manifests, `lib.rs`
- Context: format sections 5, 6, 12. Pure functions over bytes; the directory entry type is reused by the index (T-05).
- Acceptance criteria (verifiable):
  - [ ] AC-07 `blob_id_matches_golden_vectors`: fixed inputs for both types give the committed ids, and the same bytes give different ids per type.
  - [ ] AC-09 `incompressible_blob_is_stored_raw`: 256 KiB of random bytes gives encoding raw, stored length 262 144.
  - [ ] Decoding returns data only after the id matches; a changed content byte of a raw blob gives `Corrupt`.
  - [ ] A zstd blob whose output is longer or shorter than the declared raw length, or with trailing bytes or a second frame, gives `Corrupt`; output never exceeds the declared length.
  - [ ] Data blobs from 1 byte to the chunk size and map blobs to 2 MiB are accepted; empty and one above the limit give a typed error.
  - [ ] Pack header, records, directory and footer round-trip; footer hash, total length, record ranges, overlap, 1 GiB and 2^20 limits are checked with checked arithmetic.
  - [ ] A bounded record walk (used by `fuzz_pack`) returns records or a typed error on arbitrary bytes.
- Verification: GATE; `cargo test --locked -p skugga-format --test blob_pack`
- Gate: host    Risk/notes: repository-level repair by record walk is not required in M1.

#### T-03 — Manifest and region map layout          [x] done
- Type: slice
- Requirements: FR-03, FR-18, FR-19, FR-20
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D3 — untrusted input with many cross-field rules
- Depends on: T-01
- Files owned (may modify): `crates/skugga-format/src/{manifest,region_map}.rs` and submodules under `src/{manifest,region_map}/`, `crates/skugga-format/tests/manifest_map.rs`, `docs/format.md` (A1 only)     Must not touch: other modules, `crates/skugga-repo/**`, manifests, `lib.rs`
- Context: format sections 4, 8, 9, 12. Parsing takes the repository chunk size, because region counts depend on it. Assumptions A1 and A2 apply.
- Acceptance criteria (verifiable):
  - [ ] AC-33 `rejects_non_canonical_region_map`: an unused chunk with an id, a data chunk with no used units, and a set padding bit each give `Corrupt`.
  - [ ] AC-34 `unknown_critical_section_is_rejected`: gives `Unsupported`.
  - [ ] AC-35 `unknown_optional_section_is_skipped`: known content is returned.
  - [ ] Every section and region map round-trips to identical bytes.
  - [ ] A table rejects with `Corrupt`: unlisted enum values, non-zero reserved bytes, repeated non-repeatable section, wrong region count, stream length not a multiple of the sector size or above 64 TiB, overlapping streams, more than 512 sections or 128 streams, raw extent above 1 MiB, string above 1 KiB or not UTF-8, any overflow.
- Verification: GATE; `cargo test --locked -p skugga-format --test manifest_map`
- Gate: host    Risk/notes: counts are compared with remaining bytes before any buffer is reserved.

#### T-04 — Fault-injecting storage and interrupted creation          [x] done
- Type: enabling (enables AC-13, AC-15, AC-16, AC-18, AC-19, AC-22, AC-25, BR-03)
- Requirements: FR-01
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D2 — test harness in known territory, but it is the oracle for every crash test
- Depends on: T-01
- Files owned (may modify): `crates/skugga-repo/tests/common/{mod,fault_storage}.rs`, `crates/skugga-repo/tests/{fault_storage,create_interrupted}.rs`     Must not touch: `src/**`
- Context: a wrapper around the real local storage (test plan section 5), built early so the writer is developed against it.
- Acceptance criteria (verifiable):
  - [ ] AC-04 `interrupted_create_is_not_a_repository`: creation stopped after each storage step before `repo.cfg` is published gives `NotARepository`; the number of steps swept is asserted to be above zero.
  - [ ] Self-tests prove each mode takes effect: operation log in order (including flush and rename); stop after operation n; drop or cut unflushed bytes (A7); "no space" at byte n for a chosen object kind, as a real `StorageFull` error; all operations fail from step n and later recover; lock confirmation fails; a published file is truncated or altered.
  - [ ] Locks are released when the wrapped handle is dropped, also after a simulated crash.
- Verification: GATE; `cargo test --locked -p skugga-repo --test fault_storage --test create_interrupted`
- Gate: host    Risk/notes: a fault mode that silently does nothing makes later tests pass vacuously.

#### T-05 — Index files, tombstones and the in-memory index          [x] done
- Type: slice
- Requirements: FR-03, FR-06, FR-18, NFR-01
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — untrusted input parsing and a hard memory limit
- Depends on: T-02
- Files owned (may modify): `crates/skugga-format/src/{index,tombstone}.rs`, `crates/skugga-format/tests/index_tombstone.rs`, `crates/skugga-repo/src/mem_index.rs` and `src/mem_index/`, `crates/skugga-repo/tests/index_memory.rs`, `crates/skugga-repo/tests/support/counting_alloc.rs`     Must not touch: other modules, `lib.rs`
- Context: format sections 7, 9 (tombstone), 12. The in-memory index must answer "is this id stored", return every location of an id, and accept new entries during a session.
- Acceptance criteria (verifiable):
  - [ ] Index and tombstone files round-trip to identical bytes; limits (256 MiB, 16 MiB, per-pack blob count, ranges inside the pack, no overlap) are checked; superseded ids are preserved.
  - [ ] NFR-01 `index_memory_per_blob`: 1 000 000 synthetic entries retain at most 64 bytes each, measured by counting allocator, both after loading from index files and after inserting as a session does.
  - [ ] An id present in two packs returns both locations; indexes named as superseded are ignored.
  - [ ] Entries for a pack that is absent or has another length can be excluded from deduplication (A6).
- Verification: GATE; `cargo test --locked -p skugga-format --test index_tombstone`; `cargo test --locked -p skugga-repo --test index_memory -- --nocapture` (prints bytes per blob)
- Gate: host    Risk/notes: see the `HashMap` risk above.

#### T-06 — Write blobs, commit a manifest and read it back          [x] done
- Type: slice
- Requirements: FR-05, FR-06, FR-09, FR-10, BR-01, BR-02, BR-03
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — commit ordering that all crash safety rests on, and the public API
- Depends on: T-03, T-04, T-05
- Files owned (may modify): `crates/skugga-repo/src/error.rs` (add variants only), `crates/skugga-repo/src/{session,pack_writer,commit,reader,list,cancel,repository}.rs` and their submodules, `crates/skugga-repo/tests/{commit.rs,common/**}`     Must not touch: `crates/skugga-format/**`, `mem_index`, `rebuild.rs`, `lib.rs`
- Context: architecture section 7, steps 1 to 6. Fixes the public signatures (session, put with cancel token, commit, read blob, list returning valid and damaged entries) so T-07 and T-08 can run in parallel. The report counts blobs seen, new blobs per type, raw and stored bytes added.
- Acceptance criteria (verifiable):
  - [ ] AC-08 `stores_duplicate_blob_once`: same blob twice in one session and once in a later one gives exactly one copy in all packs and 0 new data blobs in the later report.
  - [ ] AC-10 `blob_round_trip` (property): blobs of 1 byte to chunk size, stored, committed, reopened and read, are identical.
  - [ ] AC-12 `oversized_blob_is_rejected`: `InvalidArgument`, and a valid blob can still be stored and committed.
  - [ ] AC-13 `manifest_is_published_last`: each pack and index is flushed before its rename, and the manifest rename follows all of them.
  - [ ] AC-14 `refuses_commit_with_missing_blob`: a never-stored map id, and a never-stored data id inside a stored map (A3), give `Missing` and the backup list is unchanged.
  - [ ] BR-03 `success_requires_readback`: a pack truncated or a manifest altered before the read-back makes commit return an error (A4).
  - [ ] Writers roll over at the pack size, 1 GiB and 2^20 blobs, publish an index at the interval and at the end, split indexes above 256 MiB, and refuse a manifest above its limits.
  - [ ] After a storage error the session is ended: further calls fail and the lock is released on drop.
- Verification: GATE; `cargo test --locked -p skugga-repo --test commit`
- Gate: host    Risk/notes: the largest task. Limit checks may be tested through injected lower limits.

#### T-07 — Session guards: locks, cancel, leftovers, newer minor version          [x] done
- Type: slice
- Requirements: FR-04, FR-14, FR-15, FR-16, FR-17
- Agent: implementer    Priority: P0    Size: S    Parallel group: G2
- Difficulty: D3 — cross-process locking and ordering against commit
- Depends on: T-06
- Files owned (may modify): `crates/skugga-repo/src/{session,commit,cancel}.rs` and their submodules, `crates/skugga-repo/src/storage.rs` and `src/storage/`, `crates/skugga-repo/tests/session_guards.rs`     Must not touch: `reader.rs`, `list.rs`, `mem_index`, `rebuild.rs`, `tests/common/**`
- Context: architecture section 7 (steps 1 and 4, locking).
- Acceptance criteria (verifiable):
  - [ ] AC-06 `newer_minor_version_is_read_only`: with minor 1, backups can be read and starting a session gives `Unsupported`.
  - [ ] AC-20 `cancel_creates_no_backup`: stored blobs, cancel, then `Cancelled` and an unchanged list; the token is checked at least once per blob.
  - [ ] AC-21 `leftover_tmp_files_are_removed`: `tmp/` is empty after session start and published files are unchanged.
  - [ ] AC-24 `second_writer_is_refused`: against a session in another process (the test binary re-executed), `Locked` within 1 s, and the first commits.
  - [ ] AC-25 `lost_lock_prevents_commit`: a lock handle that returns errors gives an error and no manifest.
  - [ ] `tmp/` is never touched without the writer lock.
- Verification: GATE; `cargo test --locked -p skugga-repo --test session_guards`
- Gate: host    Risk/notes: the child process needs a ready handshake and a timeout, and is killed on every exit path.

#### T-08 — List and read in the presence of damage          [x] done
- Type: slice
- Requirements: FR-08, FR-12, FR-13, BR-01
- Agent: implementer    Priority: P0    Size: S    Parallel group: G2
- Difficulty: D2 — new logic over existing verified parsers
- Depends on: T-06
- Files owned (may modify): `crates/skugga-repo/src/{reader,list}.rs` and their submodules, `crates/skugga-repo/tests/damage.rs`     Must not touch: `session.rs`, `commit.rs`, `storage*`, `tests/common/**`, `rebuild.rs`
- Context: spec "Listing, locks and recovery" and Error Cases; A5.
- Acceptance criteria (verifiable):
  - [ ] AC-11 `corrupt_blob_is_detected` (property): any one changed byte of a record gives `Corrupt` naming the pack or the original bytes, never different bytes; a raw content byte always gives `Corrupt`.
  - [ ] AC-23 `damaged_manifest_is_reported_separately`: three backups, one changed byte, gives two valid and one damaged with its file name.
  - [ ] AC-26 `missing_pack_is_reported`: `Missing` names the deleted pack and blobs in other packs are readable.
  - [ ] A damaged index gives `Corrupt` naming it for blobs only it lists; other backups stay readable.
  - [ ] The list is sorted by creation time, ignores names outside the format's patterns, and takes the shared reader lock.
- Verification: GATE; `cargo test --locked -p skugga-repo --test damage`
- Gate: host    Risk/notes: public signatures from T-06 do not change.

#### T-09 — Interruption keeps earlier backups          [x] done
- Type: slice
- Requirements: FR-11, FR-21, BR-01
- Agent: implementer    Priority: P0    Size: M    Parallel group: G3
- Difficulty: D3 — crash consistency under every failure point
- Depends on: T-07, T-08
- Files owned (may modify): `crates/skugga-repo/src/{session,pack_writer,commit}.rs` and their submodules, `crates/skugga-repo/src/storage.rs` and `src/storage/`, `crates/skugga-repo/tests/{crash_safety.rs,process_kill.rs,common/**}`     Must not touch: `reader.rs`, `list.rs`, `rebuild.rs`, `mem_index`
- Context: the point of the milestone. "Earlier backup" means full content recorded before the action and compared byte for byte after. Small pack size and index interval, so the second session publishes several packs and at least one index before commit.
- Acceptance criteria (verifiable):
  - [ ] AC-15 `crash_at_every_step_keeps_earlier_backups`: for every n from 0 to N the earlier backup reads back identically and the second is absent or complete.
  - [ ] AC-16 `unflushed_writes_lost_keeps_earlier_backups`: the same with unflushed bytes dropped and cut short.
  - [ ] AC-17 `killed_process_keeps_earlier_backups`: a child killed at 50 random moments; the earlier backup is identical and a new session commits. The seed is printed, and at least 25 kills are asserted to land before commit.
  - [ ] AC-18 `full_storage_keeps_earlier_backups`: "no space" during a pack, an index and a manifest write each give `StorageFull` and an identical earlier backup.
  - [ ] AC-19 `lost_storage_keeps_earlier_backups`: failure from every step n gives `Storage` (with the operation); after recovery the earlier backup is identical and a new session commits.
  - [ ] AC-22 `reuses_indexed_packs_after_interruption`: stopped after the first index is published, the indexed blobs are not written again.
- Verification: GATE; `cargo test --locked -p skugga-repo --test crash_safety --test process_kill -- --nocapture`
- Gate: host    Risk/notes: a failure here is a protocol bug; fix it in `src`, never by narrowing the sweep.

#### T-10 — Rebuild the index and read an intact duplicate          [x] done
- Type: slice
- Requirements: FR-22, FR-23
- Agent: implementer    Priority: P1    Size: S    Parallel group: G3
- Difficulty: D2 — reuses the pack and index parsers and the writer lock
- Depends on: T-07, T-08
- Files owned (may modify): `crates/skugga-repo/src/{rebuild,reader}.rs` and their submodules, `crates/skugga-repo/tests/recovery.rs`     Must not touch: `session.rs`, `commit.rs`, `pack_writer.rs`, `storage*`, `tests/common/**`
- Context: format section 7; A5.
- Acceptance criteria (verifiable):
  - [ ] AC-27 `rebuilds_index_from_packs`: with all index files deleted, a rebuild makes every backup read back identically.
  - [ ] AC-28 `reads_intact_duplicate_copy`: a blob in two packs with one copy damaged returns the correct bytes (try both orders: damaged copy first and second).
  - [ ] Rebuild holds the writer lock, is refused on a newer minor version, honours cancel, reports unreadable packs and continues, and supersedes damaged indexes without modifying published files.
- Verification: GATE; `cargo test --locked -p skugga-repo --test recovery`
- Gate: host    Risk/notes: none.

#### T-11 — Format conformance: round trip, limits, arbitrary bytes, golden repository          [x] done
- Type: slice
- Requirements: FR-18, NFR-02
- Agent: implementer    Priority: P0    Size: M    Parallel group: G3
- Difficulty: D2 — tests over finished parsers with an existing harness
- Depends on: T-03, T-05, T-06
- Files owned (may modify): `crates/skugga-format/tests/conformance.rs`, `crates/skugga-repo/tests/{golden.rs,alloc_limits.rs,data/**}`, `crates/skugga-repo/tests/support/counting_alloc.rs`, `crates/skugga-format/src/**` (fixes only)     Must not touch: `crates/skugga-repo/src/**`, `tests/common/**`
- Context: the cross-format criteria, one named test each.
- Acceptance criteria (verifiable):
  - [ ] AC-29 `format_round_trip` (property): config, index, manifest, tombstone and region map encode and parse back equal.
  - [ ] AC-31 `rejects_values_outside_limits`: every row of format.md section 12 accepted at the maximum and `Corrupt` one above.
  - [ ] AC-32 `arbitrary_bytes_never_panic` (property): arbitrary bytes, and valid files changed with a corrected checksum, give a value or typed error for every parser.
  - [ ] AC-30 `golden_repository_is_readable`: the committed repository reads with the recorded content and re-encoded metadata is byte-identical. The test reads a temporary copy; regeneration is a separate ignored test, run once.
  - [ ] NFR-02 `parsing_allocation_is_bounded`: each parser stays within 4 times the file size plus 1 MiB, including hostile counts; decompression output stays within the declared raw length.
- Verification: GATE; `cargo test --locked -p skugga-format --test conformance`; `cargo test --locked -p skugga-repo --test golden --test alloc_limits`; `git status --porcelain crates/skugga-repo/tests/data` is unchanged by a test run
- Gate: host    Risk/notes: the golden repository holds small synthetic data only; git does not keep its empty directories.

#### T-12 — Fuzz all M1 parsers and close the milestone          [x] done
- Type: security
- Requirements: FR-18, NFR-03, NFR-04, NFR-05, NFR-06
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D2 — the harness exists from T-01
- Depends on: T-09, T-10, T-11
- Files owned (may modify): `fuzz/**`, `crates/*/src/**` and `crates/*/tests/**` (fixes and regression tests only)     Must not touch: `reqs/**`, `docs/**`
- Context: test plan section 4. M1 targets: `fuzz_config`, `fuzz_index`, `fuzz_manifest`, `fuzz_tombstone`, `fuzz_pack`, `fuzz_region_map`, `fuzz_blob_decode`. `fuzz_gpt` and `fuzz_ntfs_boot` belong to later milestones.
- Acceptance criteria (verifiable):
  - [ ] All seven targets exist; file targets have the raw and fixed-trailer modes, take ids from the input header so they get past id checks, and assert identical re-encoding for accepted files without unknown sections.
  - [ ] NFR-05: each target runs 1800 s with no finding (corpora seeded from the golden repository). Each run's final libFuzzer line is reported. A target not run is NOT VERIFIED.
  - [ ] Every crash found has a regression test, and its target is re-run for the full 1800 s.
  - [ ] NFR-04: after `cargo test --locked --no-run`, the full test run takes under 300 s; the figure is reported.
  - [ ] NFR-03 / NFR-06: both `lib.rs` forbid unsafe code; the format sources contain no `unsafe`, `std::fs`, `std::os`, `std::net` or OS `cfg`; no crate source names a disk or volume device path.
- Verification: GATE; `cargo +nightly fuzz build`, then for each target `cargo +nightly fuzz run <target> -- -max_total_time=1800` (background; up to 7 in parallel on 10 cores); `time cargo test --locked`; `grep -rnE "unsafe |std::(fs|os|net)|cfg\((windows|unix|target_os)" crates/skugga-format/src` prints nothing; `grep -rnE "/dev/|PhysicalDrive|PHYSICALDRIVE" crates/*/src` prints nothing
- Gate: host    Risk/notes: about 35 minutes of fuzzing when run in parallel.

### Traceability
| Requirement | Tasks | Verified by (test/procedure) |
|---|---|---|
| FR-01 | T-01, T-04 | AC-01, AC-03, AC-04 |
| FR-02 | T-01 | AC-02 |
| FR-03 | T-01, T-02, T-03, T-05 | AC-05; header cases in each format test |
| FR-04 | T-07 | AC-06 |
| FR-05 | T-02, T-06 | AC-07, AC-12 |
| FR-06 | T-05, T-06 | AC-08 |
| FR-07 | T-02 | AC-09 |
| FR-08 | T-02, T-06, T-08 | AC-10, AC-11, AC-26 |
| FR-09 | T-06 | AC-13 |
| FR-10 | T-06 | AC-14 |
| FR-11 | T-09 | AC-15 to AC-19 |
| FR-12, FR-13 | T-08 | AC-23 |
| FR-14 | T-07 | AC-24 |
| FR-15 | T-07 | AC-25 |
| FR-16 | T-07 | AC-21 |
| FR-17 | T-07 | AC-20 |
| FR-18 | T-02, T-03, T-05, T-11, T-12 | AC-29 to AC-33; fuzz (partial, see A2) |
| FR-19 | T-01, T-03 | AC-34 |
| FR-20 | T-01, T-03 | AC-35 |
| FR-21 | T-09 | AC-22 |
| FR-22 | T-10 | AC-27 |
| FR-23 | T-10 | AC-28 |
| FR-24 | none | Won't, milestone 2 |
| BR-01 | T-06, T-08, T-09 | AC-13, AC-15, AC-23 |
| BR-02 | T-01, T-06 | publish-onto-existing test (T-01), AC-21 |
| BR-03 | T-06 | `success_requires_readback` |
| NFR-01 | T-05 | `index_memory_per_blob` |
| NFR-02 | T-11 | `parsing_allocation_is_bounded` |
| NFR-03 | T-01, T-12 | forbid attribute, grep |
| NFR-04 | T-12 | timed test run |
| NFR-05 | T-12 | fuzz log |
| NFR-06 | T-01, T-12 | forbid attribute, grep |

| Acceptance criteria | Task |
|---|---|
| AC-01, 02, 03, 05 | T-01 |
| AC-07, 09 | T-02 |
| AC-33, 34, 35 | T-03 |
| AC-04 | T-04 |
| AC-08, 10, 12, 13, 14 | T-06 |
| AC-06, 20, 21, 24, 25 | T-07 |
| AC-11, 23, 26 | T-08 |
| AC-15, 16, 17, 18, 19, 22 | T-09 |
| AC-27, 28 | T-10 |
| AC-29, 30, 31, 32 | T-11 |

### Task status log   (orchestrator updates checkboxes; never delete history)
- 2026-12-23: plan created, 12 tasks, all todo.
- 2026-12-23: T-07, T-09, T-12 markers corrected after final M1 QA; the 30 min fuzz rerun after the parse_sealed change is outstanding.
- 2026-12-24: the seven M1 fuzz targets ran 1800 s each at 208c8bc with no finding.

### Format gaps to settle before the M3 freeze (from T-03)
- Say whether region map "bitmap length" counts padding (implemented: no).
- Unenforced, no rule in format.md: partition_count vs stream count; duplicate raw-extent roles; duplicate partition numbers; allocation unit < sector size; "all sectors" content with unused units.
- Index/tombstone (from T-05): self-superseding index is ignored; duplicate pack ids and superseded ids are accepted.

### Open items
- NFR-01 holds at 1e6 entries down to 16 blobs per pack; at 4 it is 71 B/blob (from T-05/06 QA).
- No test covers the flush after the manifest rename.
- M2 gate: manifest cross-checks before anything is restored: unique raw-extent roles, position and overlap of extents and streams, sector size, partition count.
- M2 gate: "success" does not re-read reused blobs. A commit checks that they are indexed and that their packs have the right length, not their content. Decide how verify covers this, and say so in the CLI.
- Part 2 gate: `tmp/` is checked for being a link and then used by path. Someone who can write to the repository can swap it in between, which matters once an elevated service does the writing.
- Minors not fixed: unindexed packs from sessions under 8 GiB are never reused; parent directory not fsynced after rename on Unix; index batching duplicated (rebuild/pack_writer); mem_index public only for a test; FIFO at locks/readers would hang a reader; SessionReport.blobs_seen misses blobs skipped via contains; locks/ check-then-use race.
- NFR-05 30-minute fuzz runs predate the parse_sealed change; only 30 s smoke since.

---

## Plan: Read disk layout and used space from raw images          spec: reqs/disk-layout.md   planned: 2026-12-23   status: planned

Milestone 2, part 1 of 4. Design: [architecture](docs/architecture.md) (sections 2, 3, 4, 6, 13), [format](docs/format.md) (sections 8, 9, 12), [test plan](docs/test-plan.md) (sections 3, 4). Engineer for every task: `implementer`. Task ids continue from milestone 1.

### Assumptions / open risks

Approvals relayed for this plan: spec approved with its defaults; `ntfs-3g` may be installed only inside a throwaway `debian:bookworm` container (Q1). No commits are permitted, so all tasks run sequentially in one working tree.

Gaps filled by assumption (change them here if wrong)
- A13 The GPT parser lives in `skugga-format`. The NTFS parser, `BlockSource` (read side, plus a memory source) and the engine `Error` live in a new crate `skugga-engine`, which architecture section 2 adds in M2. It does not depend on `skugga-repo` yet.
- A14 The engine `Error` has only the variants this feature needs: `InvalidArgument`, `Unsupported{what}`, `InvalidTable{table, detail}`, `Source{offset, source}`. image-backup adds the rest. Exit code 1 (BR-05) is verified there, as there is no CLI yet.
- A15 A sector size other than 512 or 4096 given by the caller is `InvalidArgument`. With a size given, only that size is examined.
- A16 NTFS is recognised by the OEM id `NTFS    ` and BitLocker by `-FVE-FS-`, both at offset 3 of the partition. Anything else is unknown.
- A17 "Allocation unit is at least the logical sector size" applies to every stream, as the format.md change table puts it in section 8, not only to GPT disks.
- A18 Backups written by M1 code with placeholder tables are listed as damaged afterwards. The format is experimental, so there is no migration.
- A19 No new dependency: CRC32 is written by hand. Test builders for GPT and NTFS images share no code with the parsers, including their own CRC32.

Risks
- Fixtures: creating fragmented and compressed files needs a FUSE mount, so the container needs `--device /dev/fuse --cap-add SYS_ADMIN` (possibly `--security-opt apparmor:unconfined`), plus network for the image and `apt`. Docker Desktop is running. If a mount is refused, T-14 stops and reports; it does not use `--privileged` without asking.
- ntfs-3g empties `$LogFile`, so F1 to F6 cover only the all-0xFF case of BR-03. The restart-page cases rest on test-built images, which can share a misunderstanding with the parser. Windows volumes are not verified until M3.
- NFR-01: the synthetic bitmap is 2 GiB and workspace crates are not optimised in the test profile. A bit-by-bit loop will make the suite too slow.
- Without commits there is no per-task rollback and no worktree. T-17 deletes and rewrites the tracked golden repository (recoverable from the M1 commits).
- Linux: the spec wants FR-01 to FR-17 tested there too. The SSH name of the Linux host is not known (image-backup Q4), so Linux stays NOT VERIFIED.

### M1 code that changes
| Where | Change | Task |
|---|---|---|
| `format/src/manifest/codes.rs`, `check.rs` | Source kind 3, consistency 4 | T-16 |
| `format/src/region_map.rs`, `manifest.rs` (`Stream::region_shape`) | An "all sectors" stream refuses unused units | T-16 |
| `fuzz/fuzz_targets/fuzz_region_map.rs`, `fuzz/examples/seed_corpus.rs` | Cover the all-sectors shape | T-16 |
| `format/tests/conformance.rs` (`any_codes`, `any_manifest`, limit and sample builders), `manifest_map.rs`, manifest unit tests | Disk manifests need valid tables, unique entry numbers and matching counts; streams not stored need consistency 0 | T-17 |
| `repo/tests/golden.rs`, `tests/data/golden/**` | Real GPT; the not-stored stream uses consistency 0 instead of VSS; regenerated once | T-17 |
| `format/src/manifest/check.rs`, `manifest.rs` (module doc) | BR-04 replaces "at most two extents, inside the disk" | T-18 |
| `format/src/lib.rs`, workspace `Cargo.toml` | Module `gpt`; member `skugga-engine` | T-13 |

`repo/src/**` needs no change: the check sits in manifest parsing, which commit, read-back and list already call.

### Definition of Done (all tasks)
- Code formatted, linted and builds; task acceptance tests written first and passing, with exactly the test names in the spec; unit tests for new logic; no skipped or weakened tests; no new warnings; docs updated; no secrets; no commits.
- **GATE** (run from the repository root after every task):
  `cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`
  (T-13 adds a crate, so its first build runs without `--locked`.)
- A named test that does not appear in the test output counts as a failure.
- After T-13, no task edits a `Cargo.toml` under `crates/`, the workspace manifest or any `lib.rs`. A task that needs to stops and reports.
- All tasks must not touch `reqs/**`, or `docs/**` unless listed as owned.
- Paths below: `format/`, `repo/`, `engine/` mean `crates/skugga-format/`, `crates/skugga-repo/`, `crates/skugga-engine/`.

### Execution order
Walking skeleton: T-13. Parallel groups: none (one working tree). Run T-13 to T-24 in id order.
Critical path: T-13 -> T-15 -> T-17 -> T-18 -> T-23 -> T-24. NTFS chain: T-13 -> T-19 -> T-20 -> T-21 -> T-22 -> T-23; T-20 also needs T-14.
If commits are allowed later, the manifest chain (T-16 to T-18) and the NTFS chain (T-19 to T-22) own disjoint files.

### Tasks

#### T-13 — Walking skeleton: read the layout of a valid GPT image          [x] done
- Type: skeleton
- Requirements: FR-01, FR-02, FR-06
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — untrusted input, and it fixes the public API of a new crate
- Depends on: none
- Files owned (may modify): `Cargo.toml`, `Cargo.lock`, `engine/**`, `format/Cargo.toml`, `format/src/lib.rs`, `format/src/gpt.rs` and `src/gpt/`, `format/tests/support/gpt_builder.rs`, `docs/architecture.md` (sections 2, 3, 6)     Must not touch: `repo/**`, `format/src/{manifest,region_map}*`, `fuzz/**`
- Context: proves the whole path (new crate, GPT parser in `format`, engine over a byte source, test builder). The parser does no I/O: it takes bytes and says which range it needs next, so that T-18 can run it on the two raw extents alone.
- Setup: `engine` has `#![forbid(unsafe_code)]`, depends on `skugga-format` and `thiserror`, dev `proptest` and `zstd`. All modules declared as stubs: `{error, source, layout, probe, ntfs/{boot, record, runlist, bitmap, volume, logfile}}`.
- Acceptance criteria (verifiable):
  - [ ] AC-01 `reads_partitions_of_gpt_image`: three partitions with an unused entry between them give every FR-01 field as built, with the entry numbers kept.
  - [ ] AC-02 `detects_sector_size_from_gpt_position`: 512-byte and 4096-byte images, without a hint, each return their size.
  - [ ] AC-07 `returns_gpt_tables_verbatim`: with non-zero reserved bytes, both extents equal the image bytes at their offsets; the primary starts at 0 and ends with the entries, the backup runs from its entries to the end of its header.
  - [ ] CRC32 matches the published check value for `123456789` (0xCBF43926).
  - [ ] A failing source gives `Source` with the offset. A header or entry count that is out of range returns a typed error before anything is allocated.
- Verification: GATE; `cargo test --locked -p skugga-engine --test gpt_layout`
- Gate: host    Risk/notes: the builder computes its CRC32 itself (A19).

#### T-14 — NTFS fixtures F1 to F6 from ntfs-3g          [x] done
- Type: enabling (enables AC-08; the only reference that does not come from our own code)
- Requirements: NFR-04
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — no prior pattern, and every later NTFS result is judged against these files
- Depends on: T-13
- Files owned (may modify): `tools/**`, `engine/tests/data/ntfs/**`, `engine/tests/ntfs_fixtures.rs`, `.gitattributes`, `docs/test-plan.md` (fixture item only)     Must not touch: `crates/*/src/**`
- Context: spec Acceptance Criteria preamble and Q1. Risk first: whether the container can mount with FUSE is unknown.
- Setup: `tools/make-ntfs-fixtures.sh` runs `docker run --rm` on `debian:bookworm`; `ntfs-3g` is installed inside only; the container mounts a fresh output directory, not the repository. Nothing is installed on the Mac.
- Fixtures: F1 512 B clusters, F2 4 KiB, F3 64 KiB, F4 fragmented, F5 at least 95 % full, F6 compressed files (cluster size 4 KiB or less, as NTFS requires). Each: `<name>.img.zst`, the `ntfscat --inode 6` output, and a text file with cluster size, serial number and cluster count recorded by the ntfs tools.
- Acceptance criteria (verifiable):
  - [ ] The script runs `ntfsclone` on each volume and fails if `$Bitmap` and the clusters of the files disagree.
  - [ ] `fixtures_are_complete`: all six decompress, carry the NTFS boot signature, and have a bitmap covering the recorded cluster count.
  - [ ] Each fixture shows its property (fragment count, fill level, compressed attribute), printed by the script and reported.
  - [ ] All committed files under `tests/data/ntfs` total at most 5 MiB.
- Verification: `tools/make-ntfs-fixtures.sh` -> exit 0 (run once); `cargo test --locked -p skugga-engine --test ntfs_fixtures`; `du -sk crates/skugga-engine/tests/data/ntfs` at most 5120
- Gate: host    Risk/notes: see the FUSE risk. A rerun gives new serial numbers, so all files of one run are kept together.

#### T-15 — Refuse inconsistent, ambiguous and non-GPT images          [x] done
- Type: slice
- Requirements: FR-03, FR-04, FR-05, BR-01, BR-05
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — untrusted input with many cross-field rules
- Depends on: T-13
- Files owned (may modify): `format/src/gpt*`, `format/tests/support/gpt_builder.rs`, `engine/src/{layout,error}.rs`, `engine/tests/gpt_refusals.rs`     Must not touch: `repo/**`, `format/src/{manifest,region_map}*`
- Context: spec BR-01, BR-05 and Error Cases. No repair from the backup table.
- Acceptance criteria (verifiable):
  - [ ] AC-03 `ambiguous_sector_size_needs_a_choice`: valid headers for both sizes give `InvalidArgument`; with an explicit size the image is parsed.
  - [ ] AC-04 `refuses_inconsistent_gpt`: one table row per item of BR-01, checksums corrected where the checksum is not the item, plus an image cut off before its backup table; each row asserts the BR-05 error and `table`.
  - [ ] AC-05 `accepts_backup_gpt_before_the_end`: 1 MiB appended after the backup table is accepted.
  - [ ] AC-06 `refuses_image_without_gpt`: MBR disk, bare NTFS volume, empty file and 100 bytes each give `Unsupported` naming what was found.
  - [ ] Every `Unsupported` row of BR-05 (0 and 129 used entries, partition above 64 TiB, table above 1 MiB, length no multiple of the sector size) has a test at and above its boundary; LBA and size arithmetic is checked.
- Verification: GATE; `cargo test --locked -p skugga-engine --test gpt_refusals`
- Gate: host    Risk/notes: each table row must fail for its own reason, not for an earlier rule.

#### T-16 — Manifest records image files; "all sectors" maps have no unused unit          [x] done
- Type: slice
- Requirements: FR-14, FR-16
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D3 — format contract with M1 readers and writers
- Depends on: T-13
- Files owned (may modify): `format/src/manifest/{codes,check}.rs`, `format/src/manifest/tests*`, `format/src/manifest.rs`, `format/src/region_map*`, `format/tests/image_source.rs`, `repo/tests/all_sectors.rs`, `fuzz/fuzz_targets/fuzz_region_map.rs`, `fuzz/examples/seed_corpus.rs`, `docs/format.md` (sections 8 codes, 9)     Must not touch: `repo/src/**`, `repo/tests/data/**`, `format/src/gpt*`
- Context: spec "Required document changes". Keep `RegionShape::new` as it is and mark the all-sectors case on the shape, so that existing callers stay unchanged.
- Acceptance criteria (verifiable):
  - [ ] AC-14 `image_source_round_trips_in_manifest`: source kind 3 with consistency 4 is returned after encode and parse; consistency 4 with another source kind is rejected, as `InvalidArgument` when building and `Corrupt` when reading.
  - [ ] Source kind 3 requires partition style GPT, and consistency 4 on every stored stream.
  - [ ] AC-16 `rejects_unused_unit_in_all_sectors_stream`: a commit using such a map is refused and no backup appears; parsing it with the stream's shape gives `Corrupt`.
  - [ ] The golden repository still reads unchanged.
- Verification: GATE; `cargo test --locked -p skugga-format --test image_source`; `cargo test --locked -p skugga-repo --test all_sectors --test golden`; `cargo +nightly fuzz build`
- Gate: host    Risk/notes: "not stored has consistency 0" waits for T-17, because the current golden repository breaks it.

#### T-17 — Move M1 test data onto real GPT tables and regenerate the golden repository          [x] done
- Type: enabling (enables AC-15; no rule changes)
- Requirements: FR-15
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D2 — test data rework with the builder and parser in place
- Depends on: T-15, T-16
- Files owned (may modify): `format/tests/{conformance,manifest_map,image_source}.rs`, `format/tests/support/gpt_builder.rs`, `format/src/manifest/tests*`, `repo/tests/{golden,all_sectors}.rs`, `repo/tests/data/golden/**`     Must not touch: any `src/**` except the manifest test modules
- Context: spec "Effect on M1". Done before the rule, so that T-18 changes behaviour against data already known to be valid.
- Acceptance criteria (verifiable):
  - [ ] Every GPT manifest that a test expects to be accepted carries one raw extent of each role that the GPT parser accepts, with disk GUID, partition count, entry numbers and stream fields equal to the tables; `golden_repository_is_readable` and the round-trip generator assert this.
  - [ ] Streams that are not stored have consistency 0.
  - [ ] No test is removed or loosened; the limit and damage tests still fail for their stated reason.
  - [ ] The golden directory is removed and regenerated once; a later test run leaves it unchanged.
- Verification: GATE; `cargo test --locked -p skugga-repo --test golden -- --ignored` (once, after removing the directory); `cargo test --locked -p skugga-repo --test golden`; `cargo test --locked -p skugga-format`
- Gate: host    Risk/notes: regeneration replaces tracked files.

#### T-18 — Reject a manifest that contradicts its partition table          [x] done
- Type: slice
- Requirements: FR-15, BR-04
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — the gate before any restore, on untrusted input
- Depends on: T-17
- Files owned (may modify): `format/src/manifest.rs`, `format/src/manifest/**`, `format/src/gpt*` (entry points over the two extents), `format/tests/manifest_gpt.rs`, `format/tests/support/gpt_builder.rs`, `repo/tests/alloc_limits.rs`, `docs/format.md` (section 8)     Must not touch: `repo/src/**`, `repo/tests/data/**`, `engine/**`
- Context: the first M2 gate of milestone 1. The check belongs to `check::content`, so both `Manifest::new` and `Manifest::parse` run it and no caller can skip it.
- Acceptance criteria (verifiable):
  - [ ] AC-15 `rejects_manifest_that_contradicts_its_gpt`: one row per item of BR-04 with a correct trailer; each gives `Corrupt` when parsed and `InvalidArgument` when built, and asserts its reason.
  - [ ] Rows include: missing, duplicated and extra extent; primary not at offset 0; broken table CRC; wrong disk GUID; count mismatch; two streams with one entry number; each compared field; extent overlapping a stream; allocation unit below the sector size.
  - [ ] A volume manifest with any raw extent is rejected.
  - [ ] Parsing a GPT manifest with a 1 MiB table stays within 4 times the file size plus 1 MiB of heap.
- Verification: GATE; `cargo test --locked -p skugga-format --test manifest_gpt`; `cargo test --locked -p skugga-repo --test golden --test alloc_limits`
- Gate: host    Risk/notes: the golden repository must pass without being regenerated again.

#### T-19 — Recognise the file system of a partition          [x] done
- Type: slice
- Requirements: FR-07, FR-13
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D3 — untrusted input parsing
- Depends on: T-13
- Files owned (may modify): `engine/src/probe*`, `engine/src/ntfs/boot*`, `engine/tests/ntfs_detect.rs`, `engine/tests/support/ntfs_builder.rs`     Must not touch: `format/**`, `repo/**`
- Context: the answer is NTFS (cluster size, serial number), BitLocker (encrypted) or unknown.
- Acceptance criteria (verifiable):
  - [ ] AC-13 `bitlocker_volume_is_recognised`: a `-FVE-FS-` boot sector is reported as encrypted, not unknown.
  - [ ] An NTFS boot sector returns cluster size and serial number, including the negative encodings of cluster and record size.
  - [ ] Unknown content and a partition shorter than a boot sector are unknown, not an error.
  - [ ] A read error gives `Source` with the offset in the image.
- Verification: GATE; `cargo test --locked -p skugga-engine --test ntfs_detect`
- Gate: host    Risk/notes: cluster size comes from AC-08's reference in T-20.

#### T-20 — Used clusters from `$Bitmap`, read piecewise          [x] done
- Type: slice
- Requirements: FR-07, FR-08, FR-09, FR-12, NFR-01
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — untrusted on-disk structures and a hard memory limit
- Depends on: T-14, T-19
- Files owned (may modify): `engine/src/{probe,error}*`, `engine/src/ntfs/{boot,record,runlist,bitmap,volume}*`, `engine/tests/{ntfs_allocation,ntfs_memory}.rs`, `engine/tests/support/**`     Must not touch: `format/**`, `repo/**`, `engine/tests/data/**`
- Context: record 6 is found through the run list of `$MFT`. The result is either "used ranges", queried for a window of the partition, or "all used" with a reason; NFR-01 settles this interface now. Not safe to use until T-21 and T-22 are done.
- Acceptance criteria (verifiable):
  - [ ] AC-08 `ntfs_used_clusters_match_reference`: for F1 to F6 cluster size, serial number and used clusters equal the recorded ones; no test-built image is used.
  - [ ] AC-09 `space_after_last_cluster_is_used`: for a partition one sector and one 1 MiB longer than its volume, everything after the last whole cluster is used.
  - [ ] AC-12 `read_error_is_not_a_fallback`: a source failing while `$Bitmap` is read gives `Source` with the offset.
  - [ ] NFR-01 `allocation_memory_is_bounded`: a synthetic 64 TiB volume of 4 KiB clusters is read with at most 4 MiB peak heap (counting allocator, own test binary).
- Verification: GATE; `cargo test --locked -p skugga-engine --test ntfs_allocation`; `cargo test --locked -p skugga-engine --test ntfs_memory -- --nocapture` (prints peak bytes and run time)
- Gate: host    Risk/notes: if a fixture disagrees, fix the parser, never the reference.

#### T-21 — Doubtful NTFS metadata means "all used"          [x] done
- Type: slice
- Requirements: FR-10, BR-02
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — a missed case loses data silently
- Depends on: T-20
- Files owned (may modify): `engine/src/probe*`, `engine/src/ntfs/{boot,record,runlist,bitmap,volume}*`, `engine/tests/ntfs_doubt.rs`, `engine/tests/support/**`     Must not touch: `format/**`, `repo/**`
- Context: BR-02. Valid structures outside the rules, such as an attribute list on `$Bitmap`, also give the fallback (A-01).
- Acceptance criteria (verifiable):
  - [ ] AC-10 `doubtful_ntfs_metadata_means_all_used`: one row per item of BR-02; each returns "all used" and asserts its reason. The unchanged base volume returns its bitmap, so no row passes by accident.
  - [ ] Rows include: sector size mismatch, bad cluster size, volume above its partition, record 6 unused or failing fixup, data resident, compressed, sparse or encrypted, run outside the volume, short valid length, each of the three self-check clusters unmarked, attribute list.
  - [ ] A read error in any row stays `Source`, not a fallback.
  - [ ] F1 to F6 still give their clusters.
- Verification: GATE; `cargo test --locked -p skugga-engine --test ntfs_doubt --test ntfs_allocation`
- Gate: host    Risk/notes: all checks finish before "used ranges" is returned.

#### T-22 — A volume not closed cleanly is stored in full          [x] done
- Type: slice
- Requirements: FR-11, FR-12, BR-03, BR-06
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — a wrong "clean" loses data silently
- Depends on: T-21
- Files owned (may modify): `engine/src/probe*`, `engine/src/ntfs/{record,runlist,volume,logfile}*`, `engine/tests/ntfs_clean.rs`, `engine/tests/support/**`, `docs/architecture.md` (section 4)     Must not touch: `format/**`, `repo/**`
- Context: dirty flag in `$Volume` and both restart pages of `$LogFile`. Stricter than ntfs-3g on purpose. `hiberfil.sys` is not examined.
- Acceptance criteria (verifiable):
  - [ ] AC-11 `unclean_ntfs_volume_means_all_used`: every row of the spec table; the first three return the clusters of `$Bitmap`, all others "all used" with that reason.
  - [ ] Equal `current_lsn` takes the first page; offsets or lengths outside a page mean not clean.
  - [ ] An empty log is checked over its whole length in fixed-size pieces; NFR-01 still holds.
  - [ ] A read error in `$Volume` or `$LogFile` gives `Source`.
  - [ ] F1 to F6 are clean and still give their clusters.
- Verification: GATE; `cargo test --locked -p skugga-engine --test ntfs_clean --test ntfs_allocation --test ntfs_memory`
- Gate: host    Risk/notes: that Windows always leaves one of these signs is unverified until M3.

#### T-23 — Arbitrary disk bytes never panic; fuzz targets for GPT and NTFS          [x] done
- Type: security
- Requirements: FR-17, NFR-02
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D2 — the fuzz harness and property patterns exist
- Depends on: T-18, T-22
- Files owned (may modify): `engine/tests/disk_never_panic.rs`, `engine/tests/support/**`, `fuzz/**`, `format/src/**` and `engine/src/**` (fixes and regression tests only), `docs/test-plan.md` (section 4)     Must not touch: `repo/src/**`
- Context: test plan section 4. New targets `fuzz_gpt`, `fuzz_ntfs_boot`, `fuzz_ntfs_bitmap` (also `$MFT`, `$Volume`, `$LogFile` records), each with a mode that corrects checksums or fixups. `fuzz_manifest` gets a mode that also corrects the GPT CRCs inside the raw extents, or it never gets past BR-04.
- Acceptance criteria (verifiable):
  - [ ] AC-17 `arbitrary_disk_bytes_never_panic` (property): arbitrary bytes, and valid images with random changes and corrected checksums, give a layout, a fallback or a typed error.
  - [ ] All ten targets build; the new and changed ones run 60 s without a finding and show accepted inputs in the checksum mode.
  - [ ] Seeds for the new targets come from the test builders or fixtures.
- Verification: GATE; `cargo test --locked -p skugga-engine --test disk_never_panic`; `cargo +nightly fuzz build`; `cargo +nightly fuzz run <target> -- -max_total_time=60`
- Gate: host    Risk/notes: every crash gets a regression test.

#### T-24 — 30-minute fuzz runs and close          [x] done
- Type: security
- Requirements: NFR-02, NFR-03, NFR-04
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D2 — runs and inspections; findings may need a fix
- Depends on: T-23
- Files owned (may modify): `fuzz/**`, `crates/*/src/**` and `crates/*/tests/**` (fixes and regression tests only, not `tests/data/**`)     Must not touch: `reqs/**`, `docs/**`
- Context: NFR-02 names five targets. All ten run, because the M1 runs predate the last parser change (spec Risks).
- Acceptance criteria (verifiable):
  - [ ] All ten targets run 1800 s without a finding, seeded corpora; each final libFuzzer line is reported. A target not run is NOT VERIFIED.
  - [ ] A crash gets a regression test, and its target reruns for the full 1800 s, as do targets sharing the changed parser.
  - [ ] NFR-03: the parsers contain no `unsafe`, file access or OS `cfg`.
  - [ ] NFR-04: fixtures at most 5 MiB; `cargo test` passes offline without a container or NTFS tool; its run time is reported.
  - [ ] Linux is reported as NOT VERIFIED unless the host was used.
- Verification: GATE; for each target `cargo +nightly fuzz run <target> -- -max_total_time=1800` (background, up to 10 in parallel); `time cargo test --locked --offline`; `grep -rnE "unsafe |std::(fs|os|net)|cfg\((windows|unix|target_os)" crates/skugga-format/src crates/skugga-engine/src` prints nothing; `du -sk crates/skugga-engine/tests/data/ntfs`
- Gate: host    Risk/notes: about five CPU hours of fuzzing.

### Traceability
| Requirement | Tasks | Verified by (test/procedure) |
|---|---|---|
| FR-01 | T-13 | AC-01 |
| FR-02 | T-13 | AC-02 |
| FR-03 | T-15 | AC-03 |
| FR-04 | T-15 | AC-04, AC-05 |
| FR-05 | T-15 | AC-06 |
| FR-06 | T-13 | AC-07 |
| FR-07 | T-19, T-20 | AC-08 |
| FR-08 | T-20 | AC-08 |
| FR-09 | T-20 | AC-09 |
| FR-10 | T-21 | AC-10 |
| FR-11 | T-22 | AC-11 |
| FR-12 | T-20, T-21, T-22 | AC-12 |
| FR-13 | T-19 | AC-13 |
| FR-14 | T-16 | AC-14 |
| FR-15 | T-17, T-18 | AC-15 |
| FR-16 | T-16 | AC-16 |
| FR-17 | T-23 | AC-17 |
| BR-01, BR-05 | T-15 | AC-04, AC-06 |
| BR-02 | T-21 | AC-10 |
| BR-03, BR-06 | T-22 | AC-11 |
| BR-04 | T-18 | AC-15 |
| NFR-01 | T-20, T-22 | `allocation_memory_is_bounded` |
| NFR-02 | T-23, T-24 | fuzz log |
| NFR-03 | T-24 | forbid attribute, grep |
| NFR-04 | T-14, T-24 | size check, offline test run |

| Acceptance criteria | Task |
|---|---|
| AC-01, 02, 07 | T-13 |
| AC-03, 04, 05, 06 | T-15 |
| AC-14, 16 | T-16 |
| AC-15 | T-18 |
| AC-13 | T-19 |
| AC-08, 09, 12 | T-20 |
| AC-10 | T-21 |
| AC-11 | T-22 |
| AC-17 | T-23 |

### What the other milestone 2 specs take from this one (not planned yet)
- [image-backup](reqs/image-backup.md): the `skugga-engine` crate, `BlockSource` and `Error`; disk layout, raw extents and `InvalidTable`; the piecewise allocation query (region bitmaps) and fallback reasons (warnings); BitLocker detection (`EncryptedVolume`); source kind 3, consistency 4 and the all-sectors rule; F1 to F6 and the GPT builder for its AC-01.
- [image-restore](reqs/image-restore.md): BR-04 in manifest parsing (its FR-06) and the region map rules (FR-07); the raw extents as the tables to write; the GPT parser to show that an incomplete target has no valid GPT. Its AC-06 must assemble the contradicting manifest byte by byte, since `Manifest::new` now refuses to build one. Also needs image-backup.
- [repository-maintenance](reqs/repository-maintenance.md): verify inherits BR-04 and the all-sectors rule (its FR-02); older backups with placeholder tables show up as damaged and can be forgotten; its "ten fuzz targets" are the seven of M1 and the three added here. Needs image-backup.

### Task status log   (orchestrator updates checkboxes; never delete history)
- 2026-12-23: plan created, T-13 to T-24, all todo.
- 2026-12-24: note for image-backup from T-21: only Allocation::read reports why an NTFS volume with impossible sizes is stored in full; call it for every partition.
- 2026-12-24: T-24: all ten fuzz targets ran 1800 s with no finding; cargo test --offline passed in 77 s; fixtures 968 KiB; Linux not verified.
- 2026-12-24: user approved that a volume with the "chkdsk underway" flag (0x4000) is stored in full (BR-03).

### Metrics (disk-layout)
started: 2026-12-23 | finished: 2026-12-24 | size: feature | difficulty: D3
dispatches: implementer 10, task-planner 1, requirements 2 (resumed), qa-verifier 1, code-reviewer 1, security-auditor 1 | self-implemented: T-24 close-out, two test fixes
gate reds: 2 | escalations: none | review findings: 0 blockers, 2 majors (both fixed: test gap, chkdsk-underway flag), 7 minors/low/nits
spec rounds: 2 | tokens: n/a

---

## Plan: Back up a raw disk image into a repository          spec: reqs/image-backup.md   planned: 2026-12-24   status: planned

Milestone 2, part 2 of 4. Design: [architecture](docs/architecture.md) (sections 2 to 7, 11, 13), [format](docs/format.md) (sections 2, 8, 9), [test plan](docs/test-plan.md) (sections 3, 5). Engineer for every task: `implementer`. Task ids continue.

### Assumptions / open risks

Where the spec and the code do not meet (resolved by the plan; change here if wrong)
- A20 BR-01 gives an NTFS volume without trusted data the file system NTFS and a fallback warning. `FileSystem::probe` calls an NTFS boot sector with impossible sizes `Unknown`, and `Allocation::read` returns `AllUsed` for that and for non-NTFS alike, told apart only by the reason text. Backup calls `Allocation::read` for every partition that is stored, and T-28 makes the difference a matter of type in `engine/src/probe.rs`.
- A21 "Reused" means stored before this run. `Session::contains` also counts blobs of the running session, so T-29 adds a query to `skugga-repo`. A reused chunk is counted each time a stream refers to such a blob. A second occurrence of a chunk that this run stored is counted neither as new nor as reused, so a first backup reports 0 reused (AC-19).
- A22 FR-16 tells the user to run `skugga verify`, which does not exist until [repository-maintenance](reqs/repository-maintenance.md). Until then the CLI prints the text, and the command is a usage error (exit 2).

Gaps in the spec, filled by assumption
- A23 Exit codes BR-03 does not name: `NotARepository` is 3 (missing repository data), `NotEmpty` at `init` is 2, `Unsupported` is 1. `list` with a damaged manifest prints the valid ones and exits 3; if the only damaged entries are of a newer version or unreadable, 1.
- A24 Statistics "used" is the bytes of used units in stored streams. New bytes raw and stored include map blobs, as `SessionReport` counts them. The duration ends just before the commit, so that report and manifest agree (AC-06).
- A25 Progress total is the length of all stored partitions; unused chunks count as done. A cancel has no effect once publishing the manifest has begun.
- A26 The source path is checked with `metadata` before it is opened and again on the open handle. A path swapped to a FIFO between the two would block; closing that needs an OS-specific open flag, which the engine does not have.
- A27 Source failures are `Source{offset, source}` as architecture section 6 has it. A source that changed gives offset 0 (or the offset of the failed read) with a cause that says to unmount the image.

Risks
- NFR-01 is measured with a counting allocator, which does not see memory that the C code of zstd allocates. T-32 also records the maximum resident size. The test needs about 4 GiB of free temporary disk.
- `clippy.toml` allows 4 arguments, so progress sink and cancel token are passed together in one struct.
- A file written within one timestamp tick keeps its modification time (Linux). Tests set an old time first. A mounted image can change unnoticed (spec Risks).
- The VSS and bitmap-on-snapshot spike that the spec lists as a prerequisite has not run and needs approval for the VM tools. `BlockSource` and `Allocation` may change in M3.
- Linux: NOT VERIFIED until the SSH name of the host is known (Q4).

### Code that changes outside the new modules
| Where | Change | Task |
|---|---|---|
| `engine/Cargo.toml`, `Cargo.lock`, `fuzz/Cargo.lock` | Engine depends on `skugga-repo` and `crossbeam-channel` | T-25 |
| `engine/src/{error,source,lib}.rs` | Remaining error variants; `BlockSource` can report that it changed | T-25 |
| `engine/src/probe.rs`, `fuzz/fuzz_targets/**` if they match on it | A20 | T-28 |
| `repo/src/{session,mem_index}*` | A21 | T-29 |
| Workspace `Cargo.toml` | Member `skugga-cli`, dependency `clap` | T-33 |

### Definition of Done (all tasks)
- Code formatted, linted and builds; task acceptance tests written first and passing, with exactly the test names in the spec; unit tests for new logic; no skipped or weakened tests; no new warnings; docs updated; no secrets; no commits unless the user allows them.
- Functions at most 40 lines, files at most 400 lines, new test files included.
- The program writes only to regular files and repository directories, never to a device node. The source is opened read-only, in `engine/src/image.rs` only.
- **GATE** (run from the repository root after every task):
  `cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`
  (T-25 and T-33 add dependencies, so their first build runs without `--locked`.)
- A named test that does not appear in the test output counts as a failure.
- All tasks must not touch `reqs/**`, or `docs/**` and `crates/skugga-format/**` unless listed as owned.
- Paths below: `repo/`, `engine/`, `cli/` mean `crates/skugga-repo/`, `crates/skugga-engine/`, `crates/skugga-cli/`.

### Execution order
Walking skeleton: T-25. Parallel groups: none; run T-25 to T-35 in id order (the engine tasks share the backup modules).
Critical path: T-25 -> T-26 -> T-27 -> T-28 -> T-29 -> T-30 -> T-31 -> T-33 -> T-34 -> T-35.
With commits and worktrees, T-32 may run beside T-33 (disjoint files).

### Tasks

#### T-25 — Walking skeleton: back up an image whose partitions are read in full          [x] done
- Type: skeleton
- Requirements: FR-01, FR-12, BR-02, NFR-04
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — fixes the public API of the engine and writes real backups from untrusted input
- Depends on: none
- Files owned (may modify): `Cargo.lock`, `fuzz/Cargo.lock`, `engine/Cargo.toml`, `engine/src/{lib,error,source,image,report,progress}.rs`, `engine/src/backup*`, `engine/tests/backup_skeleton.rs`, `engine/tests/support/{backup_content,images}.rs`     Must not touch: `repo/src/**`, `fuzz/fuzz_targets/**`
- Context: proves the whole path (image file, GPT, chunks, session, manifest, read back) with one thread and every partition treated as "anything else". Architecture sections 4 to 6.
- Setup:
  - `ImageFile::open` refuses anything but a regular file and opens read-only. `backup` takes a `&dyn BlockSource`, so that tests can inject sources. The calling thread is the only reader.
  - `Error` gets `Cancelled`, `Locked`, `StorageFull`, `Storage`, `Corrupt`, `Missing`, `EncryptedVolume` (with the partition number), converted from the repository error.
  - `Report`: backup id, used bytes, new and reused chunks, new bytes raw and stored, duration, bytes outside partitions, warnings. Fields that later tasks fill are zero or empty.
  - The content helper uses manifest, region maps and blobs only. It includes `format/tests/support/gpt_builder.rs` by path.
- Acceptance criteria (verifiable):
  - [ ] AC-04 `zero_chunks_store_no_data`: an all-zero partition of unknown type gives 0 new data blobs.
  - [ ] AC-06 `backup_records_image_source`: source kind 3, stored streams have consistency 4, statistics equal the report (A24).
  - [ ] Two unknown partitions, one with a length that is no multiple of the chunk size, read back equal to the image; content "all sectors", unit 4096, encryption unknown.
  - [ ] A device path (`/dev/null`) and a directory give `InvalidArgument` and nothing is read.
  - [ ] A source that disk-layout refuses returns that error, and no writer lock was taken.
- Verification: GATE; `cargo test --locked -p skugga-engine --test backup_skeleton`; `cargo +nightly fuzz build`
- Gate: host    Risk/notes: manifest label and sector size come from the options; label above 1 KiB is `InvalidArgument` before a session starts.

#### T-26 — Parallel pipeline with the same result for any thread count          [x] done
- Type: slice
- Requirements: FR-01, FR-07
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — concurrency, ordering and shutdown on failure
- Depends on: T-25
- Files owned (may modify): `engine/src/backup*`, `engine/src/report.rs`, `engine/tests/{backup_threads,backup_failures}.rs`, `engine/tests/support/**`     Must not touch: `repo/**`
- Context: architecture section 5: reader, N workers, one writer, bounded `crossbeam-channel` queues, a buffer pool and an "in flight" set. Workers ask `Session::contains` through a mutex, as `repo/tests/parallel_put.rs` does. Done early, so that later rules are built on the final structure.
- Acceptance criteria (verifiable):
  - [ ] AC-10 `result_is_independent_of_thread_count`: 1, 2 and 16 workers, separate repositories: equal map ids and no data blob stored twice (with repeated chunks in the image).
  - [ ] AC-15 `failed_backup_joins_threads_and_keeps_earlier_backups`: source read error, full repository and vanished one (FaultStorage from `repo/tests/common`), each mid-run, give `Source`, `StorageFull`, `Storage` within 10 s; the earlier backup has its full content.
  - [ ] A panic-free shutdown when the writer fails while the reader waits for a buffer (1 worker, smallest pool).
- Verification: GATE; `cargo test --locked -p skugga-engine --test backup_threads --test backup_failures`
- Gate: host    Risk/notes: scoped threads, so that no call returns before all are joined. The first error wins.

#### T-27 — Store only used units of NTFS; fallback and reserved partitions          [x] done
- Type: slice
- Requirements: FR-01, FR-04, FR-05, BR-01
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — a wrong unit map loses data silently
- Depends on: T-26
- Files owned (may modify): `engine/src/backup*`, `engine/src/report.rs`, `engine/tests/{backup_content,backup_random}.rs`, `engine/tests/support/**`     Must not touch: `engine/src/{probe.rs,ntfs/**}`, `repo/**`, `engine/tests/data/**`
- Context: `Allocation::read` for every stored partition, before the session starts. `UsedClusters::within` has **no window cap**: call it for one region at a time, never for a whole partition. Region starts are multiples of 8 clusters. The reserved partition (type GUID E3C9E316-0B5C-4DB8-817D-F92DF00215AE) is recorded as not stored.
- Acceptance criteria (verifiable):
  - [ ] AC-01 `backup_holds_all_used_units`: F1 to F6, each with an EFI and a reserved partition; used units equal the image according to the committed `.bitmap` references (not the engine's parser), unused units read as zero, content, file system and encryption codes follow BR-01.
  - [ ] AC-02 `random_layouts_back_up_correctly` (property): random partitions, cluster sizes 512 B to 2 MiB, bitmaps and chunk sizes; used units equal the image.
  - [ ] AC-03 `fallback_stores_all_sectors_with_warning`: a dirty NTFS volume is stored in full with unit 4096; the report names partition and reason.
  - [ ] A chunk with no used unit is not read and is recorded as unused; unused units are zeroed before hashing.
  - [ ] No call of `within` asks for more than one region (asserted by a test).
- Verification: GATE; `cargo test --locked -p skugga-engine --test backup_content --test backup_random`
- Gate: host    Risk/notes: keep the property test small enough for NFR-02.

#### T-28 — Refuse BitLocker; report every warning and the bytes outside partitions          [x] done
- Type: slice
- Requirements: FR-09, FR-12, FR-13, BR-01
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D2 — new cases over the existing probe and report
- Depends on: T-27
- Files owned (may modify): `engine/src/probe.rs`, `engine/src/backup*`, `engine/src/report.rs`, `engine/tests/{backup_refusals,backup_report}.rs`, `engine/tests/support/**`, `engine/tests/{ntfs_detect,disk_never_panic}.rs` (only where A20 changes a type), `fuzz/fuzz_targets/**` (same)     Must not touch: `engine/src/ntfs/**`, `repo/**`
- Context: all partitions are probed before the session starts. A20 applies. A damaged index (`Session::damaged_indexes`) is a warning.
- Acceptance criteria (verifiable):
  - [ ] AC-13 `encrypted_partition_is_refused`: `EncryptedVolume` names the partition and no pack was written, also when it is the last partition.
  - [ ] AC-17 `reports_bytes_outside_partitions`: an image with 3 MiB between partitions counts them; tables and partitions are not counted.
  - [ ] An NTFS boot sector with impossible sizes is stored in full as file system NTFS, with a warning that carries the reason of `Allocation::read`. A non-NTFS partition gives no warning.
  - [ ] With one damaged index file the backup succeeds and a warning names the file.
- Verification: GATE; `cargo test --locked -p skugga-engine --test backup_refusals --test backup_report --test ntfs_detect`; `cargo +nightly fuzz build`
- Gate: host    Risk/notes: existing assertions change type only; none is dropped.

#### T-29 — Second runs store only what changed          [x] done
- Type: slice
- Requirements: FR-05, FR-06, FR-12
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D2 — small query on the index, the rest is tests over the finished pipeline
- Depends on: T-28
- Files owned (may modify): `repo/src/{session,mem_index}*`, `repo/tests/stored_before.rs`, `engine/src/backup*`, `engine/src/report.rs`, `engine/tests/backup_incremental.rs`, `engine/tests/support/**`     Must not touch: `repo/src/{commit,pack_writer,storage,reader}*`
- Context: A21. The index entry must not grow (repository-core NFR-01).
- Acceptance criteria (verifiable):
  - [ ] AC-07 `unchanged_image_stores_nothing_new`: 0 new data and 0 new map blobs; both backups have the full content.
  - [ ] AC-08 `changed_chunks_bound_new_data` (property): k changed used chunks give at most k new data and k new map blobs; the first backup keeps its content.
  - [ ] AC-09 `changes_in_free_space_store_nothing`: only unused clusters changed gives 0 new data blobs.
  - [ ] The new query is false for a blob stored by the running session and true for one committed earlier. A first backup with repeated chunks reports 0 reused; the second reports the number of its data chunk references.
- Verification: GATE; `cargo test --locked -p skugga-repo --test stored_before --test index_memory`; `cargo test --locked -p skugga-engine --test backup_incremental`
- Gate: host    Risk/notes: none.

#### T-30 — Cancel and progress          [x] done
- Type: slice
- Requirements: FR-10, FR-11
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — cancellation across blocked queues, and ordering against the commit
- Depends on: T-29
- Files owned (may modify): `engine/src/progress.rs`, `engine/src/backup*`, `engine/tests/{backup_cancel,backup_progress}.rs`, `engine/tests/support/**`     Must not touch: `repo/**`
- Context: architecture section 6. Cancel is checked per chunk and passed to `put_record` and `commit`. At most 10 events a second; the final event of each phase is always sent.
- Acceptance criteria (verifiable):
  - [ ] AC-14 `cancelled_backup_leaves_no_trace_in_list`: cancel at 20 random points of the run (a source wrapper cancels after a random number of bytes, which does not depend on how often events arrive; one more row cancels on the last event before the commit). Each returns `Cancelled`, all threads have ended, the list is unchanged. The seed is printed.
  - [ ] AC-16 `progress_is_monotonic_and_rate_limited`: a run slowed to at least 1 s: bytes done never decrease, the last equals the total, no second has more than 10 events besides the final one of each phase.
  - [ ] Events carry phase, bytes done, bytes total and new bytes stored.
- Verification: GATE; `cargo test --locked -p skugga-engine --test backup_cancel --test backup_progress`
- Gate: host    Risk/notes: an event after the commit point must not be able to turn a success into `Cancelled` (A25).

#### T-31 — The source is a regular file, unchanged and never modified          [x] done
- Type: security
- Requirements: FR-02, FR-03, FR-08, NFR-04
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — untrusted paths, device nodes, and a change that must not yield a backup
- Depends on: T-30
- Files owned (may modify): `engine/src/{image,source}.rs`, `engine/src/backup*`, `engine/tests/{backup_source,backup_changed}.rs`, `engine/tests/support/**`     Must not touch: `repo/**`
- Context: size and modification time are taken at open and compared before the commit, and after a failed read. A26 and A27 apply.
- Acceptance criteria (verifiable):
  - [ ] AC-05 `source_is_never_modified`: a mode 0400 image keeps its bytes and modification time.
  - [ ] AC-11 `refuses_source_that_is_not_a_regular_file`: `/dev/zero`, a FIFO without a writer, a socket and a directory each give `InvalidArgument` within 1 s; no session was started. Each case runs with a timeout.
  - [ ] AC-12 `changed_source_creates_no_backup`: written to during the run, and truncated: `Source` with a cause that says to unmount the image; the list is unchanged. Also an image that grew.
  - [ ] A link to a regular file is followed; a link to a device is refused.
- Verification: GATE; `cargo test --locked -p skugga-engine --test backup_source --test backup_changed`; `grep -rnE "File::|OpenOptions|\bfs::" crates/skugga-engine/src` names `image.rs` only
- Gate: host    Risk/notes: tests only read device nodes' metadata and never open them for writing. The socket path must be short (macOS limit of about 100 bytes); `mkfifo` is run as a command.

#### T-32 — Memory stays bounded at any chunk size          [x] done
- Type: slice
- Requirements: NFR-01
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D3 — a hard memory limit across threads
- Depends on: T-31
- Files owned (may modify): `engine/src/backup*`, `engine/tests/backup_memory.rs`     Must not touch: `repo/src/**`
- Context: the buffer pool is sized in bytes, not chunks (spec Risks). Own test binary with `repo/tests/support/counting_alloc.rs`, included by path.
- Acceptance criteria (verifiable):
  - [ ] A synthetic 4 GiB image of distinct, incompressible chunks (generated on the fly), chunk sizes 256 KiB and 4 MiB, 16 workers: peak heap at most 512 MiB plus 64 bytes per indexed blob. Peak and run time are printed.
  - [ ] Queued compressed records are part of the bound.
- Verification: GATE; `cargo test --locked -p skugga-engine --test backup_memory -- --nocapture`; `/usr/bin/time -l` on the built test binary, maximum resident size reported
- Gate: host    Risk/notes: generate chunks by copying a block and stamping a counter, or the unoptimised test is too slow. About 4 GiB of temporary disk, removed afterwards.

#### T-33 — CLI: init, backup and list          [x] done
- Type: slice
- Requirements: FR-14, FR-15, FR-17, FR-19, BR-04
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D2 — thin binary over finished APIs
- Depends on: T-31
- Files owned (may modify): `Cargo.toml`, `Cargo.lock`, `cli/**`     Must not touch: `engine/**`, `repo/**`
- Context: binary `skugga`, dependency `clap`, no backup logic. Inputs table of the spec. Results to stdout; progress, warnings and errors to stderr. All text from images and repositories goes through one escaping function. UTC formatting is written by hand (no new dependency).
- Acceptance criteria (verifiable):
  - [ ] AC-18 `cli_init_backup_list`: `init`, `backup`, `list` each exit 0 and `list` shows the id that `backup` printed.
  - [ ] AC-21 `cli_escapes_control_characters`: a label with escape sequences and a line break; no byte below 0x20 but the list's line ends, no 0x7F and no U+0080 to U+009F. The same holds for error and warning output.
  - [ ] `list` shows id, UTC time, label, source kind and disk size, and each damaged backup with file name and cause.
  - [ ] The default label is the file name; `--sector-size` and `--chunk-size` work, and an invalid value exits 2.
  - [ ] The report shows every field of FR-12 and FR-13, with all warnings.
- Verification: GATE; `cargo test --locked -p skugga-cli --test cli_basic --test cli_escape`
- Gate: host    Risk/notes: `clap` may need network on first build.

#### T-34 — CLI: reused chunks, exit codes and damaged images          [x] done
- Type: slice
- Requirements: FR-16, FR-18, BR-03
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D2 — mapping and text over T-33
- Depends on: T-33
- Files owned (may modify): `cli/**`     Must not touch: `engine/**`, `repo/**`
- Context: BR-03, A22, A23.
- Acceptance criteria (verifiable):
  - [ ] AC-19 `cli_says_reused_chunks_were_not_read`: a second backup prints the number of reused chunks, that they were **not** read again, and `skugga verify`; the first backup into a new repository prints none of it.
  - [ ] AC-20 `cli_exit_codes`: success 0, missing image 1, unknown option 2, damaged manifest at `list` 3, locked repository 4 (the test holds a session).
  - [ ] AC-22 `cli_refuses_damaged_image`: damaged primary table, cut-off image and MBR disk exit 1, stderr names the table or the kind of disk, no pack was written.
  - [ ] An unit test maps every error variant to its code (A23).
- Verification: GATE; `cargo test --locked -p skugga-cli`
- Gate: host    Risk/notes: none.

#### T-35 — Chunk size measurement, documents and close          [x] done
- Type: docs
- Requirements: FR-20, NFR-02, NFR-03, NFR-04
- Agent: implementer    Priority: P1    Size: M    Parallel group: -
- Difficulty: D2 — measurement script and required document changes
- Depends on: T-32, T-34
- Files owned (may modify): `engine/examples/chunk_sizes.rs`, `docs/format.md` (section 2), `docs/architecture.md` (sections 3, 6, 11)     Must not touch: `crates/*/src/**`, `reqs/**`
- Context: spec "Required document changes" and NFR-03. The measurement uses a synthetic image of stated size and content mix, and writes temporary regular files only.
- Acceptance criteria (verifiable):
  - [ ] For 64 KiB, 256 KiB and 1 MiB: index bytes, stored bytes and run time, for a first run and after 1 % random 4 KiB changes (release build). The table and how the image is made are in format.md section 2, marked as synthetic, to be repeated on a real volume in M3.
  - [ ] architecture.md: fake `SnapshotProvider` moves to M3; `InvalidArgument` covers sources that are not regular files; exit codes; a BitLocker partition in an image is refused.
  - [ ] NFR-02: `time cargo test --locked --offline` passes within 10 minutes on the Mac; the time is reported. Linux is reported as NOT VERIFIED unless the host was used.
  - [ ] NFR-04: only `image.rs` opens files in the engine.
- Verification: GATE; `cargo run --release --locked -p skugga-engine --example chunk_sizes`; `time cargo test --locked --offline`; `grep -rnE "File::|OpenOptions|\bfs::" crates/skugga-engine/src`
- Gate: host    Risk/notes: figures compare designs only (test plan section 8).

### Traceability
| Requirement | Tasks | Verified by (test/procedure) |
|---|---|---|
| FR-01 | T-25, T-26, T-27 | AC-01, AC-02, AC-15 |
| FR-02 | T-25, T-31 | AC-11 |
| FR-03 | T-31 | AC-05 |
| FR-04 | T-27 | AC-01, AC-03, AC-04 |
| FR-05 | T-27, T-29 | AC-01, AC-09 |
| FR-06 | T-29 | AC-07, AC-08 |
| FR-07 | T-26 | AC-10 |
| FR-08 | T-31 | AC-12 |
| FR-09 | T-28 | AC-13 |
| FR-10 | T-30 | AC-14 |
| FR-11 | T-30 | AC-16 |
| FR-12 | T-25, T-28, T-29 | AC-06 |
| FR-13 | T-28 | AC-17 |
| FR-14, FR-15, FR-17 | T-33 | AC-18, `list` criterion |
| FR-16 | T-34 | AC-19 |
| FR-18 | T-34 | AC-20, AC-22 |
| FR-19 | T-33 | AC-21 |
| FR-20 | T-35 | table in format.md |
| BR-01 | T-27, T-28 | AC-01, AC-03, AC-13 |
| BR-02 | T-25 | AC-04 |
| BR-03 | T-34 | AC-20 |
| BR-04 | T-33 | AC-18, AC-19 (streams asserted) |
| NFR-01 | T-32 | 4 GiB memory test |
| NFR-02 | T-35 | timed test run; Linux NOT VERIFIED |
| NFR-03 | T-35 | table in format.md |
| NFR-04 | T-25, T-31, T-35 | grep inspection |

| Acceptance criteria | Task |
|---|---|
| AC-04, 06 | T-25 |
| AC-10, 15 | T-26 |
| AC-01, 02, 03 | T-27 |
| AC-13, 17 | T-28 |
| AC-07, 08, 09 | T-29 |
| AC-14, 16 | T-30 |
| AC-05, 11, 12 | T-31 |
| AC-18, 21 | T-33 |
| AC-19, 20, 22 | T-34 |

### Task status log   (orchestrator updates checkboxes; never delete history)
- 2026-12-24: plan created, T-25 to T-35, all todo.
- 2026-12-24: user approved the plan, with a local commit after each task.
- 2026-12-24: final review done. Fixed: source in `<repo>/tmp/` was deleted (path and inode check), lock release race, "cannot back up" for a backup that exists, `init` on a file exit 2.
- 2026-12-24: open, not fixed: `clear_tmp` removes any name (AC-21 of repository-core); unaligned truncated image is `Unsupported`, AC-22 expects a named table; bidi characters unescaped in CLI output; FIFO `repo.cfg` hangs; manifest size limit checked only at commit; planning not cancellable; `list` reads manifests twice without the readers lock. Windows file identity: M3.

### Metrics (image-backup)
started: 2026-12-24 | finished: 2026-12-24 | size: feature | difficulty: D3
dispatches: about 25 (implementer 11 tasks plus resumes and 1 fix run, task-planner 1, qa-verifier per task plus 1, code-reviewer 1, security-auditor 2) | self-implemented tasks: 0 (small test and doc fixes only)
gate reds: 0 at task gates | escalations: none | review findings: 0 blockers, 0 majors, 2 medium fixed, minors listed above
spec rounds: 1 | tokens: n/a

---

## Plan: Restore a backup to a raw image file          spec: reqs/image-restore.md   planned: 2026-12-24   status: planned

Milestone 2, part 3 of 4. Design: [architecture](docs/architecture.md) (sections 3, 4, 6, 7, 9), [format](docs/format.md) (sections 8, 9), [test plan](docs/test-plan.md) (sections 3, 5). Engineer for every task: `implementer`. Task ids continue.

### Assumptions / open risks

Where the spec and the code do not meet (resolved by the plan; change here if wrong)
- A28 "Reported as incomplete" (FR-15) needs a form. The engine error gets `IncompleteTarget{source: Box<Error>}`, like `Unverified`. It wraps the cause as soon as the target was first modified. Where an acceptance criterion says that `Corrupt`, `Target` or `Cancelled` is returned after that point, it is the cause inside. An error without the wrapper means that the target is untouched (FR-22).
- A29 `InvalidArgument` holds a fixed text and cannot list matches. The prefix is therefore resolved from the file names in `manifests/`, and the CLI has its own failures for an unknown and an ambiguous prefix (exit 2). Damaged backups count as matches; restoring one gives `Corrupt` (exit 3). Upper-case digits are accepted.
- A30 `BlockTarget` in architecture section 3 has only `write_at` and `flush` on top of `BlockSource`. Restore needs separate steps to discard (create or truncate), set the length, write and flush, and never reads. The trait gets these four and does not extend `BlockSource`. Separate steps let AC-14 stop between discarding and setting the length.
- A31 BR-05 compares the parents of the target with the repository directory only. That misses a repository subdirectory that is a link or is mounted elsewhere, and a mounted or `/dev/fd` path to a single pack; image-backup had this problem with `tmp/`. The plan is stricter: each parent is compared with the repository directory **and each of its subdirectories**, and an existing target is compared, by its open handle, with every file in the repository.
- A32 BR-01 wants the link check on the handle, but an opened link no longer shows. It is made with an open flag that refuses links (`O_NOFOLLOW`). `O_NONBLOCK` is added against a FIFO that appears after the first look. `std` exports neither, so the values stand in a `cfg(unix)` module, as in `repo/src/storage/local/platform.rs`. No new dependency.
- A33 File identity and link count need Unix. On other systems, restoring to a file returns `Unsupported` until M3, instead of running with weaker checks.
- A34 The order at the end is: flush, backup table, flush, primary table, flush. The flush between the tables was added after the milestone review, so that a power failure cannot keep the primary table and lose the backup table. Between the two table writes, a valid backup table can exist without a primary one. AC-14 allows that; FR-15 speaks of the time before the tables.

Gaps in the spec, filled by assumption
- A35 `Target{offset, source}` gives the start of the failed write, and 0 for opening, discarding, setting the length and flushing. A parent directory that does not exist is `InvalidArgument`.
- A36 "Bytes written" counts data chunks and both tables, not zero or unused chunks. The duration covers the whole call.
- A37 Two progress phases: checking and writing. Totals are the length of all stored partitions; unused and zero chunks count as done. Once the first table write has begun, a cancel has no effect (as A25).
- A38 Restore uses one thread. No requirement asks for more; parallel reading can follow if M3 measurements ask for it.
- A39 "Input" of a restore is the repository. The image a backup was made from is not recorded with its path, so replacing it with `--overwrite` is allowed and not noticed.

Risks
- The path is checked and then used by name, as `std` cannot open a file relative to an open directory. Someone who swaps the parent directory in between can move a **new** file elsewhere. It is created with `create_new`, so nothing existing is lost. An existing target is safe, because its path is compared with the open handle again before anything is discarded.
- Before T-38 and T-39, the engine can overwrite a target without all checks. The CLI command comes only in T-44, so no user can reach that state.
- AC-06 and the forged rows of AC-07 cannot be made through `Session::commit`, which refuses them. They need a manifest written by hand (`header::seal`, `Manifest::new`), with blobs stored by a session that commits something else.
- A flush is slow on macOS (`F_FULLFSYNC`), and AC-14 and AC-15 repeat many restores, so their images must be small.
- T-43 needs about 4 GiB of free temporary disk.
- Linux: NOT VERIFIED until the SSH name of the host is known (Q4). All tests are plain `cargo test` and need no change there.

### Code that changes outside the new modules
New modules: `engine/src/restore.rs` and `engine/src/restore/`, `engine/src/target.rs` (trait), `engine/src/target_file.rs` and `engine/src/target_file/` (the only writer).

| Where | Change | Task |
|---|---|---|
| `engine/src/{error,lib,report}.rs` | `Target`, `IncompleteTarget`, restore report, module docs | T-36 |
| `cli/src/failure.rs` | Exit codes of the new variants; its match is exhaustive, so the build breaks without it | T-36 |
| `repo/src/commit.rs`, `repo/src/reader.rs`, `repo/src/lib.rs`, new `repo/src/check.rs` | The check of maps and blobs moves out of `commit` and becomes usable for a restore, with other errors | T-39 |
| `engine/src/progress.rs`, `engine/src/backup.rs` (call only) | `Reporter` is fixed to `Phase::Store`; it gets the phase as an argument | T-41 |
| `engine/tests/backup_memory.rs` | Its synthetic source moves to `engine/tests/support/` | T-43 |
| `repo/src/list.rs` | Backup ids by prefix | T-44 |

### Definition of Done (all tasks)
- Code formatted, linted and builds; task acceptance tests written first and passing, with exactly the test names in the spec; unit tests for new logic; no skipped or weakened tests; no new warnings; docs updated; no secrets; one local commit per task only if the user's approval for the last plan is extended to this one.
- Functions at most 40 lines, files at most 400 lines, new test files included.
- **Only `engine/src/target_file*` opens a file for writing outside the repository, and it writes regular files only.** Nothing writes a device node or a physical disk. Tests write only in temporary directories; `/dev/null` is the only device they name, and only to see it refused.
- Tests compare images with a helper that shares no code with the restore.
- Platform-specific code is behind `cfg`. Tests run with plain `cargo test` on macOS and Linux, without root, network or extra tools. A test that cannot apply on a file system says so in its output.
- **GATE** (run from the repository root after every task):
  `cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`
- A named test that does not appear in the test output counts as a failure.
- No new dependency. All tasks must not touch `reqs/**`, or `docs/**`, `fuzz/**` and `crates/skugga-format/**` unless listed as owned.
- Paths below: `repo/`, `engine/`, `cli/` mean `crates/skugga-repo/`, `crates/skugga-engine/`, `crates/skugga-cli/`.

### Execution order
Walking skeleton: T-36. Parallel groups: none; run T-36 to T-45 in id order (the engine tasks share the restore modules).
Critical path: T-36 -> T-37 -> T-38 -> T-39 -> T-40 -> T-41 -> T-44 -> T-45.
With commits and worktrees, T-44 may run beside T-42 and T-43 (disjoint files).

**End-to-end tests are not part of this plan.** One task across backup, restore, verify and prune follows after [repository-maintenance](reqs/repository-maintenance.md) and is planned there. It runs the `skugga` binary, automated with `cargo test`, on macOS and Linux.

### Tasks

#### T-36 — Walking skeleton: restore a backup to a new file          [x] done
- Type: skeleton
- Requirements: FR-01, FR-02, FR-03, FR-14 (order), BR-02, BR-03
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — public API, and the first code that writes outside the repository from untrusted data
- Depends on: none
- Files owned (may modify): `engine/src/{lib,error,report,restore,target,target_file}.rs`, `engine/src/restore/**`, `engine/tests/restore_skeleton.rs`, `engine/tests/support/{restored_image,restore_run}.rs`, `cli/src/failure.rs`     Must not touch: `repo/**`, `engine/src/{backup*,image.rs}`
- Context: proves the whole path: reader lock, manifest, maps, blobs, sparse file, tables last. Architecture section 4, A28, A30, A34.
- Setup:
  - `restore` takes a `&mut dyn BlockTarget`, so that tests can inject targets. After setting the length, everything not yet written reads as zero; that is part of the trait's contract.
  - `TargetFile` can only create a new file in this task (`create_new`), and refuses an existing one with `InvalidArgument`.
  - The reader is opened **before** the manifest is read, so that nothing is removed in between, and lives until the end.
- Acceptance criteria (verifiable):
  - [ ] AC-01 `restored_image_equals_source`: F1 to F6 with an EFI and a reserved partition, as in AC-01 of image-backup: length, both tables and every used unit (from the committed `.bitmap` files) are equal, all else reads as zeros.
  - [ ] The target is created only when writing starts; a backup id that does not exist gives an error and no file.
  - [ ] A chunk whose content has another length than the chunk is never written, whatever the index says.
  - [ ] An existing file is refused and unchanged.
  - [ ] Exit codes: `Target` 1; `IncompleteTarget` that of its cause.
- Verification: GATE; `cargo test --locked -p skugga-engine --test restore_skeleton`
- Gate: host    Risk/notes: zero and unused chunks are skipped, not written.

#### T-37 — The target is a private regular file, checked on its handle          [x] done
- Type: security
- Requirements: FR-08, FR-09, FR-10, FR-13, FR-17, FR-21, BR-01, BR-04
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — untrusted paths, device nodes, and destroying an existing file
- Depends on: T-36
- Files owned (may modify): `engine/src/target_file.rs`, `engine/src/target_file/**`, `engine/src/restore.rs`, `engine/src/lib.rs` (doc), `engine/tests/restore_target.rs`, `engine/tests/support/**`     Must not touch: `repo/**`, `engine/src/{backup*,image.rs}`
- Context: A32, A33. Two steps: *open* looks at the path without following links, opens an existing regular file for writing **without truncating**, and checks type and link count on the handle. *Discard* truncates that same handle, or creates the file with `create_new`.
- Acceptance criteria (verifiable):
  - [ ] AC-08 `refuses_target_that_is_not_a_regular_file`: `/dev/null`, a FIFO without a reader, a socket and a directory give `InvalidArgument` within 1 s, each case with a timeout. A device is never opened.
  - [ ] AC-09 `refuses_linked_target`: links to a regular file, to `/dev/null` and to nothing; neither link nor destination changed or appeared.
  - [ ] AC-10 `existing_target_needs_overwrite`: refused and unchanged without the flag; with it, the restore succeeds also over an old file that is longer than the image.
  - [ ] AC-23 `refuses_target_with_several_hard_links`: a hard link to a pack, and a file linked twice elsewhere; both unchanged.
  - [ ] AC-18 `restored_file_is_private`: with umask 022 (set by a child process) a new file has mode 0600; an overwritten one keeps its mode.
  - [ ] The link count is checked again right before discarding. A file that appears at an absent target's path after the checks is refused and unchanged.
  - [ ] A missing parent directory, and paths ending in `..` or `/`, never lead to a write elsewhere.
- Verification: GATE; `cargo test --locked -p skugga-engine --test restore_target`
- Gate: host    Risk/notes: opening for writing must not change the file. The socket path must be short; `mkfifo` is run as a command.

#### T-38 — Never write into the repository          [x] done
- Type: security
- Requirements: FR-11, BR-05
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D3 — a missed alias destroys backups
- Depends on: T-37
- Files owned (may modify): `engine/src/target_file.rs`, `engine/src/target_file/**`, `engine/tests/restore_inside_repository.rs`, `engine/tests/support/**`     Must not touch: `repo/**`, `engine/src/{backup*,image.rs}`
- Context: A31. The repository path is a required argument of opening a target, so that no caller can leave the check out (for backups it is a separate call). Identity is device and inode; spelling never decides.
- Acceptance criteria (verifiable):
  - [ ] AC-11 `refuses_target_inside_repository`: a pack file, a new name in the repository and in `tmp/`, each also through `..` and through a linked parent directory; refused, and a listing of all repository files with their bytes is unchanged.
  - [ ] AC-22 `refuses_repository_path_in_other_case`: refused on APFS; on a case-sensitive file system the test prints that it did not apply.
  - [ ] A repository whose `packs` directory is a link to another place: a new name in that place is refused.
  - [ ] An open file that is a repository file is refused although its parents are not in the repository (unit test on the comparison, as a mount needs root).
  - [ ] The check of the parents runs again right before an absent target is created.
  - [ ] If any identity cannot be read, the target is refused.
  - [ ] A directory whose name only starts like that of the repository is accepted.
- Verification: GATE; `cargo test --locked -p skugga-engine --test restore_inside_repository`
- Gate: host    Risk/notes: comparing with every pack costs one `stat` each, only when an existing file is overwritten.

#### T-39 — Check the whole backup before the target is modified          [x] done
- Type: slice
- Requirements: FR-06, FR-07, FR-12, FR-22
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — forged repository content decides whether an existing file is destroyed
- Depends on: T-38
- Files owned (may modify): `repo/src/{check,commit,reader,lib}.rs`, `repo/tests/check_backup.rs`, `engine/src/restore.rs`, `engine/src/restore/**`, `engine/tests/restore_checks.rs`, `engine/tests/support/**`     Must not touch: `repo/src/{session,mem_index,pack_writer,storage}*`, `engine/src/{backup*,target_file*}`
- Context: `commit.rs` already checks maps, blobs and lengths, but privately and with `InvalidArgument`, which is right for a writer only. A reader gets `Corrupt` naming the pack, or `Missing`. repository-maintenance (verify) will use the same check.
- Acceptance criteria (verifiable):
  - [ ] AC-06 `contradicting_manifest_leaves_target_untouched`: a manifest with a correct checksum whose stream position differs from its GPT gives `Corrupt`; bytes and modification time of the target are unchanged.
  - [ ] AC-07 `missing_data_leaves_target_untouched`: a deleted pack, a truncated pack, a damaged map, an id that no index lists and a data blob shorter than its chunk, each with an existing and an absent target; each error names the object.
  - [ ] AC-12 `volume_backup_is_refused`: source kind 2 gives `Unsupported`, and no target exists.
  - [ ] With the readers lock held exclusively, `Locked` is returned and the target is untouched.
  - [ ] Existence, pack length, type and raw length must hold for the **same** copy of a blob; a good second copy is enough.
  - [ ] Packs are listed once; an intact backup costs no storage call per data blob (asserted with the log of `FaultStorage`).
  - [ ] The errors of `commit` are the same as before.
- Verification: GATE; `cargo test --locked -p skugga-repo --test check_backup --test commit --test damage`; `cargo test --locked -p skugga-engine --test restore_checks`
- Gate: host    Risk/notes: `BlobReader::expect_stored` asks the storage once per blob unless the packs were confirmed. See Risks for the forged rows.

#### T-40 — Tables last; an interrupted restore never looks complete          [x] done
- Type: slice
- Requirements: FR-04, FR-13, FR-14, FR-15, FR-16, FR-22, BR-02, BR-03
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — ordering of writes and flushes under failure
- Depends on: T-39
- Files owned (may modify): `engine/src/{restore,target,target_file}.rs`, `engine/src/restore/**`, `engine/src/target_file/**`, `engine/tests/{restore_order,restore_interrupted}.rs`, `engine/tests/support/**`     Must not touch: `repo/**`, `engine/src/backup*`
- Context: A28, A34, A35. A test target in `engine/tests/support/` records operations, stops after operation *n* (the failing write leaves its first half) and runs out of space at a given byte.
- Acceptance criteria (verifiable):
  - [ ] AC-13 `tables_are_written_after_flushed_content`: old content is discarded before the first write; a flush lies between the last content write and the first table write; another flush precedes success.
  - [ ] AC-14 `interrupted_restore_never_looks_complete`: for every n from 0 to N over an older valid image, the target is untouched, has no valid primary GPT, or is complete; a repeated restore succeeds.
  - [ ] AC-04 `corrupt_chunk_is_never_written`: `Corrupt` names the pack, the chunk's place reads as zeros, no valid GPT.
  - [ ] AC-16 `full_target_is_reported_with_offset`: `Target` with the offset of the failed write; no valid GPT.
  - [ ] A failure to write or flush the tables is `IncompleteTarget` with `Target` inside.
  - [ ] The storage fails after operation *n* (`FaultStorage`): `Storage` or another typed error; the target is untouched if and only if the error is not `IncompleteTarget`.
  - [ ] The target is never deleted.
- Verification: GATE; `cargo test --locked -p skugga-engine --test restore_order --test restore_interrupted`
- Gate: host    Risk/notes: the tests look for a GPT with the parser of `skugga-format`, not with restore code.

#### T-41 — Cancel, progress and a killed process          [x] done
- Type: slice
- Requirements: FR-15, FR-16, FR-20, FR-22
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — a cancel must fall on the right side of two boundaries
- Depends on: T-40
- Files owned (may modify): `engine/src/progress.rs`, `engine/src/backup.rs` (call of `Reporter` only), `engine/src/restore.rs`, `engine/src/restore/**`, `repo/src/check.rs` (progress hook only), `engine/tests/{restore_cancel,restore_progress,restore_kill}.rs`, `engine/tests/support/**`     Must not touch: `repo/src/{reader,commit,session}.rs`, `engine/src/target_file*`
- Context: A37. Cancel is checked per chunk while writing and per region while checking. `repo/tests/process_kill.rs` shows how to run and kill a child.
- Acceptance criteria (verifiable):
  - [ ] AC-17 `cancelled_restore_is_incomplete`: 20 random points between first modification and tables, chosen by a target wrapper that does not depend on how often events arrive, plus one on the last event before the tables. `Cancelled` inside `IncompleteTarget`; the target exists without a valid GPT. The seed is printed.
  - [ ] AC-24 `cancel_during_checks_leaves_target_untouched`: 20 random points of the checks, with an existing and an absent target; plain `Cancelled`.
  - [ ] AC-15 `killed_restore_can_be_repeated`: a child killed at 20 random moments; the target is untouched, has no valid primary GPT, or is complete; a repeated restore succeeds.
  - [ ] Progress is monotonic in each phase, ends at the total and has at most 10 events a second besides the last one of each phase.
  - [ ] A cancel after the first table write does not turn a success into `Cancelled`.
  - [ ] The tests of T-30 pass unchanged.
- Verification: GATE; `cargo test --locked -p skugga-engine --test restore_cancel --test restore_progress --test restore_kill --test backup_progress`
- Gate: host    Risk/notes: an image with many partitions gives many regions to check at a small size.

#### T-42 — Round trips: random images, incremental backups, sparse files          [x] done
- Type: slice
- Requirements: FR-01, FR-02, FR-05
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D2 — tests over finished code with existing builders
- Depends on: T-40
- Files owned (may modify): `engine/tests/{restore_random,restore_incremental,restore_sparse}.rs`, `engine/tests/support/**`, `engine/src/restore/**` (fixes only)     Must not touch: `repo/**`, `engine/src/{backup*,target_file*}`
- Context: the builders of `backup_random` and `backup_incremental` are reused.
- Acceptance criteria (verifiable):
  - [ ] AC-02 `random_images_round_trip` (property): random layouts, bitmaps, both sector sizes and several chunk sizes; used units are equal, all else is zero.
  - [ ] AC-03 `every_incremental_backup_restores_its_own_state`: three backups of an image changed in between, each equal to its image.
  - [ ] AC-05 `restored_image_is_sparse`: 1 GiB with 1 MiB of used data takes at most 64 MiB on APFS or ext4, also over an old file that was not sparse.
- Verification: GATE; `cargo test --locked -p skugga-engine --test restore_random --test restore_incremental --test restore_sparse`
- Gate: host    Risk/notes: for AC-05 use an NTFS volume with free space, or the unoptimised test spends its time on zeros.

#### T-43 — Memory of a restore is bounded          [x] done
- Type: slice
- Requirements: NFR-01
- Agent: implementer    Priority: P1    Size: S    Parallel group: -
- Difficulty: D2 — a measurement with the harness of T-32
- Depends on: T-42
- Files owned (may modify): `engine/tests/{restore_memory,backup_memory}.rs`, `engine/tests/support/synthetic.rs`, `engine/src/restore/**` (fixes only)     Must not touch: `repo/**`, `engine/src/{backup*,target_file*}`
- Context: own test binary. The synthetic 4 GiB source moves from `backup_memory.rs` to `support/`; the target discards what it gets, so only the repository needs disk.
- Acceptance criteria (verifiable):
  - [ ] `restore_memory_is_bounded`: 4 GiB of distinct chunks at 256 KiB and 4 MiB; peak heap of the restore alone at most 512 MiB plus 64 bytes per indexed blob. Peak and run time are printed.
  - [ ] `backup_memory_is_bounded` keeps all its assertions.
- Verification: GATE; `cargo test --locked -p skugga-engine --test restore_memory --test backup_memory -- --nocapture`
- Gate: host    Risk/notes: zstd's own allocations are not counted. The files are removed afterwards.

#### T-44 — CLI: restore          [x] done
- Type: slice
- Requirements: FR-15, FR-18, FR-19, FR-20
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D2 — thin command over finished APIs
- Depends on: T-41
- Files owned (may modify): `cli/**`, `repo/src/list.rs`, `repo/tests/backup_prefix.rs`     Must not touch: `engine/**`, other files in `repo/src/`
- Context: `skugga restore <BACKUP> <TARGET> --repo <PATH> [--overwrite]`. A28, A29, A36. The lookup reads names only, no manifests; forget and verify will use it too. Report to stdout, progress and errors to stderr, all text through `escape`.
- Acceptance criteria (verifiable):
  - [ ] AC-19 `cli_restores_by_unique_prefix`: a full id and a unique prefix succeed; 3 digits, an unknown and an ambiguous prefix exit 2 without a target. The ambiguous one lists its matches. More than 32 digits and other characters exit 2.
  - [ ] AC-20 `cli_reports_partitions_without_content`: the output names the reserved partition by number and name.
  - [ ] AC-21 `cli_says_target_is_incomplete`: a damaged chunk; standard error names the target as incomplete and not usable; exit 3.
  - [ ] An error before the first modification does not say "incomplete". An existing target without `--overwrite` exits 2, a locked repository 4.
  - [ ] The report shows bytes written, partitions without content and duration. Progress shows the phase and no "new bytes".
  - [ ] A partition name with control characters is printed escaped.
- Verification: GATE; `cargo test --locked -p skugga-cli`; `cargo test --locked -p skugga-repo --test backup_prefix`
- Gate: host    Risk/notes: ids are random, so the ambiguous case needs a second manifest with a chosen id.

#### T-45 — Documents, inspection and close          [x] done
- Type: docs
- Requirements: NFR-02, NFR-03, spec "Required document changes"
- Agent: implementer    Priority: P1    Size: S    Parallel group: -
- Difficulty: D1 — listed text changes and searches
- Depends on: T-43, T-44
- Files owned (may modify): `docs/architecture.md` (sections 3, 4, 6, 9)     Must not touch: `crates/**`, `reqs/**`, `docs/format.md`
- Context: this plan's A28 to A34 become part of the design.
- Acceptance criteria (verifiable):
  - [ ] Section 4: the checks before the first write and the order of the tables. Section 9: links, existing files, several hard links and paths inside the repository are refused, by file identity (A31); systems other than Unix (A33). Section 3: `BlockTarget`. Section 6: `IncompleteTarget`.
  - [ ] NFR-02: the searches below find writes only in `target_file*` outside `#[cfg(test)]`, and no disk or volume path.
  - [ ] NFR-03: `cargo test --locked` passes on macOS and, if the host is available, on Linux with its file system named; otherwise Linux is reported as NOT VERIFIED.
- Verification: GATE; `grep -rnE "OpenOptions|File::(create|options)|fs::(write|rename|copy|remove)|set_len" crates/skugga-engine/src crates/skugga-cli/src`; `grep -rnEi "/dev/(r?disk|sd|hd|vd|nvme|mapper|loop)|PhysicalDrive" crates/*/src`
- Gate: host    Risk/notes: none.

### Traceability
| Requirement | Tasks | Verified by (test/procedure) |
|---|---|---|
| FR-01 | T-36, T-42 | AC-01, AC-02, AC-03 |
| FR-02 | T-36, T-42 | AC-01, AC-02 |
| FR-03 | T-36 | AC-01 |
| FR-04 | T-36, T-40 | AC-04, chunk length criterion |
| FR-05 | T-42 | AC-05 |
| FR-06 | T-39 | AC-06 |
| FR-07 | T-39 | AC-07 |
| FR-08 | T-37 | AC-08 |
| FR-09 | T-37 | AC-09 |
| FR-10 | T-37 | AC-10 |
| FR-11 | T-38 | AC-11, AC-22 |
| FR-12 | T-39 | AC-12 |
| FR-13 | T-37, T-40 | AC-10, AC-13 |
| FR-14 | T-36, T-40 | AC-13 |
| FR-15 | T-40, T-41, T-44 | AC-04, AC-14 to AC-17, AC-21 |
| FR-16 | T-40, T-41 | AC-14, AC-15 |
| FR-17 | T-37 | AC-18 |
| FR-18 | T-44 | AC-19 |
| FR-19 | T-44 | AC-20 |
| FR-20 | T-41, T-44 | AC-17, AC-24, progress criterion |
| FR-21 | T-37 | AC-23 |
| FR-22 | T-39, T-40, T-41 | AC-07, AC-24, storage failure criterion |
| BR-01 | T-37 | AC-08, AC-09, AC-23, check before discarding |
| BR-02 | T-36, T-40 | "never deleted" criterion; search in T-45 |
| BR-03 | T-36, T-40 | AC-13, table failure criterion |
| BR-04 | T-37, T-45 | Test inspection |
| BR-05 | T-38 | AC-11, AC-22 |
| NFR-01 | T-43 | 4 GiB memory test |
| NFR-02 | T-45 | grep inspection |
| NFR-03 | T-45 | Test run on macOS; Linux NOT VERIFIED until Q4 is settled |

| Acceptance criteria | Task |
|---|---|
| AC-01 | T-36 |
| AC-08, 09, 10, 18, 23 | T-37 |
| AC-11, 22 | T-38 |
| AC-06, 07, 12 | T-39 |
| AC-04, 13, 14, 16 | T-40 |
| AC-15, 17, 24 | T-41 |
| AC-02, 03, 05 | T-42 |
| AC-19, 20, 21 | T-44 |

### Task status log   (orchestrator updates checkboxes; never delete history)
- 2026-12-24: plan created, T-36 to T-45, all todo.
- 2026-12-24: user approved the plan, with a local commit after each task.
- 2026-12-25: restore review done (A31, A35 revised): only the directories the repository uses are compared; `Target{op, source}` names the failed step; a target is locked while restored, in use is `InvalidArgument`; each flush checks path, link count and length. Open: spec error table lacks these cases; spec FR-19 mentions control characters only.

---

### Metrics (image-restore)
started: 2026-12-24 | finished: 2026-12-25 | size: feature | difficulty: D3
dispatches: implementer (tasks T-36 to T-45 and 1 fix run), task-planner 1, qa-verifier 1, code-reviewer 1, security-auditor 2 | one review per feature instead of per D3 task
gate reds: 0 at task gates | escalations: none | review findings: 0 blockers, 0 majors in code review; QA 1 blocker (concurrent restore), security 2 medium, all fixed
spec rounds: 1 | tokens: n/a

Open: security lows (a repeated failed creation skips the directory flush; on exFAT an empty target may be refused, unverified); SIGXFSZ ends the process without a message; some invisible characters are not escaped; the spec's error table lacks the locked, moved and grown target cases.

---

## Plan: Verify backups and reclaim space          spec: reqs/repository-maintenance.md   planned: 2026-12-24   status: planned

Milestone 2, part 4 of 4. Design: [architecture](docs/architecture.md) (sections 3, 6, 7, 8), [format](docs/format.md) (sections 7, 9), [test plan](docs/test-plan.md) (sections 4, 5). Engineer for every task: `implementer`. Task ids continue. T-36 to T-45 are done before T-46 starts.

### Assumptions / open risks

Where the spec contradicts itself or the code (resolved by the plan; change here if wrong)
- A40 AC-09 wants `InvalidArgument` for an unknown and an ambiguous id. The library takes full ids only, so it returns that for an unknown one. An ambiguous prefix is found earlier, by the lookup of T-44, and is a failure of the CLI (exit 2, as A29). Both delete nothing.
- A41 The error table says that a stopped prune suggests forgetting the backup. FR-13 refuses that for a manifest that is unreadable or of a newer version. The hint therefore depends on the cause: forget it, use a newer version, or restore access.
- A42 BR-03 says that FR-30 removes a "damaged or unreadable" tombstone; FR-30 and AC-31 say "damaged". Only one whose content was read and found damaged is deleted. An unreadable one stays and is reported, because it may be intact (as FR-13 does for manifests). FR-29 stays in effect until it can be read.
- A43 BR-05 gives exit code 3 for any damage. But an interrupted sweep leaves an index that lists deleted packs, which BR-08 calls safe. A pack that is **gone** and holds no blob that the verified backups reference is a warning (exit 0). A truncated pack stays damage.
- A44 FR-01 reads each copy once, and FR-04 names every backup for each damaged object. A list of backups per blob would break NFR-01. If damage was found, the maps are therefore walked a second time to name the backups. A clean run reads everything once.
- A45 BR-01 needs the live blobs of a pack that no index lists. Its directory is read for that. If the directory is damaged, the pack counts as empty, because nothing could ever use it; if it cannot be read, the pack is kept and reported.
- A46 `ObjectName` has no name for the writer lock file, so `LockHandle` also gets the modification time, read from the open handle.
- A47 `BlobReader` uses "a backup may reuse it" also as "it exists", to avoid asking the storage. With tombstones the two differ, so the index keeps both facts for each pack. Otherwise each blob in a pack with a tombstone would cost a restore one storage call.
- A48 Repeated ids are not only in `any_index`, as the spec says. `index_tombstone.rs`, `conformance.rs` (limits) and `alloc_limits.rs` build files from one repeated id and must use distinct ones.

Gaps in the spec, filled by assumption
- A49 With chosen backups, verify still checks all manifests, indexes, tombstones and pack lengths, but maps and blobs only of the chosen ones. `--retire-damaged` together with chosen backups is a usage error, because it reads everything.
- A50 Forget deletes nothing if any of the chosen manifests is refused (FR-13). If a removal fails after others succeeded, the error names the backups that are already gone. A "no" at the prompt deletes nothing and exits 1.
- A51 `--retire-damaged` writes no second tombstone for a pack that a readable one lists, and none for a pack that is gone. It deletes damaged tombstones only if every index in force was usable, because otherwise not every blob was read.
- A52 A tombstone of a newer format version is `Unsupported` for backup and prune, as an index is today.
- A53 Exit codes: a prune that finished but met a damaged tombstone gives 3, an unreadable one 1 (as A23). A prune without backups gives 0. A damaged kept copy with an intact replacement is a warning, 0. `rebuild-index` gives 3 if it had to leave out a damaged pack, 1 if one could not be read.
- A54 A pack with a live blob that has no intact copy is left as it is, with its other blobs (BR-06). Moving only the good ones would copy them again at each prune.
- A55 A kept copy is chosen by properties of its pack only: no tombstone first, then the smaller pack id. A choice by listing order could split duplicates over two packs, and AC-33 would never end.
- A56 No requirement asks for progress of verify and prune, so there is none. A full verify of a large repository is silent until its report.

Risks
- T-54 to T-56 delete user data. Until the crash and history tests of T-57 and T-58 pass, prune is reachable only from tests; the command comes in T-59.
- An index file is in force again when the last index that supersedes it is deleted. A deletion in the wrong order would revive a list of deleted packs, or a damaged index that stops prune (T-55).
- Prune takes locks that `Repository::reader`, `backups` and `start_session` also take. Called while prune or forget holds the readers lock, they fail with `Locked` in the same process.
- The check for repeated ids needs memory for up to 16.7 million ids. `alloc_limits.rs` must keep its limits.
- NFR-01: 512 MiB hides a set of ids for 1 000 000 blobs (about 60 MB), so T-60 also measures the growth per blob. Index files of up to 256 MiB, which only a rebuild writes, take twice that when parsed.
- After an index file was **lost** (not damaged), a rebuild can bring back a bad pack whose damaged tombstone was deleted. The next `--retire-damaged` finds it again.
- T-46 changes parsers, so all ten fuzz targets need their 30 minutes again (T-61): 5 hours in sequence.
- Not verified here: file times, locks and directory flushes over SMB (M3), real power loss. Linux: NOT VERIFIED until the SSH name of the host is known (Q4).

### Code that changes outside the new modules
New modules: `repo/src/verify.rs` and `verify/`, `repo/src/prune.rs` and `prune/`, `repo/src/tombstones.rs`, and `repo/src/removal.rs` (the only one that deletes published files, NFR-02). The CLI calls `skugga-repo` directly.

| Where | Change | Task |
|---|---|---|
| `format/src/{index,tombstone}.rs` | Repeated ids and an index that supersedes itself are refused | T-46 |
| `repo/src/check.rs` (from T-39) | The walk over maps and blobs can report and go on; commit and restore still stop at the first error | T-47 |
| `repo/src/mem_index.rs` | A few bits for each entry; entries in pack order; "exists" and "reusable" apart | T-47, T-51 |
| `repo/src/storage.rs`, all implementations of `Storage` and `LockHandle` in tests | Two operations: modification time, durable names | T-49 |
| `repo/tests/common/fault_storage.rs` | Log of read ranges; loss of names, a clock, full for every kind | T-47, T-49 |
| `repo/src/{error,lib}.rs`, `engine/src/error.rs`, `cli/src/failure.rs` | New variants; both conversions are exhaustive, so they change together | T-50, T-53 |
| `repo/src/session.rs`, `engine/src/backup*`, `engine/src/report.rs`, `cli/src/commands.rs` | Tombstones decide what is reused; new warning | T-51 |
| `repo/src/{pack_writer,rebuild}.rs` | Prune writes packs and indexes with them, each made durable | T-55, T-56 |

### Definition of Done (all tasks)
- Code formatted, linted and builds; task acceptance tests written first and passing, with exactly the test names in the spec; unit tests for new logic; no skipped or weakened tests; no new warnings; docs updated; no secrets; one local commit per task only if the user's approval for the last plan is extended to this one.
- Functions at most 40 lines, files at most 400 lines, new test files included.
- **Published files are deleted only by `repo/src/removal.rs`.** Any doubt keeps the file.
- "Every backup has its full content" is checked against the bytes the test recorded, not with `verify`.
- Tests write only in temporary directories. Ageing sets the file time of the tombstone (`File::set_modified`); no test waits, and no option shortens the 72 h.
- Platform-specific code is behind `cfg`. Tests run with plain `cargo test` on macOS and Linux, without root, network or extra tools. "Cannot be read" is simulated with `FaultStorage`, so that it also works as root.
- **GATE** (run from the repository root after every task):
  `cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`
- A named test that does not appear in the test output counts as a failure.
- No new dependency. All tasks must not touch `reqs/**`, or `docs/**`, `fuzz/**` and `crates/skugga-format/**` unless listed as owned.
- Paths below: `format/`, `repo/`, `engine/`, `cli/` mean `crates/skugga-format/`, `crates/skugga-repo/`, `crates/skugga-engine/`, `crates/skugga-cli/`.

### Execution order
Walking skeleton: T-47 (after the format change T-46). Parallel groups: none; run T-46 to T-62 in id order. Verify and forget are T-47 to T-52, prune is T-53 to T-60.
Critical path: T-46 -> T-47 -> T-48 -> T-49 -> T-50 -> T-51 -> T-52 -> T-53 -> T-54 -> T-55 -> T-56 -> T-57 -> T-58 -> T-59 -> T-61 -> T-62.
With commits and worktrees, T-60 may run beside T-59 (disjoint files), unless it needs a fix in `repo/src`.

### Tasks

#### T-46 — The format refuses repeated ids          [x] done
- Type: enabling (one meaning for every index and tombstone that prune writes and reads)
- Requirements: FR-02, spec "Required document changes" (format.md)
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D3 — parsers of untrusted input, with an allocation limit
- Depends on: none (T-45 done)
- Files owned (may modify): `format/src/{index,tombstone}.rs`, `format/tests/{index_tombstone,conformance}.rs`, `repo/tests/alloc_limits.rs`, `repo/src/mem_index/tests.rs`, `docs/format.md` (sections 7, 9)     Must not touch: `repo/src/**` otherwise, golden files
- Context: A48. First, because it restarts the fuzz clock (NFR-03).
- Acceptance criteria (verifiable):
  - [ ] Parsing gives `Corrupt`, and building gives `InvalidArgument`, for an index that supersedes itself, one that names a superseded index twice, one that lists a pack twice (also with another length), and a tombstone that lists a pack twice.
  - [ ] The size limits stay inclusive, tested with distinct ids. `alloc_limits` passes with unchanged limits.
  - [ ] The golden repository is byte for byte unchanged and accepted.
  - [ ] format.md has the two rows of the spec.
- Verification: GATE; `cargo test --locked -p skugga-format --test index_tombstone --test conformance`; `cargo test --locked -p skugga-repo --test alloc_limits --test golden`; `cargo +nightly fuzz run fuzz_index -- -max_total_time=60`, the same for `fuzz_tombstone`
- Gate: host    Risk/notes: sort references or positions, do not build a set.

#### T-47 — Walking skeleton: `skugga verify` reads everything back          [x] done
- Type: skeleton
- Requirements: FR-01, FR-03, FR-04, BR-04, BR-09
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — public API, and the walk and the marks that prune will rely on
- Depends on: T-46
- Files owned (may modify): `repo/src/{verify,check,mem_index,reader,list,lib}.rs`, `repo/src/verify/**`, `repo/src/mem_index/**`, `repo/tests/verify_content.rs`, `repo/tests/common/**`, `cli/src/**`, `cli/tests/cli_verify.rs`     Must not touch: `repo/src/{session,pack_writer,rebuild,storage}*`, `engine/**`
- Context: proves the path from the command to the report. A44. `backup` already prints "reused chunks were not read again: N; `skugga verify` checks them", which was a usage error until now (A22).
- Setup:
  - `skugga verify --repo <PATH>`. The shared readers lock is held from before the manifests are listed until the end. Order: manifests, indexes, packs.
  - What was seen, read and found bad is one bit each per index entry, no set of ids.
  - Blobs are read pack by pack in the order of their offsets, with each pack opened once.
  - The report has the damaged objects with the affected backups, and blobs and bytes read.
- Acceptance criteria (verifiable):
  - [ ] AC-01 `verify_reads_every_referenced_copy_once`: asserted with the read ranges in the log of `FaultStorage`; nothing unreferenced is read.
  - [ ] AC-02 `verify_finds_damage_in_reused_chunk`: pack and both backups; the CLI prints them and exits 3.
  - [ ] After a second backup of the same image has printed its notice, `skugga verify` on that repository exits 0 and the number of blobs read covers the reused chunks.
  - [ ] A storage that disappears ends verify with `Storage`, not with a list of missing packs. A cancel gives `Cancelled`.
  - [ ] The tests of commit and restore pass unchanged, with the same errors.
- Verification: GATE; `cargo test --locked -p skugga-repo --test verify_content --test commit --test check_backup`; `cargo test --locked -p skugga-cli --test cli_verify`
- Gate: host    Risk/notes: two references to one blob can expect different lengths, so the length is checked for each reference.

#### T-48 — Verify: every kind of damage, quick check, chosen backups          [x] done
- Type: slice
- Requirements: FR-02, FR-03, FR-05, FR-06, FR-07, BR-05, BR-09
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — many kinds of damaged input, beside running backups
- Depends on: T-47
- Files owned (may modify): `repo/src/{verify,check,list,lib,tombstones}.rs`, `repo/src/verify/**`, `repo/tests/{verify_damage,verify_beside_backup}.rs`, `repo/tests/common/**`, `cli/src/**`, `cli/tests/cli_verify.rs`     Must not touch: `repo/src/{session,pack_writer,rebuild,storage}*`, `engine/**`
- Context: `[BACKUP]...`, `--quick`. A43, A49. `repo/src/tombstones.rs` reads all tombstones and sorts them into usable, damaged and unreadable; T-51 to T-56 use it.
- Acceptance criteria (verifiable):
  - [ ] AC-03 `verify_continues_after_damage`: all eight in one run.
  - [ ] AC-04 `verify_tolerates_damaged_second_copy`: for each of the two copies; exit 0 with a warning.
  - [ ] AC-05 `quick_verify_reads_no_data_blobs`: asserted with the read ranges; the output says that content was not checked.
  - [ ] AC-06 `verify_changes_nothing`: names, bytes and times.
  - [ ] AC-32 `verify_beside_a_running_backup_is_clean`: a storage wrapper commits a backup before each storage call of verify in turn.
  - [ ] A repository of a newer minor version is verified.
  - [ ] An indexed pack that is gone and holds nothing referenced is a warning, exit 0; a truncated one exits 3 (A43).
  - [ ] With one chosen backup, damage to a chunk that only another one references is not reported, damage to another manifest is. An unknown or ambiguous prefix exits 2, and so does a prefix of a damaged backup.
- Verification: GATE; `cargo test --locked -p skugga-repo --test verify_damage --test verify_beside_backup`; `cargo test --locked -p skugga-cli --test cli_verify`
- Gate: host    Risk/notes: packs that no index lists are not damage.

#### T-49 — Storage: durable names, file times, and a storage that loses names          [x] done
- Type: enabling (without it, the crash tests of forget and prune would test nothing)
- Requirements: FR-28, BR-01 (age), spec "Effect on M1"
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — a trait of the whole repository, durability, and the test double that all later safety tests trust
- Depends on: T-48
- Files owned (may modify): `repo/src/{storage,error}.rs`, `repo/src/storage/**`, `repo/src/repository/files.rs`, `repo/src/pack_writer/tests.rs`, `repo/tests/{fault_storage,create,recovery,session_guards}.rs`, `repo/tests/common/fault_storage.rs`, `engine/tests/{backup_cancel,backup_failures}.rs`, other test implementations of `Storage` that T-36 to T-45 added     Must not touch: `repo/src/{session,commit,prune,removal}*`
- Context: A46. `publish` flushes no directory and `remove` flushes nothing. The new methods have no default, so that no wrapper can forget them.
- Acceptance criteria (verifiable):
  - [ ] Making names durable flushes, on Unix, each directory above the given names up to and including the repository directory, once. On Windows it does nothing yet (M3), which its documentation says. An error is returned, not ignored.
  - [ ] The modification time of a published file is that of its last write; a rename keeps it. The time of the held writer lock is newer after `confirm`, also if the same byte is written again.
  - [ ] `FaultStorage` can undo all publications and removals that were not made durable; a restored file has its bytes and its time. A second mode undoes only the publications and keeps the removals, which is the worst order a file system may choose.
  - [ ] `FaultStorage` has a clock that shifts all file times, including that of the lock, and can be full for every kind of file.
  - [ ] A writer that deletes before it makes the replacement durable loses data in a test of `FaultStorage` itself.
  - [ ] All M1 crash tests pass unchanged.
- Verification: GATE; `cargo test --locked -p skugga-repo --test fault_storage --test crash_safety`; `cargo test --locked -p skugga-repo --lib storage`
- Gate: host    Risk/notes: `File::sync_all` on a directory is `F_FULLFSYNC` on macOS and `fsync` on Linux. `FaultStorage` may leave out the real flush, as it simulates the loss.

#### T-50 — Forget backups          [x] done
- Type: slice
- Requirements: FR-10, FR-11, FR-12, FR-13, FR-14, BR-04
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — the first code that deletes published files
- Depends on: T-49
- Files owned (may modify): `repo/src/{removal,forget,list,error,lib}.rs`, `repo/tests/forget.rs`, `engine/src/error.rs`, `cli/src/**`, `cli/tests/cli_forget.rs`     Must not touch: `repo/src/{session,commit,reader,verify,storage}*`, `engine/src/{backup,restore}*`
- Context: `skugga forget <BACKUP>... --repo <PATH> [--yes]`. A40, A50. Locks: writer first, then readers, both exclusive; then the repository is found present with the same id. All ids are checked before the first removal. `removal.rs` takes the held locks as arguments, so that nothing can be deleted without them.
- Acceptance criteria (verifiable):
  - [ ] AC-08 `forget_deletes_only_chosen_manifests`: a listing of all other files with their bytes is unchanged.
  - [ ] AC-09 `forget_with_unknown_id_deletes_nothing`: see A40; both halves.
  - [ ] AC-10 `forget_removes_damaged_manifest`: the damaged one also if it is listed under a prefix, but only by its full id.
  - [ ] AC-11 `forget_needs_confirmation`: exit 2 without a terminal; 0 with `--yes`. The prompt itself is a unit test with a given input: only "y" and "yes" delete, the end of the input does not.
  - [ ] The backups are printed before they are deleted, escaped.
  - [ ] With a session or a reader open in another process, `Locked` within 1 s (exit 4) and nothing is deleted. A newer minor version gives `Unsupported`.
  - [ ] The removal is durable before success is reported. If storage stops after operation n, for every n, only chosen manifests are missing and the others have their full content.
  - [ ] The same id given twice counts once.
- Verification: GATE; `cargo test --locked -p skugga-repo --test forget`; `cargo test --locked -p skugga-cli --test cli_forget`
- Gate: host    Risk/notes: the lookup for the prompt runs without the locks, so forget checks the full ids again under them.

#### T-51 — Backups do not rely on packs with a tombstone          [x] done
- Type: slice
- Requirements: FR-09, FR-29, BR-03
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — a wrong "already stored" loses data without a sign, and the pipeline asks from several threads
- Depends on: T-50
- Files owned (may modify): `repo/src/{session,mem_index,reader,tombstones}.rs`, `repo/src/mem_index/**`, `repo/tests/{session_tombstones,stored_before,parallel_put}.rs`, `engine/src/{backup,report}.rs`, `engine/src/backup/store.rs`, `engine/tests/backup_tombstones.rs`, `cli/src/commands.rs`     Must not touch: `repo/src/{verify,removal,forget,prune}*`
- Context: A47, A52. With a damaged or unreadable tombstone, each stored blob is read before it is reused. The check is in the session, so that `put`, which also stores the maps, cannot pass it by. The answer is remembered for each entry, so that a blob is read once.
- Acceptance criteria (verifiable):
  - [ ] A blob whose only copy is in a pack with a tombstone is stored again and counts as new. With a second copy elsewhere it is reused.
  - [ ] With a damaged tombstone and with an unreadable one: a damaged chunk and a damaged map are stored again, intact ones are reused after one read each, and the backup reports a warning that names the tombstone. The CLI prints it.
  - [ ] Without an unusable tombstone, a backup reads no stored blob.
  - [ ] Restoring a backup whose chunks are in a pack with a tombstone works and asks the storage for no length of single packs.
  - [ ] If the storage disappears during such a check, the backup ends with `Storage` and stores nothing more.
  - [ ] The result does not depend on the number of threads (tests of T-26 pass).
- Verification: GATE; `cargo test --locked -p skugga-repo --test session_tombstones --test stored_before --test parallel_put`; `cargo test --locked -p skugga-engine --test backup_tombstones --test backup_threads --test backup_incremental`
- Gate: host    Risk/notes: the checks run under the lock of the store, one at a time. The spec accepts that such a backup is slow.

#### T-52 — `verify --retire-damaged`          [x] done
- Type: slice
- Requirements: FR-08, FR-30, BR-03, BR-04, BR-05
- Agent: implementer    Priority: P1    Size: M    Parallel group: -
- Difficulty: D3 — writes and deletes tombstones, which decide what prune may delete
- Depends on: T-51
- Files owned (may modify): `repo/src/{verify,tombstones,removal,lib}.rs`, `repo/src/verify/**`, `repo/tests/retire.rs`, `engine/tests/retire_damaged.rs`, `engine/tests/support/**`, `cli/src/**`, `cli/tests/cli_verify.rs`     Must not touch: `repo/src/{session,mem_index,storage}*`, `engine/src/**`
- Context: A42, A49, A51. The writer lock is taken before reading starts, confirmed before a tombstone is published, and held until the damaged tombstones are deleted.
- Acceptance criteria (verifiable):
  - [ ] AC-07 `retired_damage_is_stored_again`: exactly that chunk is new; both backups are restored and equal the image.
  - [ ] AC-30 `retiring_damage_needs_the_writer_lock`.
  - [ ] A damaged blob that no backup references also gives its pack a tombstone. An intact pack gets none.
  - [ ] A damaged tombstone is deleted only after the new ones are durable, and stays if the run was cancelled, a read failed because the storage disappeared, or an index in force is damaged. An unreadable one stays.
  - [ ] A second run writes nothing.
  - [ ] No pack, index or manifest is written or deleted. With `--quick` or a chosen backup it is a usage error. A newer minor version gives `Unsupported`.
- Verification: GATE; `cargo test --locked -p skugga-repo --test retire`; `cargo test --locked -p skugga-engine --test retire_damaged`; `cargo test --locked -p skugga-cli --test cli_verify`
- Gate: host    Risk/notes: `process_kill.rs` shows how to hold a session open in a child process.

#### T-53 — Prune: find what is live, and mark dead packs          [x] done
- Type: slice
- Requirements: FR-15, FR-16, FR-22, BR-02, BR-04, BR-07
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — every later deletion trusts this mark
- Depends on: T-52
- Files owned (may modify): `repo/src/{prune,mem_index,tombstones,error,lib}.rs`, `repo/src/prune/**`, `repo/src/mem_index/**`, `repo/tests/{prune_mark,prune_stops}.rs`, `repo/tests/common/**`, `engine/src/error.rs`, `cli/src/failure.rs`     Must not touch: `repo/src/{session,storage,removal}*`
- Context: steps 1 and 3 of BR-08; nothing is deleted yet. A41, A55. A live blob is one with a kept copy, so one bit per entry is enough.
- Setup: writer lock, repository present, manifests listed; without any, prune ends here (FR-22). Then `tmp/` is cleared. `manifests/` is made durable before anything is written, because a forget may have been interrupted.
- Acceptance criteria (verifiable):
  - [ ] AC-12 `prune_stops_on_any_unusable_object`: all eight rows; the error names the object and the backup, and its hint fits the cause.
  - [ ] AC-13 `dead_pack_is_only_marked_at_first`: the second run writes no further tombstone.
  - [ ] AC-24 `prune_without_backups_changes_nothing`.
  - [ ] A pack that no index lists gets a tombstone. A damaged index that another one supersedes does not stop prune.
  - [ ] The kept copies are the same for any order in which the storage lists its files.
  - [ ] With a session open in another process, `Locked` within 1 s and nothing changed. A newer minor version gives `Unsupported`.
  - [ ] A map is read and checked against its id; if one copy is damaged and another is intact, prune goes on.
- Verification: GATE; `cargo test --locked -p skugga-repo --test prune_mark --test prune_stops`
- Gate: host    Risk/notes: `backups` and `reader` take the readers lock; the mark uses their inner functions without a lock.

#### T-54 — Prune: delete a pack only if every condition holds          [x] done
- Type: slice
- Requirements: FR-17, FR-23, BR-01, BR-02, BR-03, BR-06, BR-07
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — irreversible deletion of user data
- Depends on: T-53
- Files owned (may modify): `repo/src/{prune,removal}.rs`, `repo/src/prune/**`, `repo/src/rebuild.rs` (sharing `read_pack` only), `repo/tests/{prune_sweep,prune_age}.rs`, `repo/tests/common/**`     Must not touch: `repo/src/{session,mem_index,storage,verify}*`, `engine/src/**`
- Context: the first half of step 2. A45. The decision is one function that returns either a permit or the reason to keep the pack; `removal.rs` deletes a pack only with a permit.
- Acceptance criteria (verifiable):
  - [ ] AC-14 `aged_dead_pack_is_deleted`: kept at 71 h 59 min, deleted at 72 h.
  - [ ] AC-15 `tombstone_age_ignores_client_clock`: 100 h in either direction; a tombstone from the future has age 0.
  - [ ] AC-16 `revived_pack_is_not_deleted`: the new manifest is committed by a session that started before the tombstone was written, as by a writer that lost its lock.
  - [ ] AC-17 `kept_copy_is_checked_before_deletion`.
  - [ ] AC-19 `orphaned_packs_are_reclaimed`.
  - [ ] Table: with exactly one condition of BR-01 violated at a time, the pack stays. The rows include: only a damaged tombstone lists it; a kept copy that only an unindexed, a truncated or this same pack has; a repository that was replaced after the mark; a failed `confirm`.
  - [ ] Before the first deletion, `packs/`, `index/` and `manifests/` are durable, whoever wrote the files.
  - [ ] If all copies of a live blob are damaged, all packs with one stay, the backups are named, other packs are still deleted.
  - [ ] If the readers lock is held elsewhere, no pack is deleted and the report says so.
- Verification: GATE; `cargo test --locked -p skugga-repo --test prune_sweep --test prune_age`
- Gate: host    Risk/notes: the replacement for a bad kept copy is looked for in packs without a tombstone first, otherwise the pack to be deleted keeps itself alive for ever.

#### T-55 — Prune: index, superseded files and tombstones after a sweep          [x] done
- Type: slice
- Requirements: FR-19, FR-20, FR-23, FR-28, BR-08
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — order of deletions; a wrong one revives an old index
- Depends on: T-54
- Files owned (may modify): `repo/src/{prune,removal,rebuild}.rs`, `repo/src/prune/**`, `repo/src/rebuild/**`, `repo/tests/prune_cleanup.rs`, `repo/tests/common/**`, `engine/tests/prune_beside_restore.rs`, `engine/tests/support/**`     Must not touch: `repo/src/{session,mem_index,storage,verify}*`, `engine/src/**`
- Context: the second half of step 2. The new index lists the remaining packs of the index files it replaces. The writer of `rebuild.rs` already splits a large index and names superseded files only in the last part; it moves to a place that both use.
- Acceptance criteria (verifiable):
  - [ ] AC-20 `no_index_lists_deleted_packs`: also if two index files listed the pack.
  - [ ] AC-25 `sweep_waits_for_readers`: a restore in a child process; the restored image is equal.
  - [ ] AC-34 `sweep_works_on_full_storage`.
  - [ ] Packs that an earlier, interrupted sweep deleted are taken out of the index although nothing is deleted now.
  - [ ] Chain: C supersedes B, B supersedes A. At no point, also after a loss of names, is A or B in force again.
  - [ ] A tombstone stays as long as one of its packs exists. A damaged or unreadable one stays.
  - [ ] A prune with nothing to do writes no index.
- Verification: GATE; `cargo test --locked -p skugga-repo --test prune_cleanup --test recovery`; `cargo test --locked -p skugga-engine --test prune_beside_restore`
- Gate: host    Risk/notes: the new index names every index file that it replaces **and** those that were superseded before and still exist. Index files written here have at most as many blobs as those of a session, which bounds memory.

#### T-56 — Prune: repack mostly dead and retired packs          [x] done
- Type: slice
- Requirements: FR-18, FR-28, FR-29, FR-30, BR-06, BR-07, BR-08
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — moves the only copy of live data
- Depends on: T-55
- Files owned (may modify): `repo/src/{prune,pack_writer}.rs`, `repo/src/prune/**`, `repo/src/pack_writer/**`, `repo/tests/{prune_repack,prune_tombstones}.rs`, `repo/tests/common/**`     Must not touch: `repo/src/{session,storage,verify,removal}*`, `engine/**`
- Context: step 4 of BR-08. A54. Each record is checked against its id and then copied as stored. New packs are durable before the index that lists them, and that one before the tombstones. `PackWriter` publishes an index in between for large amounts; the same order holds there. Sessions keep their behaviour.
- Acceptance criteria (verifiable):
  - [ ] AC-18 `mostly_dead_pack_is_repacked`: exactly 50 % is not repacked.
  - [ ] AC-23 `full_storage_during_repack_keeps_backups`.
  - [ ] AC-31 `damaged_tombstone_does_not_revive_a_bad_pack`: the whole sequence, including `--retire-damaged` at the end.
  - [ ] AC-33 `one_copy_of_a_duplicate_survives`: with a limit on the number of runs.
  - [ ] A retired pack with intact live blobs is emptied; aged, it is deleted.
  - [ ] A pack with a live blob that has no intact copy is kept, reported with its backups, and the other packs are repacked. The next prune writes no new pack.
  - [ ] After AC-17 a repeated, aged prune deletes the pack and then writes nothing more.
- Verification: GATE; `cargo test --locked -p skugga-repo --test prune_repack --test prune_tombstones --test commit`
- Gate: host    Risk/notes: a pack that already has a readable tombstone needs no second one.

#### T-57 — Prune: interrupted at every step          [x] done
- Type: slice
- Requirements: FR-21, FR-28, BR-08
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — crash safety of the only code that destroys data
- Depends on: T-56
- Files owned (may modify): `repo/tests/{prune_order,prune_crash,prune_kill}.rs`, `repo/tests/common/**`, `repo/src/prune/**`, `repo/src/{prune,removal}.rs` (fixes only)     Must not touch: `repo/src/{session,storage,verify}*`, `engine/**`
- Context: these tests are the main defence (spec Risks) and are not thinned out to save time. One scenario makes a single prune do everything: aged dead packs, a superseded index, a used-up tombstone, new dead packs, a mostly dead pack, a retired pack and a duplicate. The test asserts from the log that each of these happened.
- Acceptance criteria (verifiable):
  - [ ] AC-35 `removals_wait_for_durable_replacements`: from the log; also for the chain of T-55.
  - [ ] AC-21 `prune_crash_at_every_step_keeps_backups`: every n from 0 to N, without loss, with loss of everything not durable, and with loss of publications only (T-49). N is printed.
  - [ ] After each of these cases, a backup that reuses chunks succeeds, and prune, aged and repeated, ends in a repository that verifies clean.
  - [ ] AC-22 `killed_prune_keeps_backups`: 50 random moments; the seed is printed.
  - [ ] A cancel at every point at which prune asks for it gives `Cancelled` and the state of an interruption.
  - [ ] A deliberately wrong order (new index after the superseded one is deleted, in a test build of the steps or by a changed log) makes the check fail.
- Verification: GATE; `cargo test --locked -p skugga-repo --test prune_order --test prune_crash --test prune_kill -- --nocapture`
- Gate: host    Risk/notes: small chunks and packs keep N low; split the range of n over several test functions if one takes too long.

#### T-58 — Prune: concurrent use and random histories          [x] done
- Type: slice
- Requirements: FR-10, FR-17, FR-21, FR-23, BR-04
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — concurrency between processes, and a property over all operations
- Depends on: T-57
- Files owned (may modify): `repo/tests/{prune_concurrent,random_histories}.rs`, `repo/tests/common/**`, `engine/tests/forget_and_prune.rs`, `engine/tests/support/**`, `repo/src/**` (fixes only)     Must not touch: `engine/src/**`, `cli/**`
- Context: AC-28 is the second main defence. Its model holds the recorded content of each backup and is independent of the code under test.
- Acceptance criteria (verifiable):
  - [ ] AC-28 `random_histories_never_lose_data` (property): the operations of the spec, interruption with each kind of loss of T-49. A failing history is printed in a form that can be repeated.
  - [ ] AC-26 `later_backups_survive_forgetting_the_first`: images restored with the engine.
  - [ ] A backup, a restore, a plain verify and a second prune start in another process before each storage call of a prune in turn: each either gets `Locked` or succeeds with the right content, and no backup loses content. A verify that succeeds is clean.
  - [ ] A reader opened before the sweep reads its whole backup after prune has ended.
  - [ ] A prune starts while a backup runs: `Locked`, and the backup commits.
- Verification: GATE; `cargo test --locked -p skugga-repo --test prune_concurrent --test random_histories -- --nocapture`; `cargo test --locked -p skugga-engine --test forget_and_prune`
- Gate: host    Risk/notes: file locks belong to an open file, so a second `Repository` in the same process counts as another holder; at least one case uses a real child process.

#### T-59 — CLI: prune, dry run and rebuild-index          [x] done
- Type: slice
- Requirements: FR-22, FR-23, FR-24, FR-25, FR-26, BR-05, BR-06
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — makes the deletion available to users, and the dry run is a second path through it
- Depends on: T-58
- Files owned (may modify): `repo/src/prune.rs`, `repo/src/prune/**`, `repo/tests/prune_dry_run.rs`, `cli/**`     Must not touch: `engine/**`, other files in `repo/src/`
- Context: `skugga prune --repo <PATH> [--dry-run]`, `skugga rebuild-index --repo <PATH>`. A53. The dry run makes the same decisions with the same locks and reads, and leaves out only the writes and deletions. No force option and no option for the 72 h.
- Acceptance criteria (verifiable):
  - [ ] AC-27 `dry_run_changes_nothing`: also with the scenario of T-57; apart from `locks/`.
  - [ ] AC-29 `cli_maintenance_reports`.
  - [ ] The output says why nothing was done without backups, and that the sweep was skipped (both exit 0).
  - [ ] A stopped prune names the object and the backup, with the hint of A41. Exit codes as A53 and BR-06; a repository in use exits 4.
  - [ ] A tombstone that cannot be used is reported.
  - [ ] All tests of T-57 and T-58 pass unchanged.
- Verification: GATE; `cargo test --locked -p skugga-repo --test prune_dry_run --test prune_crash`; `cargo test --locked -p skugga-cli`
- Gate: host    Risk/notes: the report must not contain random ids of new files or a duration, or the two reports cannot be equal.

#### T-60 — Memory of verify and prune is bounded          [x] done
- Type: slice
- Requirements: NFR-01
- Agent: implementer    Priority: P1    Size: S    Parallel group: -
- Difficulty: D2 — a measurement with the harness of T-05 and T-32
- Depends on: T-58
- Files owned (may modify): `repo/tests/maintenance_memory.rs`, `repo/tests/support/**`, `repo/src/{verify,prune,mem_index}*` (fixes only)     Must not touch: `engine/**`, `cli/**`
- Context: own test binary with the counting allocator. 1 000 000 blobs of zeros with a counter compress to a few bytes, so the repository stays small.
- Acceptance criteria (verifiable):
  - [ ] `maintenance_memory_is_bounded`: verify, `--retire-damaged` and prune with a sweep and a repack each stay below 512 MiB plus 72 bytes per indexed blob.
  - [ ] From 250 000 to 1 000 000 blobs, the peak grows by at most 72 bytes per blob (see Risks). Peaks and run time are printed.
  - [ ] `index_memory_per_blob` keeps its limit.
- Verification: GATE; `cargo test --locked -p skugga-repo --test maintenance_memory --test index_memory -- --nocapture`
- Gate: host    Risk/notes: the hash table doubles at 7/8 of a power of two, so compare counts at the same fill level. Report the run time if it is above two minutes.

#### T-61 — Documents, inspection and the last fuzz run          [x] done
- Type: docs
- Requirements: NFR-02, NFR-03 (fuzzing), spec "Required document changes" (architecture.md)
- Agent: implementer    Priority: P1    Size: S    Parallel group: -
- Difficulty: D1 — listed text changes, searches and running existing targets
- Depends on: T-59, T-60
- Files owned (may modify): `docs/architecture.md` (sections 3, 6, 7, 8), `fuzz/examples/seed_corpus.rs` (only if a seed is refused now)     Must not touch: `crates/**`, `reqs/**`
- Context: the list in the spec, plus this plan's A42, A45, A46, A47, A51, A54 and A55.
- Acceptance criteria (verifiable):
  - [ ] Section 7 has the lock table of BR-04 and what "success" does not cover; section 8 the order of BR-08, kept copies and the stop rules; section 3 the two operations; section 6 the new errors.
  - [ ] NFR-02: the search finds removals of published files only in `repo/src/removal.rs`; besides that only `clear_tmp` and `LocalStorage::remove`.
  - [ ] NFR-03: each of the ten fuzz targets ran 1800 s without a finding at a commit after the last change in `format/src` or `engine/src/ntfs*`; the commit is recorded in the status log.
- Verification: GATE; `grep -rnE "\bremove\(|remove_file|remove_dir" crates/*/src`; `cargo +nightly fuzz run <target> -- -max_total_time=1800` for each target
- Gate: host    Risk/notes: a finding is fixed with `@debugger` and a regression test, and restarts the run for that parser.

#### T-62 — End-to-end tests of the `skugga` binary; close milestone 2          [x] done
- Type: slice
- Requirements: FR-01, FR-08, FR-10, FR-17, FR-24, NFR-03; FR-16 of image-backup; FR-01 of image-restore
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D2 — tests over finished commands
- Depends on: T-61
- Files owned (may modify): `cli/tests/end_to_end.rs`, `cli/tests/support/**`     Must not touch: `crates/*/src/**`, `docs/**`, `reqs/**`
- Context: replaces manual testing. Runs only the binary, with plain `cargo test`, on macOS and Linux. Windows follows in M3.
- Acceptance criteria (verifiable):
  - [ ] `backup_restore_forget_prune_round_trip`: `init`, three backups of a changing image with an NTFS fixture, `restore` of each, `verify`, `forget --yes` of the first, `prune`, tombstones aged, `prune`: files are gone, the other two restore identically, `verify` exits 0.
  - [ ] `damage_is_found_retired_and_repaired`: a changed byte; `verify` exits 3 and names the backups; `--retire-damaged`, `backup` and `restore` give the image again.
  - [ ] `commands_respect_each_other`: with a lock held, each command exits 4 or runs, as in BR-04.
  - [ ] The whole test suite passes on macOS arm64 and, if the host is available, on Linux with its file system named; otherwise Linux is reported as NOT VERIFIED.
- Verification: GATE; `cargo test --locked -p skugga-cli --test end_to_end`; `cargo test --locked` on both systems
- Gate: host    Risk/notes: a bug found here is fixed in the crate concerned with a test there. A change to a parser repeats the fuzz run of T-61.

### Traceability
| Requirement | Tasks | Verified by (test/procedure) |
|---|---|---|
| FR-01 | T-47, T-48, T-62 | AC-01, AC-02, AC-32 |
| FR-02 | T-46, T-48 | AC-03, repeated ids |
| FR-03 | T-47, T-48 | AC-03 |
| FR-04 | T-47 | AC-02 |
| FR-05 | T-48 | AC-04 |
| FR-06 | T-48 | AC-05 |
| FR-07 | T-48 | AC-06 |
| FR-08 | T-52 | AC-07, AC-30 |
| FR-09 | T-51, T-52 | AC-07, session criterion |
| FR-10 | T-50, T-58 | AC-08, AC-26 |
| FR-11 | T-50 | AC-09 |
| FR-12, FR-13 | T-50 | AC-10 |
| FR-14 | T-50 | AC-11 |
| FR-15 | T-53 | AC-12 |
| FR-16 | T-53, T-54, T-56 | AC-13, AC-19, AC-33 |
| FR-17 | T-54, T-56, T-58 | AC-14 to AC-17, AC-26, AC-28, AC-33 |
| FR-18 | T-56 | AC-18 |
| FR-19, FR-20 | T-55 | AC-20 |
| FR-21 | T-56, T-57, T-58 | AC-21, AC-22, AC-23, AC-28 |
| FR-22 | T-53, T-59 | AC-24 |
| FR-23 | T-54, T-55, T-58 | AC-25 |
| FR-24 | T-59 | AC-29 |
| FR-25 | T-59 | AC-27 |
| FR-26 | T-59 | AC-29 |
| FR-27 | - | Won't (part 2) |
| FR-28 | T-49, T-55, T-56, T-57 | AC-34, AC-35 |
| FR-29 | T-51, T-56 | AC-31 |
| FR-30 | T-52, T-56 | AC-31 |
| BR-01 | T-49, T-54 | AC-14 to AC-17, condition table |
| BR-02 | T-53, T-54, T-59 | AC-14; no option exists |
| BR-03 | T-51, T-52, T-54, T-56 | AC-31, condition table |
| BR-04 | T-47, T-50, T-52, T-53, T-58, T-62 | AC-30, lock criteria |
| BR-05 | T-47, T-48, T-59 | AC-04, exit code criteria |
| BR-06 | T-54, T-56, T-59 | damaged copies criteria |
| BR-07 | T-53, T-54, T-56 | AC-17, AC-33, listing order criterion |
| BR-08 | T-55, T-56, T-57 | AC-34, AC-35 |
| BR-09 | T-47, T-48 | AC-32 |
| NFR-01 | T-60 | memory test |
| NFR-02 | T-61 | grep inspection |
| NFR-03 | T-61, T-62 | fuzz logs, test runs; Linux NOT VERIFIED until Q4 is settled |

| Acceptance criteria | Task |
|---|---|
| AC-01, 02 | T-47 |
| AC-03, 04, 05, 06, 32 | T-48 |
| AC-08, 09, 10, 11 | T-50 |
| AC-07, 30 | T-52 |
| AC-12, 13, 24 | T-53 |
| AC-14, 15, 16, 17, 19 | T-54 |
| AC-20, 25, 34 | T-55 |
| AC-18, 23, 31, 33 | T-56 |
| AC-21, 22, 35 | T-57 |
| AC-26, 28 | T-58 |
| AC-27, 29 | T-59 |

### Task status log   (orchestrator updates checkboxes; never delete history)
- 2026-12-24: plan created, T-46 to T-62, all todo.
- 2026-12-24: user approved the plan, with a local commit after each task.

### Metrics (repository-maintenance)
started: 2026-12-25 | finished: 2026-12-25 | size: feature | difficulty: D3
dispatches: implementer 6 (T-46 to T-48, T-49 to T-52, T-53 to T-58, T-59 to T-61, review fixes, T-62), task-planner 1, qa-verifier 1, code-reviewer 2, security-auditor 2
gate reds: 2 (flaky test, function length) | escalations: none | review findings: 1 high and 2 medium (security), 2 majors (code), 2 medium test findings (QA), all fixed and re-reviewed
spec rounds: 2 (prune may retire a pack with a bad copy) | tokens: n/a

Fuzzing: all ten targets ran 1801 s each with exit 0 on the tree committed as 62225b9. The fix commit a2a5203 changed accessors in skugga-format, no parser.

Verification: full suite green on macOS arm64 (659 tests) and Linux arm64 in a container (657). After the last split of one end-to-end test, only the skugga-cli tests were rerun.

Open, not fixed:
- One leftover in `tmp/` that cannot be removed blocks prune and every backup.
- A linked index file is ignored, so `verify --retire-damaged` may remove a damaged tombstone without having read everything.
- `forget` goes ahead when another manifest has a newer major version.
- A damaged repository id in an own file makes it look foreign; format.md and architecture.md disagree on this.
- Repeated blob ids in an index cost quadratic time; byte sums do not saturate; tombstones are published without a last presence check; a directory swapped for a link during a deletion is not caught.
- BR-04 does not list `list`, which takes the shared readers lock.
- A linked `index/` or `manifests/` now also stops listing and restore.

Not verified: Windows, Linux x86_64, SMB, real power loss, dependency advisories (no scanner installed).

## Whole-codebase review (2026-12-25)

Eight reviewers over `5a66d63`: 1 critical, 4 high, about 20 medium. No path was found in which prune, forget or retire deletes data that a surviving backup needs. Fixed on this branch; this supersedes the items above on the `tmp/` leftover, the linked index, the tombstone presence check, BR-04 and the parent directory flush after a commit.

Still open:
- `forget` goes ahead beside a manifest of a newer major version; AC-10 requires deleting a damaged one then, so this needs a spec decision.
- A damaged repository id in an own file makes it look foreign.
- STORE-7: a half-failed `init` cannot be repeated (FR-02).
- No CI, and the VSS and bitmap spike has not run (both before M3).
- M3: rename retry on a Windows sharing violation; directory flush on Windows, without which prune and forget lack their ordering there.
- Later: read-back after restore; empty-file identity on FAT and exFAT; repeated blob ids cost quadratic time.

RESTORE-2 (inherited macOS ACL) and STORE-4 (`F_FULLFSYNC` fallback) were fixed afterwards in `skugga-os`, which uses `libc` (approved).

Not verified: Windows, Linux (after these fixes), SMB (also the `fsync` fallback), real power loss.

Fuzzing: all ten targets ran 1801 s each with exit 0 and no artifacts on the tree committed as 9c6b8d5 (macOS, corpora reseeded).

## VSS and bitmap spike (2026-12-28)

Run on a GitHub Windows runner instead of the KVM VM of test-plan.md T4 (approved). Results in docs/architecture.md section 10; code on branch `spike/vss`, runs 52271079463 and 52271761296.

For M3:
- `BlockSource` fits without a change of its methods. The Windows source aligns reads itself. `check_unchanged` of a snapshot only has to find it still there.
- `Allocation::Used` fits the bitmap ioctl, also when it is read in chunks.
- To decide: the policy for failed writers, and what a rerun does while a killed run's snapshots still exist.

## Plan: Keep a repository safe on Windows and over SMB          spec: reqs/windows-storage.md (all), reqs/write-guard.md (FR-11, FR-12 only)   planned: 2026-12-28   status: approved

Milestone 3, first part. Design: [architecture](docs/architecture.md) (sections 2, 3, 7, 9), [format](docs/format.md) (section 13), [test plan](docs/test-plan.md). Engineer: `implementer` (T-74: `docs-writer`). Task ids continue.

### Questions for the user (answer before the named task)
- Q-A (T-64): which crate for the Win32 calls, all inside `skugga-os`? Recommended: `windows-sys` 0.61.2, already in `Cargo.lock` through `tempfile`, features `Win32_Foundation`, `Win32_Storage_FileSystem`, `Win32_System_IO`, `Win32_System_Ioctl`. Alternatives: `windows` 0.101 (named in architecture section 13), or hand-declared `extern` as in `apple.rs` (no dependency, more `unsafe` to review).
- Q-B (optional, before T-64): install `rustup target add x86_64-pc-windows-gnu` and mingw-w64, so that `cargo clippy --all-targets` checks `cfg(windows)` code on the Mac? Without it, every Windows compile or lint error costs a push. Whether zstd builds that way is [U].
- Q-C (T-63 on): approve pushes at the points P1 to P6 (below), each with its fix pushes? Branches `spike/winstore` and `m3-windows-storage`, created with `--no-track`. The unpushed commit `c577bc3` on `main` goes with them.
- Q-D (T-67): AC-17 and AC-09 need a formatted and mounted VHDX. Formatting is a "change" under write-guard FR-15 / BR-06, which needs the deciding function of the guard (FR-01, FR-09), and neither is in this plan. Recommended: the harness selects the disk only by the path of the VHDX file that it just created and recorded (never by number or letter), all programs start in one module, and FR-15 stays NOT MET until the write-guard plan adds the check there. Alternative: pull that function into T-67 (more scope, one more task).
- Q-E: local commit per task, and worktrees for the parallel groups? Without them, run all tasks in id order.

### Answers (user, 2026-12-28: "Approve defaults")
- Q-A: `windows-sys` 0.61.2 as a direct dependency of `skugga-os`. Q-B: no install. Q-C: P1 to P6 approved, with fix pushes. Q-E: yes.
- Q-D: nothing is partitioned or formatted without the guard check. The check needs the guard function and the disk facts behind it, which is the write-guard plan's work. So T-67 delivers create, attach, detach, ledger and cleanup only; AC-17 `full_volume_is_reported` and the mount-point case of AC-09 move to the write-guard plan (pending until then).
- S2 to S16: plan defaults.

### Spec ambiguities and contradictions (reqs/ unchanged; the plan uses the default until the user says otherwise)
- S1 See Q-D.
- S2 AC-03 and AC-04 say a process "holds" a pack. Prune reads a pack before it deletes it, so a holder that denies read sharing makes prune skip the pack and AC-03 fail. Default: the holder shares read and write, not delete. A scanner that denies reading is not covered by the spec.
- S3 FR-01 and FR-02 cover rename and delete only. A scanner that denies write sharing also blocks `sync_published` (it opens for write) and the read-back, which gives `Unverified`. Default: not retried.
- S4 BR-01 "one command" has no meaning in the library. Default: one public repository operation (session up to commit, forget, prune, retire-damaged).
- S5 BR-04 says the error names another program, but error 5 can also be a missing permission.
- S6 FR-03 stops at the repository directory. `init` also flushes its parent (the repository's own name), which on Windows may be refused for lack of rights (drive or share root). Default: flush it; access denied there gives the warning, any other error fails.
- S7 FR-04 wants a warning "in the report", but forget has no report. Default: the repository offers a flag; the backup `Report` gets a warning; the CLI prints it for every command.
- S8 FR-08 "give the lock to the next run within 5 s" can mean that a run started at once may get `Locked` (no waiting is in scope). Default: the test retries the start and requires success within 5 s.
- S9 FR-22 names forget and prune. `verify --retire-damaged` also deletes, and prune empties `tmp/` before it has the readers lock. Default: check in retire-damaged too; `tmp/` is not checked.
- S10 FR-17 does not say "on Windows", and `:` is a legal file name on Unix. It also does not cover `--repo`. Default: Windows only, target and source image only.
- S11 AC-21 is a set of other tests, not one test. Default: the evidence is the Windows job log showing each listed image-restore test; no test carries the name `image_restore_works_on_windows`.
- S12 image-restore NFR-02 forbids device paths in crate sources; AC-22 needs them in a test. write-guard replaces that rule by BR-07, which is not built yet. Default: follow write-guard; AC-22 sits in its own file without any request for write access.
- S13 For the write-guard plan: BR-07 reports `DeviceIoControl` and device-path text outside its list, and none of the four purposes fits FR-20 (sparse flag) or the FR-17 refusal code.
- S14 The ledger format is not specified, and BR-04 (writable by administrators only) is outside this scope. Default: the harness defines the format; access rights follow with the write guard.
- S15 FR-18 "gives no file identity": FAT can report ids that are not stable instead of none. Default: an error or an all-zero id counts as none. FAT and exFAT stay [U].
- S16 BR-03 wants a query that the server answers, not the client cache, but names none. T-63 finds one.

### Assumptions / open risks
- A40 The Win32 calls go into `skugga-os`. No `skugga-windows` crate yet. Opening directories and share modes use safe `std` (`OpenOptionsExt`).
- A41 The harness is test code in `crates/skugga-repo/tests/common/`, included by `#[path]`. No new crate.
- A42 SMB shares and open files are controlled with `net.exe`, which BR-06 does not list. If T-63 shows that only PowerShell works, it starts from the harness module, and closing a file is not one of the "fixed queries" of BR-06: report that as a further contradiction.
- Code facts that the tasks must handle: `sync_names` flushes the repository directory **first** (`BTreeSet` order), AC-05 needs it last; `name_path` drops `raw_os_error()`, so blocked and "not offered" codes must be read before it; `storage/local.rs` already has 406 lines, over the budget, so T-65 splits it; `target_file` takes identity from `Metadata`, which Windows needs from a handle.
- The Mac cannot run Windows code. For [R] tests the failing run before the fix is not observed, to save pushes; [P] parts are written red first on the Mac.
- CI uses current stable Rust (1.101), the Mac 1.91.1. A new lint fails the Windows job before any test runs.
- The Windows job takes about 27 min today (limit 90, NFR-02). New kill and block tests add minutes.
- Loopback SMB is not a network. Nothing here shows power-loss durability; only AC-06 [VM] does.

### Definition of Done (all tasks)
- Formatted, linted, builds; acceptance tests written first, with exactly the names in the spec; unit tests for new logic; no skipped or weakened tests; no new warnings; functions at most 40 lines, files at most 400; no new dependency or tool without the user's yes; no secrets. All tasks must not touch `reqs/**`, `fuzz/**`, `crates/skugga-format/**`, or `docs/**` unless owned.
- **GATE** (after every task, on the Mac): `cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked` (about 17 min).
- **RUNNER** (every [R] criterion): the `gate (windows-latest)` job is green and its log has each named test with `ok`: `gh run view <run> --job <job> --log | grep -E '<test names>'`. A named test that does not appear is a failure. Until then the task is `built, runner pending`, never `done`.
- [VM] and [VM+S] criteria are listed as PENDING / NOT VERIFIED, never done.
- No test, tool or program writes to a physical disk (the runner's disks count as physical). Only VHDX files of the harness are changed.

### Execution order
Walking skeleton: T-63 (runner, share, flush, VHDX), then T-64.
T-63 -> T-64 -> G1 {T-65, T-67, T-69} -> T-66 -> T-68 -> G2 {T-70, T-71} -> G3 {T-72, T-73} -> T-74.
T-66 may run beside T-67 and T-69. Critical path: T-63 -> T-64 -> T-65 -> T-66 -> T-68 -> T-71 -> T-73 -> T-74.

Push points (each needs the user's approval):

| Point | Content | Proves |
|---|---|---|
| P1 | T-63 on `spike/winstore`, own short workflow | platform assumptions |
| P2 | T-64, T-65, T-67, T-69 | calls, flush, harness, restore |
| P3 | T-66, T-68 | retries, locks, lost share |
| P4 | T-70, T-71 | refusals, lost locks |
| P5 | T-72, T-73 | ported tests |
| P6 | T-74, merge to `main` | NFR-02 on `main` |

### Tasks

#### T-63 — Spike: what the Windows runner offers          [x] done
- Type: spike (time box one day, one or two pushes)
- Requirements: enabling FR-03 to FR-05, FR-07, FR-09, FR-11, FR-12, FR-19, FR-23; write-guard FR-11
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D3 — unverified platform behaviour that decides the design; runs `diskpart`
- Depends on: Q-C
- Files owned: on branch `spike/winstore` only: `.github/workflows/spike.yml` (`ci.yml` removed there), `spike/**`. On `main`: notes in PLAN.md. Never merged.
- Context: the spec assumes a directory flush and a loopback share (Risks, first item). Only `std`, `net.exe` and `diskpart`; no new dependency. `diskpart` scripts select by `vdisk file=` only.
- Questions, each printed as one line with the error code:
  - [ ] Q1 Directory flush (`FILE_FLAG_BACKUP_SEMANTICS`, write access, `sync_all`) on NTFS: nested directory, VHDX volume root, a parent the user does not own.
  - [ ] Q2 The same on `\\localhost\<share>`.
  - [ ] Q3 Share created and removed with `net share`; a second share of the same folder; `try_lock` conflicts between two processes over it.
  - [ ] Q4 Can the server side close one open file (`net file /close`, else `net session /delete`, else `Close-SmbOpenFile`)? Does the next write and flush on the old handle fail?
  - [ ] Q5 Which read-only query on a closed handle of `locks/readers` fails (`metadata()`, others)?
  - [ ] Q6 Error codes of listing steps after the share is removed; is any of them 2 (file not found)?
  - [ ] Q7 Codes of `rename` and `remove_file` against a handle without delete sharing; error kind of a full volume.
  - [ ] Q8 File id of one file through two shares (`fsutil file queryfileid`).
  - [ ] Q9 VHDX of 64 MiB: create, attach, format, mount to a folder, detach; symlink, junction, mount point.
- Outcome if it fails:
  - Q1 (local NTFS flush): FR-03 cannot be met and every backup would stop (BR-02). T-65 is BLOCKED, back to `requirements-engineer` for another mechanism (write-through rename covers publishing, not deletion). T-64, T-66, T-67, T-69, T-70 go on. No release claim for Windows.
  - Q2 with 1, 50 or 87: expected, FR-04 applies. Q2 with any other code: each backup to such a share would stop; BR-02 needs a change before T-65.
  - Q3 (no usable share): AC-10, AC-11 keep only the NTFS half, and AC-12, AC-14, AC-15, AC-24 (second share), AC-26 to AC-28 move to PENDING [VM+S]. T-68 and T-71 keep the code, tested with fakes. The spec tags need a change.
  - Q4 (cannot close, or the handle survives): AC-12, AC-26 to AC-28 PENDING [VM+S]; a surviving handle also puts BR-03 in doubt and goes back to the spec.
  - Q5 (no query fails): the readers check of FR-22 and FR-23 is BLOCKED, back to the spec; the writer check goes on.
  - Q9: T-67, AC-17 and AC-09 (mount point) BLOCKED (unlikely, the VSS spike used a VHDX).
- Verification: the run log answers Q1 to Q9; answers recorded in this section under the task status log.
- Gate: simulator (runner)

#### T-64 — Windows calls in skugga-os          [x] done
- Type: enabling (enables FR-03, FR-16, FR-18 to FR-20, the harness ledger)
- Requirements: NFR-03
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — `unsafe` FFI
- Depends on: T-63, Q-A
- Files owned: `crates/skugga-os/**`, root `Cargo.toml`, `Cargo.lock`     Must not touch: other crates
- Context: from an open file: identity (volume serial and 128-bit id), link count, change time, sparse flag, allocated size, and whether it is remote, local NTFS or another local file system.
- Acceptance criteria:
  - [ ] Given two hard links and a copy, the links have one identity and link count 2, the copy another identity.
  - [ ] Given a file on the runner, the volume is local NTFS; a sparse 1 GiB file allocates under 1 MiB; a write with the old modification time set back still moves the change time.
  - [ ] A refused or all-zero id is an error of kind `Unsupported`. Every `unsafe` block has a `SAFETY` comment. No call opens a disk or volume.
- Verification: GATE; cross clippy if Q-B; RUNNER for `cargo test -p skugga-os` tests in `tests/windows.rs`
- Gate: host + [R]

#### T-65 — Durable names on Windows, and the warning          [x] done
- Type: slice
- Requirements: FR-03, FR-04, FR-05, BR-02
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D3 — durability order, public API
- Depends on: T-63 (Q1, Q2), T-64
- Files owned: `crates/skugga-repo/src/{storage.rs,repository.rs}`, `crates/skugga-repo/src/storage/local.rs`, `crates/skugga-repo/src/storage/local/{durability,listing,flush,platform,tests}.rs`, `crates/skugga-repo/tests/{directory_flush,names_flushed}.rs`, `crates/skugga-engine/src/{report,backup}.rs`, `crates/skugga-engine/tests/missing_flush.rs`, `crates/skugga-cli/src/{commands,forget,prune,verify,output}.rs`     Must not touch: `engine/src/target_file*`, `repo/tests/common/**`
- Context: `sync_names` does nothing on Windows. A replaceable directory flush and a pure classification (code, kind of volume) make FR-04 and FR-05 testable on every system.
- Acceptance criteria:
  - [ ] AC-05 `names_are_flushed_on_windows` [R]: record of flushes over backup, forget, prune; each directory above a published or removed name flushed before the next step, the repository directory last.
  - [ ] AC-07 `missing_directory_flush_is_a_warning` [P]: on a share, each of 1, 50, 87 lets a backup succeed with the warning once.
  - [ ] AC-08 `failed_directory_flush_stops_the_run` [P]: an I/O error, and 1, 50, 87 on local NTFS, give `Storage` for backup, forget, prune; nothing deleted.
  - [ ] Table test of the classification (share, local NTFS, other local; 1, 50, 87, 5, 1117). Forget prints the warning too (S7). `init` follows S6.
- Verification: GATE; `cargo test --locked -p skugga-engine --test missing_flush`; `cargo test --locked -p skugga-repo --test directory_flush`; RUNNER for AC-05, AC-07, AC-08
- Gate: host + [P] + [R]    Risk/notes: AC-05 also runs on the Mac, but counts only from Windows.

#### T-66 — Wait out programs that block a rename or a deletion          [x] done
- Type: slice
- Requirements: FR-01, FR-02, BR-01, BR-04, BR-05, NFR-04
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D2 — timed retry with an injected clock, known call sites
- Depends on: T-65 (same files)
- Files owned: `crates/skugga-repo/src/storage/local/retry.rs`, `storage/local.rs`, `storage.rs`, `prune.rs`, `forget.rs`, `session.rs`, `verify/retire.rs` (start of the budget only), `crates/skugga-repo/tests/blocked_files.rs`
- Context: codes 5, 32, 33; 10 s per file, 60 s per operation (S4), then one attempt.
- Acceptance criteria:
  - [ ] AC-01 `publish_waits_for_a_blocking_program` [R]: held 2 s without sharing, then published, content unchanged.
  - [ ] AC-02 `publish_gives_up_after_ten_seconds` [R]: held 30 s, `Storage` names the file after 10 to 12 s, no backup listed.
  - [ ] AC-03 `delete_waits_for_a_blocking_program` [R]: aged dead pack held 2 s is gone after prune.
  - [ ] AC-04 `blocked_deletions_share_one_minute` [R]: ten held packs, prune ends within 90 s, names all ten, backups intact.
  - [ ] [P] policy with a fake clock: 0 repetitions without a block (NFR-04); no repetition for other codes or systems; the budget; the message of BR-04.
  - [ ] A file opened for reading can be renamed and deleted (BR-05).
- Verification: GATE; `cargo test --locked -p skugga-repo retry`; RUNNER for AC-01 to AC-04
- Gate: host + [R]    Risk/notes: what `std::fs::rename` answers on Windows comes from T-63 Q7.

#### T-67 — VHDX test harness with ledger, and a full volume          [x] done
- Type: slice
- Requirements: write-guard FR-11, FR-12; FR-13
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D3 — runs programs that change disks
- Depends on: T-63 (Q9), T-64, Q-D
- Files owned: `crates/skugga-repo/tests/common/{vhdx,ledger,programs}.rs`, `crates/skugga-repo/tests/{vhdx_harness,full_volume}.rs`     Must not touch: `repo/src/**` (if `StorageFull` needs a product change, stop and report), `common/mod.rs`
- Context: own directory under `%ProgramData%\skugga\`; ledger entry (path and file identity) written after `create vdisk` and before `attach`; drive letters are avoided, volumes are mounted to folders.
- Acceptance criteria:
  - [ ] write-guard AC-13 `harness_cleans_up_after_a_failure` [R]: a test that panics leaves no attached disk, no file, no ledger entry.
  - [ ] AC-17 `full_volume_is_reported` [R]: 64 MiB VHDX, a larger backup gives `StorageFull`, the earlier backup has its full content.
  - [ ] [P] unit tests: the generated `diskpart` scripts name the disk only by `vdisk file=`, never `select disk`, a number or a letter; ledger add and remove under a lock; a leftover of a killed run is detached and deleted at the next start, only if the ledger lists it.
  - [ ] One module starts `diskpart` and the other programs of BR-06; calls are serialised across test processes.
- Verification: GATE; RUNNER for both criteria
- Gate: host + [R]    Risk/notes: add `security-auditor` to the final review.

#### T-68 — Locks and a vanishing share, NTFS and SMB          [x] done
- Type: slice
- Requirements: FR-07, FR-08, FR-11, FR-12
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — lock behaviour across processes and a network file system
- Depends on: T-63 (Q3, Q6), T-65, T-66
- Files owned: `crates/skugga-repo/tests/common/share.rs`, `crates/skugga-repo/tests/{smb_locks,lost_share}.rs`, and only if a test fails: `repo/src/storage/local.rs`, `storage/local/{lock,listing}.rs`
- Context: share helper (create, remove, second share, close a file) used again by T-70 and T-71.
- Acceptance criteria:
  - [ ] AC-10 `second_windows_writer_is_refused` [R]: NTFS and loopback; `Locked` within 1 s, the first commits.
  - [ ] AC-11 `killed_writer_frees_the_lock` [R]: 20 random kills each, next run succeeds within 5 s (S8), backups intact.
  - [ ] AC-14 `lost_share_creates_no_backup` [R]: `Storage` within 120 s, no manifest, the next run after its return succeeds.
  - [ ] AC-15 `lost_share_is_not_listed_as_empty` [R]: removed before each storage step of a listing, and between reading a directory and describing its entries, `Storage` each time.
- Verification: GATE; RUNNER for AC-10, AC-11, AC-14, AC-15
- Gate: [R]

#### T-69 — Restore to an image file on Windows          [x] done
- Type: slice
- Requirements: FR-16, FR-18, FR-20
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D3 — the only code that writes outside the repository
- Depends on: T-64
- Files owned: `crates/skugga-engine/src/target_file.rs`, `target_file/**`, `crates/skugga-engine/tests/{restore_skeleton,restore_sparse}.rs`, `tests/support/{restored_image,restore_run,overwritten}.rs`     Must not touch: `repo/**`, `engine/src/{restore,image,report,backup,lib}.rs`
- Context: identity and link count from handles; directory flush before changing the target; sparse flag before the length is set; links refused with the reparse-point flag.
- Acceptance criteria:
  - [ ] AC-23 `target_without_identity_is_refused` [P]: a file system without file id gives `Unsupported`, nothing created.
  - [ ] AC-25 `restored_image_is_sparse_on_ntfs` [R]: 1 GiB image, 1 MiB used, at most 64 MiB occupied.
  - [ ] The restore skeleton tests run on Windows: a new file and `--overwrite` give an equal image; a target with two names, a link or a repository file is refused unchanged.
- Verification: GATE; `cargo test --locked -p skugga-engine target_file`; RUNNER
- Gate: host + [P] + [R]    Risk/notes: `LockFileEx` locks are mandatory; verification handles must only query. Identity of every repository file costs one open each, slow over SMB.

#### T-70 — Refuse device and stream paths, and a source from the repository          [x] done
- Type: slice
- Requirements: FR-17, FR-19
- Agent: implementer    Priority: P0    Size: M    Parallel group: G2
- Difficulty: D3 — untrusted path input, refusal must come before anything is opened
- Depends on: T-68 (share helper), T-69
- Files owned: `crates/skugga-engine/src/{paths,image,lib,target_file}.rs`, `target_file/outside.rs`, `crates/skugga-engine/tests/{device_paths,source_identity}.rs`
- Context: a pure classifier (testable on the Mac) for device prefixes, reserved names (also with extension, trailing dot or space) and streams; on Windows the source image is compared with every repository file by identity.
- Acceptance criteria:
  - [ ] AC-22 `refuses_device_and_stream_paths` [R]: every path of the spec, as target and source, `InvalidArgument` saying device or stream within 1 s, nothing opened or created; no existing device named except `NUL` and `CON` (S12).
  - [ ] AC-24 `source_image_in_repository_is_refused_on_windows` [R]: hard link into `tmp/`, and a name through a second share, both refused, both still exist.
  - [ ] [P] classifier table; `C:\...`, `\\server\share\...`, `\\?\C:\...` and `\\?\UNC\...` stay allowed.
  - [ ] An image changed with its modification time put back is noticed on Windows too.
- Verification: GATE; `cargo test --locked -p skugga-engine paths`; RUNNER for AC-22, AC-24
- Gate: host + [R]

#### T-71 — Notice a lost lock before deleting or restoring          [x] done
- Type: slice
- Requirements: FR-09, FR-22, FR-23, FR-24, BR-03
- Agent: implementer    Priority: P0    Size: M    Parallel group: G2
- Difficulty: D3 — guards deletion of backup data
- Depends on: T-63 (Q4, Q5), T-68, T-69
- Files owned: `crates/skugga-repo/src/{storage.rs,removal.rs,reader.rs}`, `storage/local/lock.rs`, `pack_writer/tests.rs`, `crates/skugga-repo/tests/common/{fault_storage.rs,fault_storage/**}`, `crates/skugga-repo/tests/lost_lock.rs`, `crates/skugga-engine/src/restore.rs`, `crates/skugga-engine/tests/lost_readers_lock.rs`
- Context: `LockHandle` gets a check that writes nothing (no default body). A lost lock aborts; it is never counted as "could not delete" and never taken again.
- Acceptance criteria:
  - [ ] AC-12 `closed_session_prevents_commit` [R]: after the close and a second writer, the first returns an error and only the second creates a backup.
  - [ ] AC-26 `lost_lock_stops_deletions` [R]: writer or readers file closed after the second deletion, `Storage`, nothing more deleted, backups intact, a rerun succeeds.
  - [ ] AC-27 `lost_readers_lock_stops_a_restore_in_time` [R]: closed during the checks, `Storage`, target unchanged.
  - [ ] AC-28 `restore_goes_on_after_a_lost_lock` [R]: closed after the first change, then a prune, the restore succeeds and the image equals the source.
  - [ ] [P] with fake locks: a check before every deletion; no check on a read-only file system; retire-damaged follows S9.
- Verification: GATE; `cargo test --locked -p skugga-repo --test lost_lock`; RUNNER for AC-12, AC-26 to AC-28
- Gate: host + [R]    Risk/notes: one write and flush per deletion makes a large prune slower over SMB.

#### T-72 — Repository tests on Windows, linked directories          [x] done
- Type: slice
- Requirements: FR-06, NFR-01
- Agent: implementer    Priority: P1    Size: M    Parallel group: G3
- Difficulty: D2 — porting tests in a known harness
- Depends on: T-67, T-71
- Files owned: `crates/skugga-repo/tests/*.rs` with a `cfg(unix)` part, `tests/common/**`, `src/storage/local/{tests.rs,lock/tests.rs}`, and `repo/src/**` only to fix what a test finds     Must not touch: `engine/**`, `cli/**`
- Acceptance criteria:
  - [ ] AC-09 `linked_directories_are_refused_on_windows` [R]: symlink, junction and mount point (harness volume) in place of `packs/`, each session `Storage`, nothing changed behind them.
  - [ ] Every Unix-only test of `skugga-repo` and `skugga-os` runs on Windows or is on a list with its reason (input for T-74); the count of each is reported.
- Verification: GATE; RUNNER; `grep -rn 'cfg(unix)\|cfg(not(windows))' crates/skugga-repo crates/skugga-os` matches the list
- Gate: host + [R]

#### T-73 — Engine and CLI tests on Windows          [x] done
- Type: slice
- Requirements: FR-16, NFR-01
- Agent: implementer    Priority: P1    Size: M    Parallel group: G3
- Difficulty: D2 — porting about 25 test files; product fixes may follow
- Depends on: T-69, T-70, T-71
- Files owned: `crates/skugga-engine/tests/**`, `crates/skugga-cli/tests/**`, and `engine/src/**`, `cli/src/**` only to fix what a test finds     Must not touch: `repo/**`
- Context: split into engine (T-73) and CLI (new id) if it does not fit one context.
- Acceptance criteria:
  - [ ] AC-21 `image_restore_works_on_windows` [R]: AC-01 to AC-04, AC-06, AC-07, AC-09 to AC-17, AC-19 to AC-24 of image-restore appear with `ok` in the Windows log, with junctions and links of Windows (S11).
  - [ ] Every other Unix-only test of the two crates runs on Windows or is listed with its reason.
  - [ ] No assertion weakened on macOS or Linux.
- Verification: GATE; RUNNER; the same `grep` for the two crates
- Gate: host + [R]

#### T-74 — Documents and closing checks          [x] done
- Type: docs
- Requirements: NFR-01 (list), NFR-02, NFR-03
- Agent: docs-writer    Priority: P1    Size: S    Parallel group: -
- Difficulty: D1 — the spec lists the changes
- Depends on: T-72, T-73
- Files owned: `docs/{architecture,format,test-plan}.md`, new `docs/user-guide.md`
- Acceptance criteria:
  - [ ] Every item under "Required document changes" of windows-storage is done; [U] is resolved only where a run showed it, with the run number; the rest stays [U].
  - [ ] The test plan lists the remaining Unix-only tests with reasons and the PENDING criteria.
  - [ ] The user guide names the Samba and ZFS settings that ignore flushes.
  - [ ] CI log: each job under 90 minutes on `main`; search: `unsafe` only in `skugga-os`.
- Verification: GATE; the CI run of P6
- Gate: host + [R]    Risk/notes: then final `qa-verifier`, `code-reviewer` and `security-auditor` (T-64, T-67, T-70, T-71).

### Split: not in this plan
- **Part 1b**, when the user asks or approves the rented host: FR-14 (cancel a blocked call; its only criterion is [VM+S], and it needs its own thread and `unsafe` design), the script that makes the rented host, and the tests AC-06, AC-13, AC-16, AC-18, AC-19, AC-20, AC-29.
- **write-guard**: everything but FR-11 and FR-12, in its own plan (and FR-15 if Q-D keeps it there).

| Pending criterion | Environment | State |
|---|---|---|
| AC-06 `power_cut_keeps_earlier_backups` | [VM] | PENDING, NOT VERIFIED |
| AC-13 `locks_exclude_other_systems` (FR-10; the format freeze needs it) | [VM+S] | PENDING, NOT VERIFIED |
| AC-16 `interrupted_network_creates_no_partial_backup` | [VM+S] | PENDING, NOT VERIFIED |
| AC-18 `full_quota_is_reported` | [VM+S] | PENDING, NOT VERIFIED |
| AC-19 `cancel_interrupts_a_blocked_call` (FR-14 not built) | [VM+S] | PENDING, NOT BUILT |
| AC-20 `tombstone_age_uses_the_server_clock` (FR-15: code exists) | [VM+S] | PENDING, NOT VERIFIED |
| AC-29 `interrupted_lock_is_never_held_twice` | [VM+S] | PENDING, NOT VERIFIED |

### Traceability
| Requirement | Tasks | Verified by |
|---|---|---|
| FR-01, FR-02 | T-66 | AC-01 to AC-04 |
| FR-03 | T-65 | AC-05; AC-06 pending |
| FR-04, FR-05, BR-02 | T-65 | AC-07, AC-08 |
| FR-06 | T-72 | AC-09 |
| FR-07, FR-08 | T-68 | AC-10, AC-11 |
| FR-09 | T-71 | AC-12; AC-29 pending |
| FR-10 | - (no code) | AC-13 pending |
| FR-11, FR-12 | T-68 | AC-14, AC-15; AC-16 pending |
| FR-13 | T-67 | AC-17; AC-18 pending |
| FR-14 | part 1b | AC-19 pending |
| FR-15 | - (existing code) | AC-20 pending |
| FR-16 | T-69, T-73 | AC-21 |
| FR-17, FR-19 | T-70 | AC-22, AC-24 |
| FR-18, FR-20 | T-69 | AC-23, AC-25 |
| FR-21 | - | Won't |
| FR-22 to FR-24, BR-03 | T-71 | AC-26 to AC-28; AC-29 pending |
| BR-01, BR-04, BR-05, NFR-04 | T-66 | AC-02, AC-04, unit tests |
| NFR-01 | T-72, T-73, T-74 | search and list |
| NFR-02 | T-74 | CI log |
| NFR-03 | T-64, T-74 | search |
| write-guard FR-11, FR-12 | T-67 | write-guard AC-13 |

### Task status log   (orchestrator updates checkboxes; never delete history)
- 2026-12-28: plan created, T-63 to T-74, all todo.
- 2026-12-28: plan approved (Gate B); see Answers.
- 2026-12-28: T-63 run 52310072137 (spike/winstore 23b7ce2). Q1 PASS (flush ok on NTFS and a VHDX volume). Q2 NOT_OFFERED (error 1 on every share directory, as expected: FR-04 warning). Q3 PASS. Q5 PASS (`metadata()` fails on a closed handle). Q6: `try_exists` returns `Ok(false)` when the share is gone; other steps give 67, also a half-read directory (first error). Q7 PASS (32; full volume 112 `StorageFull`). Q8 PASS. Q9 PASS (junction and mount point show as symlinks). Q4 LOCK_STAYS: the old handle is dead after a server close, but another process on the same share path did not get the lock within 5 s; a rerun asks through the local path and a second share.
- 2026-12-28: Q4 rerun 52311976505 (spike 30e3573): LOCK_STAYS in all 16 combinations. On loopback the lock lasts as long as the client's handle, not the server's open file; never DOUBLE or SURVIVES. AC-12 and AC-28 cannot be shown on [R] as written: PENDING [VM+S]; T-71 tests their [R] halves (first commit fails without a manifest; restore goes on and the image is right). AC-26, AC-27 stay [R]. T-71: the writer check includes the flush (a write alone succeeds), any error is a lost lock, drop the dead handle before returning `Storage`. The spec tags in reqs/windows-storage.md need the user's approval to change.
- 2026-12-28: for T-68: `has_manifest_directory` uses `try_exists`, which answers `Ok(false)` on a vanished share.
- 2026-12-28: P2 run 52323162534: AC-05, AC-07, AC-08, write-guard AC-13 and the restore target tests passed on Windows. Fixed: 998 from an under-aligned query buffer (560de82); `restore_kill` counted 10 of 11 operations, an older test bug (bbfc7d7). For T-68: add a runner test that backs up to a real loopback share and expects success with one warning (no repo test uses a real share).
- 2026-12-28: for T-71 (found by T-68, not reproduced): `prune/cleanup.rs` `unlisted_len` takes `NotFound` as "pack is gone" without checking that the repository still exists; a lost share also reads as `NotFound`, so prune could delete the tombstone of an existing pack.
- 2026-12-28: P3 verified by run 52353758409 (AC-01 to AC-04, AC-10, AC-11, AC-14, AC-15 as reworded with the user's approval). P4 verified by run 52366593809 (AC-22, AC-24, AC-26, AC-27; AC-12 and AC-28 [R] halves). T-71 fixed: prune deleted tombstones of existing packs after a briefly lost share. Open: locks are not checked between the attempts of one blocked deletion (the spec's Risks accepts one such file).
- 2026-12-28: final review. qa-verifier CONDITIONAL (every runnable criterion passes); code-reviewer 2 major, 5 minor; security-auditor 0 critical/high, 1 medium, 4 low. The 3 majors (report after a lost lock, unretried flush of a published file, backup into a repository without file ids) fixed in 809fb7a and re-reviewed: no findings. T-63 to T-74 are done except for the runner check of 809fb7a: run 52402789161 was not started (GitHub billing). Not merged to main.
- Open minors: locks not rechecked between retry attempts (deletion and commit); readers lock checked before `prepare`, not right before the first change; `fstat` readers check on Unix may be answered from a client cache; CLI repeats `expect_outside` (every repository file opened twice); `expect_id`/`identity_failed` indirection; FR-04 warning untested for prune, verify, init; lost-share prune fix tested only on Unix.
- Open security: harness directory under %ProgramData% not administrator-only (BR-04; medium, before any VM use); pipe impersonation on opens (before anything needs elevation); restored image on Windows inherits the parent's ACL; parent directory swap (documented); runner gate is two environment variables.
- For the user: restore to an image file on a share is refused from Windows; NFR-03 literal wording (test allocator uses `unsafe`); FR-01 does not mention the repeated flush.

### Metrics
started: 2026-12-28 | finished: 2026-12-28 | size: feature | difficulty: D3
dispatches: about 20 (planner, spike, 11 implementers, docs-writer, 3 reviewers, follow-ups) | self-implemented tasks: 0
gate reds (CI): P2, P3 (AC-15), P5, billing | escalations: none | review findings: 0 blockers / 3 majors / 11 minor-or-low

## Plan: Refuse every disk that may not be written          spec: reqs/write-guard.md, reqs/windows-storage.md (AC-17, mount-point case of AC-09)   planned: 2026-12-30   status: approved

Milestone 3, second part. Design: [architecture](docs/architecture.md) (sections 2, 9), [test plan](docs/test-plan.md) (section 2). Consumer, not planned here: [disk-restore](reqs/disk-restore.md). Engineer: `implementer` (T-84: `docs-writer`). Task ids continue. "WS AC-nn" is an AC of windows-storage; a bare AC is of write-guard.

Built already (T-67) and extended, not rebuilt: create, attach, detach, ledger and cleanup of the harness (FR-11, FR-12, AC-13).

### Questions for the user (answer before the named task)
- Q-F (before T-75): approve pushes at the points P1 to P5, each with its fix pushes, and a local commit per task? Recommended for runner runs: `gh workflow run build --ref feature/write-guard` (from a branch it only builds artifacts, no tag or release); the alternative is a draft pull request. P1 pushes a separate branch, `feature/probe-what-windows-reports-about-disks`, with its own workflow, never merged. A run on 2026-12-28 was not started because of GitHub billing: is that resolved?
- Q-G (before T-76): a new workspace crate `skugga-guard` (safe code only, no new external crate) and more features of `windows-sys` 0.61.2 in `skugga-os`: `Win32_Storage_Vhd`, `Win32_Security`, `Win32_Security_Authorization`, `Win32_System_ProcessStatus`, `Win32_System_Registry`, `Win32_System_SystemInformation`, `Win32_UI_Shell`, `Win32_System_Com`, `Win32_NetworkManagement_WNet`. The exact set is [U] until built; anything beyond this list is asked again. Recommended: yes.
- Q-H (before T-76): run `rustup target add x86_64-pc-windows-gnu` (standard library only, no mingw, check and clippy only)? `skugga-guard` and `skugga-os` have no C dependency, so their `cfg(windows)` code and tests can then be linted on the Mac [U]. Recommended: yes. Without it every Windows compile error costs a push.
- Q-I (before T-84): the spec's "contract change" replaces half of image-restore NFR-02. May `requirements-engineer` edit reqs/image-restore.md? Default: not edited; recorded in architecture section 9.
- Q-J (before T-77): BR-07 reports "the name of a program of BR-06 as text". Default: a string that is the name or starts with it as a command (`"chkdsk /f"`, a path ending in `diskpart.exe`). Comments and messages such as "chkdsk is marked as underway" (engine, NTFS) are not reported. Say if every mention must be.

### Spec ambiguities and contradictions (reqs/ unchanged; the plan uses the default until the user says otherwise)
- S17 AC-11 says "when a restore starts"; no restore to a disk exists before disk-restore. Default: the [P] test takes the authorised disk offline and writes first, in the order of a restore, on a fake disk.
- S18 AC-16 wants "a share of the same name on the target with another repository"; one computer cannot have two shares of one name. Default: besides the loopback case, the repository is given as a UNC path of a server that does not exist, with the id of the repository on the other disk, while this computer's share of that name lies on the target and holds another repository.
- S19 (from S13) None of the purposes of BR-07 fits the sparse flag (`skugga-os/src/windows.rs`, `DeviceIoControl`) or the FR-17 refusal (`engine/src/paths.rs`, device paths). Default: both are listed as *read*, as neither asks for write access. The search assembles its own patterns from parts. `restore_target.rs` has both `\\.\NUL` and `append(true)`: the test with `append` moves to another file.
- S20 A blank disk has no disk GUID, and a VHDX may have no serial number. Default: "the disk has none" is an answer; "the query failed" is not (FR-02).
- S21 FR-04 "the first condition that failed" has no order. Default: queries and BR-09, bus type, backing file, parent, ledger, protection.
- S22 (from S14) BR-04 does not say what a ledger that others can write is. Default: it counts as empty, as does one with a second hard link, or in a folder below `%ProgramData%` that is a link or that others can write. Owner and write rights: Administrators and SYSTEM only.
- S23 BR-05: the places of ledger and marker come from the known-folder call of Windows, not from the variable `ProgramData`.
- S24 FR-08 names taking the disk offline. Default: the guard gets that one operation now. Online again, reading back and the lock of a target (disk-restore FR-21) stay with disk-restore.
- S25 "Exit code 1" of `GuardRefused`: no program calls the guard before disk-restore, which maps the error. NOT VERIFIED until then.
- S26 AC-18 "each kind of change": the harness offers partition, format, mount and drive letter. Encryption and snapshots (vss-backup) extend the same request type, whose exhaustive match makes the test cover them.
- S27 FR-11 "only in its own directory": for AC-15 the second VHDX lies on the volume of the first, which is mounted to a folder inside the harness directory.

### Assumptions / open risks
- A57 New crate `skugga-guard`: the pure deciding function, the ledger format and reader, the collection of facts, and the one *guard* file. It depends only on `skugga-os` and `thiserror`. Not `skugga-engine` (architecture section 2): the harness in `skugga-repo` needs the function and the ledger, and the engine depends on the repository. It also stays free of C code (zstd), and one small crate is the scope of the security review. Not `skugga-windows`: it does not exist, and the pure part runs on every system. `unsafe` stays in `skugga-os` (windows-storage NFR-03).
- A58 The guard reads a repository id through a function that the caller passes; it does not depend on `skugga-repo`.
- A59 Safe by construction: until T-80 and T-82 are done, unknown places refuse every disk. No code asks for write access to a disk before T-83. A write handle is opened only after the decision passed on a handle without write access, and the decision is taken again on the write handle (FR-06).
- A60 [U] until the runner shows it: what Windows Server reports for bus type, backing file and parent (T-75); that `diskpart` partitions the right disk after `select vdisk file=` (first tried in T-81, because nothing is formatted before the guard check; fallback `Get-DiskImage -ImagePath` from the same module); whether the runner has an EFI partition or only a system partition.
- A61 The Windows job took about 27 min of the 90 allowed. Each test with a VHDX adds about a minute (15 s pause per `diskpart` script), perhaps 12 to 20 min in all [U]. A test waits at most 20 min for the ledger.
- A62 The harness keeps its refusal to run off a hosted runner. From T-81 the guard check is the second, independent protection. Create, attach, detach and delete of its own image need no check.
- A63 The Mac cannot run Windows code: [R] tests are not observed failing first; [P] parts are written red first.

### Definition of Done (all tasks)
- Formatted, linted, builds; acceptance tests written first, with exactly the names in the spec; unit tests for new logic; no skipped or weakened tests; no new warnings; functions at most 40 lines, files at most 400; no new dependency, feature or tool without the user's yes; no secrets. No task touches `reqs/**`, `fuzz/**`, `crates/skugga-format/**`, or `docs/**` unless owned.
- **Hard safety**: no test, tool or program writes to a physical disk (the runner's disks count as physical). Every test that writes to a disk or changes one goes through the guard. Every [R] test of guard or harness refuses to run anywhere but on a hosted runner. A check that cannot be completed refuses.
- From T-77 on: a task that adds a file with a name of BR-07 lists it with its purpose in the same task, and the source search is green.
- **GATE** (after every task, on the Mac): `cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`.
- **CROSS** (if Q-H): `cargo clippy --locked --target x86_64-pc-windows-gnu -p skugga-os -p skugga-guard --all-targets -- -D warnings`.
- **RUNNER** (every [R] criterion): `gate (windows-latest)` is green and its log has each named test with `ok`: `gh run view <run> --job <job> --log | grep -E '<test names>'`. A named test that does not appear is a failure. Until then the task is `built, runner pending`, never `done`.
- **Security review** (part of done, and required before disk-restore uses the modules): after T-83, `security-auditor` reviews `crates/skugga-guard`, the disk, security and place calls of `skugga-os`, and the harness (`tests/common/{ledger,programs,vhdx,disks,share}.rs`); no open critical, high or medium finding.
- [VM] items are PENDING / NOT VERIFIED, never done.

### Execution order
Walking skeleton: T-75 (what the runner reports) beside T-76 (the decision, on the Mac).
G1 {T-75, T-76} -> T-77 -> T-78 -> T-79 -> T-80 -> T-81 -> T-82 -> T-83 -> T-84.
Only G1 is parallel (T-75 lives on its own branch). All others share the guard crate, the harness or the list of the source search: run them one after another. Critical path: T-76 -> T-77 -> T-78 -> T-79 -> T-80 -> T-81 -> T-82 -> T-83 -> T-84.

Order for safety: decision (T-76) and source search (T-77) come before any new code that opens a disk (T-79); nothing is partitioned or formatted before the guard check exists (T-80, T-81); the only code that asks for write access to a disk comes last (T-83), after every protection of BR-02.

Push points (each needs the user's approval):

| Point | Content | Proves |
|---|---|---|
| P1 | T-75, probe branch | what Windows reports |
| P2 | T-76 to T-79 | rights of the ledger, refusals on the runner |
| P3 | T-80, T-81 | system places, harness changes, full volume, mount point |
| P4 | T-82, T-83 | repository protection, first authorised write |
| P5 | T-84, merge to `main` | documents, review findings, CI times |

### Tasks

#### T-75 — Spike: what Windows reports about a VHDX and about the machine          [x] done
- Type: spike (time box one day, at most two pushes)
- Requirements: enabling FR-01, FR-02, BR-01, BR-02, BR-04, BR-09
- Agent: implementer    Priority: P0    Size: S    Parallel group: G1
- Difficulty: D3 — unverified platform behaviour that decides the design
- Depends on: Q-F
- Files owned: on branch `feature/probe-what-windows-reports-about-disks` only: `.github/workflows/probe.yml`, `spike/**`. On the feature branch: the answers in the status log of this section. Never merged.
- Context: the spec marks bus type and backing file as [U] (Risks). Disks are opened with no access. The only changes are create (plain and differencing), attach and detach, by `vdisk file=`. Nothing is partitioned, formatted or written.
- Questions, each answered by one printed line with the error code:
  - [x] Q1 For a blank attached VHDX and for each disk of the runner: bus type, serial number, size and sector size from two queries each, disk GUID, device number, and the access each query needs.
  - [x] Q2 `GetStorageDependencyInformation`: for a VHDX (entries, form of the backing path, whether its file identity can be read), for a differencing child (how the parent shows), for the other disks (which code means "not virtual").
  - [x] Q3 Disks of the Windows volume, of the EFI or system partition and of each page file, against what PowerShell reports.
  - [x] Q4 Is a new VHDX online and writable by its attributes; the SAN policy.
  - [x] Q5 Under `%ProgramData%`: can a folder and a file be given to Administrators so that others cannot write them.
- Outcome if it fails:
  - Q1 or Q2 (no file-backed bus type, or no backing file): BR-01 cannot be met, the guard refuses everything. T-79 onwards BLOCKED, back to `requirements-engineer`; T-76 to T-78 go on.
  - Q2 (parent not visible): BR-01 item 2 BLOCKED unless the backing file itself answers it (`GetVirtualDiskInformation`, [U]).
  - Q3 (a place cannot be found): BR-02 makes every disk protected; T-80 BLOCKED.
  - Q5: T-78 BLOCKED for BR-04.
- Verification: the run log answers Q1 to Q5; answers recorded in the status log.
- Gate: simulator (runner)

#### T-76 — The pure deciding function and the ledger format          [x] done
- Type: slice (core, used by every later task)
- Requirements: FR-01, FR-02, FR-03, FR-04, FR-09, FR-10, BR-01, BR-02, BR-03, BR-05, BR-09, NFR-01
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D3 — the rule that every write to a disk depends on
- Depends on: Q-G, Q-H
- Files owned: root `Cargo.toml`, `Cargo.lock`, `crates/skugga-guard/**` (new), `crates/skugga-repo/Cargo.toml` (dev-dependency), `crates/skugga-repo/tests/common/{ledger,vhdx}.rs`, `tests/vhdx_harness.rs`     Must not touch: `repo/src/**`, `skugga-engine/**`, `skugga-os/**`
- Context: facts about one disk (each answered or failed), ledger entries, protected places (each known or unknown) and the kind of build go in; a grant or the first failed condition comes out. The ledger's `render`, `parse`, `Entry` and file identity move from the harness into the crate; the format stays `skugga vhdx ledger 1`.
- Acceptance criteria:
  - [x] AC-01 `each_condition_alone_refuses` [P]: only the identity that meets BR-01 is authorised, and each refusal names its condition.
  - [x] AC-02 `unknown_answers_refuse` [P]: each answer in turn missing or failed, and each case of BR-09, is refused.
  - [x] AC-03 `protected_disks_are_refused` [P]: a ledger disk that also holds Windows, an EFI partition in use, a page file, the repository or the source of a clone, and each of these unknown, is refused.
  - [x] AC-04 `physical_disk_rules` [P]: each item of BR-03 (built for it, marker, BR-02, typed serial or size and model, identity) broken alone refuses.
  - [x] AC-05 `this_program_cannot_write_physical_disks` [P]: the same good physical disk is refused as built here. No cargo feature, variable or setting changes it.
  - [x] The function does no input or output; the crate has `#![forbid(unsafe_code)]`; the harness tests pass with the moved format.
- Verification: GATE; CROSS; `cargo test --locked -p skugga-guard`; `cargo test --locked -p skugga-repo --test vhdx_harness`
- Gate: host [P]

#### T-77 — Source search for writes outside the guard          [x] done
- Type: security
- Requirements: FR-05, FR-13, BR-07
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D2 — text rules over fixed lists
- Depends on: T-76, Q-J
- Files owned: `crates/skugga-guard/tests/source_search.rs`, `tests/source_search/{rules,allowed}.rs`, `crates/skugga-engine/tests/{restore_target,restore_open_file}.rs`
- Context: a test reads every file that git knows except `*.md` and checks BR-07 against a list of files, each with one purpose. It runs with `cargo test` in the gate job of all three systems, so CI fails on a violation without a workflow change.
- Acceptance criteria:
  - [x] AC-14 `source_search_finds_violations` [P]: nothing is reported in the tree; in a sample tree made at test time, one violation of each kind is reported with file and line: each API name, each device-path text (raw and escaped), each request for write access in a *read* and a *refusal test* file, each program name and `Command::new("format")` outside *harness*, a second *guard* file.
  - [x] A listed file that does not exist is reported.
  - [x] The existing hits are listed or moved as in S19; no test is dropped.
- Verification: GATE; `cargo test --locked -p skugga-guard --test source_search`
- Gate: host [P]

#### T-78 — Ledger and marker where only administrators can write          [x] done
- Type: slice
- Requirements: BR-04, BR-05, FR-11, FR-12
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — access rights, `unsafe` calls
- Depends on: T-75 (Q5), T-77
- Files owned: `crates/skugga-os/{Cargo.toml,src/lib.rs,src/windows/{folder,security}.rs,tests/security.rs}`, `crates/skugga-guard/src/{lib.rs,ledger.rs,ledger/**}`, `crates/skugga-repo/tests/common/{ledger,vhdx}.rs`, `tests/vhdx_harness.rs`, `Cargo.lock`, the allowed list
- Context: the guard reads `%ProgramData%\skugga\test-vhdx\ledger.txt`, found by the known-folder call, and trusts it only as a regular file that administrators alone can write (S22, S23). The harness creates the folders and each new ledger with that owner and access list, and the marker `%ProgramData%\skugga\NO-PHYSICAL-WRITES` on runners. Closes the open security item of T-67.
- Acceptance criteria:
  - [x] [P] The verdict over owner and access list passes Administrators and SYSTEM only; another owner, or a write, delete, change-permission or take-ownership grant to anyone else, fails.
  - [x] [P] A missing, damaged or linked ledger, and one with a second hard link, is empty.
  - [x] [R] `ledger_that_others_can_write_is_empty`: a grant to Users on the file, or on its folder, makes it empty; with the rights restored it is read again.
  - [x] [R] Folders and ledger belong to Administrators, the marker exists, and `harness_cleans_up_after_a_failure` (AC-13) passes.
  - [x] The guard reads no environment variable.
- Verification: GATE; CROSS; `cargo test --locked -p skugga-guard ledger`; RUNNER
- Gate: host + [R]

#### T-79 — The guard examines a disk and refuses it          [x] done
- Type: slice
- Requirements: FR-01, FR-02, FR-04, FR-06, FR-07, BR-01, BR-09, NFR-02
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — `unsafe` disk queries, the refusal of the machine's disks
- Depends on: T-75, T-78
- Files owned: `crates/skugga-os/{Cargo.toml,src/lib.rs,src/windows/disk.rs}`, `crates/skugga-guard/src/{lib,authorize,collect,windows}.rs` and their tests, `tests/refusals.rs`, `crates/skugga-repo/tests/common/{programs,vhdx}.rs`, `tests/vhdx_harness.rs`, the allowed list (`windows.rs` is the *guard* file)
- Context: `authorize(number, operation)` opens the disk without write access, collects the facts and asks the function. The places of BR-02 are reported unknown until T-80 and T-82, so nothing can be authorised yet, and each test asserts the condition named. The harness gains an image without ledger entry, a differencing child and a replaced backing file; cleanup covers them, also after a panic. Split if it does not fit one context.
- Acceptance criteria:
  - [x] AC-06 `refuses_every_disk_of_the_machine` [R]: `GuardRefused` for each; attributes and first and last MiB unchanged; each decision within 5 s.
  - [x] AC-07 `refuses_vhdx_that_is_not_in_the_ledger` [R]: refused for the ledger; content unchanged.
  - [x] AC-09 `refuses_replaced_backing_file` [R]: detached, deleted and made again under the same path without the ledger.
  - [x] AC-10 `refuses_differencing_disk` [R]: parent in the ledger; refused for the parent.
  - [x] AC-12 `ledger_must_be_a_real_file` [R]: missing, damaged and a link to a valid one, each refused; the real ledger is restored also after a failure of the test.
  - [x] [P] with fake queries: a disk that does not exist is `InvalidArgument`; refused access is `Target` naming administrator rights; a query that fails or takes over 5 s is `GuardRefused` naming it.
  - [x] [R] disk number 9999 is `InvalidArgument`.
- Verification: GATE; CROSS; `cargo test --locked -p skugga-guard`; RUNNER for AC-06, AC-07, AC-09, AC-10, AC-12
- Gate: host + [P] + [R]

#### T-80 — Protect the disks that Windows runs from          [x] done
- Type: slice
- Requirements: FR-03, BR-02 (Windows, boot or EFI partition, page files)
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — decides which disks are never written
- Depends on: T-79
- Files owned: `crates/skugga-os/{Cargo.toml,src/lib.rs,src/windows/{places,volume}.rs}`, `crates/skugga-guard/src/{lib,places,authorize,collect,windows}.rs`, `places/tests.rs`, `tests/system_places.rs`, `crates/skugga-repo/tests/common/programs.rs` (two fixed PowerShell queries), the allowed list
- Context: also gives the harness `check(number)`: the same function for a change that has no repository or source. It returns no handle.
- Acceptance criteria:
  - [x] AC-17 `system_places_equal_those_of_windows` [R]: the disks of Windows, the EFI partition and each page file equal what PowerShell reports to the test.
  - [x] [P] A place that cannot be found protects every disk; a volume over several disks protects all of them; a place on a VHDX also protects the disks of its backing file, to the end; a cycle or an endless chain counts as unknown.
  - [x] [R] `accepts_a_ledger_vhdx_without_a_repository`: `check` passes a blank ledger VHDX.
- Verification: GATE; CROSS; `cargo test --locked -p skugga-guard places`; RUNNER
- Gate: host + [P] + [R]

#### T-81 — The harness changes only its own disks; full volume and mount point          [x] done
- Type: slice
- Requirements: FR-15, BR-06, FR-11; windows-storage FR-13 (WS AC-17), FR-06 (WS AC-09)
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — runs programs that partition and format
- Depends on: T-80
- Files owned: `crates/skugga-repo/tests/common/{programs,vhdx,disks}.rs`, `tests/{harness_changes,vhdx_harness,full_volume,linked_directories}.rs`, the allowed list     Must not touch: `repo/src/**` (if `StorageFull` needs a product change, stop and report)
- Context: changes take only a disk or volume object made from an attached image of the same test. Before each one, the harness calls `check`. A volume is its GUID path; a letter is assigned by the harness and checked right before each use. Scripts select by `vdisk file=`, never by a number or letter written in a test.
- Acceptance criteria:
  - [x] AC-18 `harness_changes_only_its_own_disks` [R]: an unlisted attached image, a detached harness disk and a moved drive letter are refused for each kind of change, and no program was started.
  - [x] WS AC-17 `full_volume_is_reported` [R]: repository on a VHDX of 64 MiB, a larger backup gives `StorageFull`, the earlier backup has its full content.
  - [x] WS AC-09 `linked_directories_are_refused_on_windows` [R], mount-point case: a harness volume mounted in place of `packs/` gives `Storage`, nothing changed on that volume. The symlink and junction cases keep running as before.
  - [x] [P] with a fake check and fake programs: a failed check starts nothing; every program of BR-06 starts in one module; fixed queries are apart and take no object.
- Verification: GATE; `cargo test --locked -p skugga-repo --test vhdx_harness`; RUNNER for AC-18, `full_volume_is_reported`, `linked_directories_are_refused_on_windows`, `harness_cleans_up_after_a_failure`
- Gate: host + [R]    Risk/notes: first run of partition and format (A60).

#### T-82 — Protect the disks of the repository          [x] done
- Type: slice
- Requirements: FR-03, BR-02 (repository, source), BR-08
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — resolution across links, shares and VHDX chains
- Depends on: T-81
- Files owned: `crates/skugga-os/{Cargo.toml,src/lib.rs,src/windows/{volume,share}.rs}`, `crates/skugga-guard/src/{lib,repository,places,authorize,windows}.rs`, `repository/tests.rs`, `crates/skugga-repo/tests/guard_repository.rs`, `tests/common/{disks,share}.rs`, the allowed list
- Context: the operation that `authorize` takes cannot be built without a repository. From the path: links, mount points and mapped drives resolved; the volume to all its disks; VHDX to the disks of its backing file; a UNC path to this computer's share of the same name if the same repository id lies there.
- Acceptance criteria:
  - [x] AC-15 `repository_on_the_target_is_refused` [R]: drive letter, volume GUID path, mount point on another volume, junction, mapped drive, loopback share, administrative share, and a repository in a second VHDX whose file lies on the first; each time the refusal names the repository and the content is unchanged.
  - [x] AC-16 `repository_elsewhere_does_not_protect_the_target` [R]: by path, through a loopback share, and the case of S18; each time the target is authorised.
  - [x] [P] with a fake system: same id below a share of the same name counts, also an administrative one; another id does not; a folder that cannot be examined counts; a path that cannot be resolved protects every disk; a source disk of a clone is protected.
- Verification: GATE; CROSS; `cargo test --locked -p skugga-guard repository`; RUNNER for AC-15, AC-16
- Gate: host + [P] + [R]    Risk/notes: a DFS path back to this computer is not recognised (spec risk). That a new drive letter gets an administrative share is [U].

#### T-83 — Write through an authorised disk, after a last look at its identity          [x] done
- Type: slice
- Requirements: FR-01, FR-05, FR-06, FR-07, FR-08
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — the first code that writes to a disk
- Depends on: T-77, T-82
- Files owned: `crates/skugga-guard/src/{lib,authorize,windows}.rs`, `authorize/tests.rs`, `tests/writes.rs`, `crates/skugga-os/src/{lib.rs,windows/disk.rs}` (offline), the allowed list
- Context: the authorised disk has a private constructor, cannot be copied and gives no handle out. After the decision passed, the guard opens the write handle, decides again on it, and writes through that handle only. Right before going offline and right before the first write it compares the identity again.
- Acceptance criteria:
  - [x] AC-11 `changed_identity_stops_before_the_first_write` [P]: size, serial number or backing file changes, before the disk is taken offline and after: `GuardRefused`, 0 writes recorded (S17).
  - [x] AC-08 `writes_to_a_ledger_vhdx` [R]: one sector reads back, all others are unchanged.
  - [x] [R] `detached_disk_is_not_written`: detached after it was authorised gives `GuardRefused`.
  - [x] [R] `authorised_disk_can_be_taken_offline`, on a harness disk.
  - [x] [P] A refused disk is never opened for writing, locked, taken offline or changed (recorded by the fake).
- Verification: GATE; CROSS; `cargo test --locked -p skugga-guard`; RUNNER for AC-08, AC-11 and the two others; then the security review
- Gate: host + [P] + [R]

#### T-84 — Documents and closing checks          [x] done
- Type: docs
- Requirements: NFR-01, the spec's "Required document changes"
- Agent: docs-writer    Priority: P1    Size: S    Parallel group: -
- Difficulty: D1 — the spec lists the changes
- Depends on: T-83, its security review, Q-I
- Files owned: `docs/{architecture,test-plan,status,security}.md`
- Acceptance criteria:
  - [x] Architecture section 9: source and repository protected in every build; the ledger holds file identities; differencing disks refused; `physical-writes` moves to M6 (Q12). Section 2: `skugga-guard` and where `unsafe` is.
  - [x] Test plan section 2: ledger, place and cleanup of the harness; runners get the marker; BR-06 holds for all setup scripts. Section 10: WS AC-17 and the mount-point case of WS AC-09 are no longer pending only if a run showed them, with its number.
  - [x] The contract change to image-restore NFR-02 is recorded (Q-I).
  - [x] The pending items below are listed; [U] is resolved only where a run showed it.
  - [x] CI log: each check under 10 minutes (replaces 90, run 53008800097: slowest 427 s); search: `unsafe` only in `skugga-os` (the test allocator as noted before).
- Verification: GATE; the CI run of P5
- Gate: host + [R]    Risk/notes: then final `qa-verifier` and `code-reviewer`.

### Not verified, and not in this plan
| Item | Environment | State |
|---|---|---|
| Every [R] criterion on Windows 11 (bus type and backing file may differ; the guard can only refuse too much) | [VM] | PENDING, NOT VERIFIED (no rented host) |
| Marker in a development VM; BR-06 for its setup scripts (none exists) | [VM] | PENDING |
| Refusal without administrator rights on real Windows | - | NOT VERIFIED (fake only; the runner is administrator) |
| Disk swapped between the last check and the write | [R] | disk-restore AC-13 |
| Exit code 1 of `GuardRefused` | - | disk-restore (S25) |
| DFS or other share name leading back to this computer | - | not recognised (spec risk) |

### Traceability
| Requirement | Tasks | Verified by |
|---|---|---|
| FR-01 | T-76, T-79, T-83 | AC-01, AC-06 to AC-10 |
| FR-02 | T-76, T-79 | AC-02, AC-12 |
| FR-03 | T-76, T-80, T-82 | AC-03, AC-15 to AC-17 |
| FR-04 | T-76, T-79 | AC-01; the reason asserted in AC-07, AC-10, AC-15 |
| FR-05 | T-77, T-83 | AC-14, inspection |
| FR-06 | T-79, T-83 | AC-08, inspection |
| FR-07 | T-79, T-83 | AC-06 |
| FR-08 | T-83 | AC-11 |
| FR-09, FR-10 | T-76 | AC-01 to AC-05 |
| FR-11, FR-12 | built (T-67); extended in T-78, T-79, T-81 | AC-13 |
| FR-13 | T-77 | AC-14 in the CI gate |
| FR-14 | - | Won't, milestone 3 |
| FR-15 | T-81 | AC-18 |
| BR-01 | T-76, T-79 | AC-01, AC-07 to AC-10 |
| BR-02 | T-76, T-80, T-82 | AC-03, AC-17 |
| BR-03 | T-76 | AC-04, AC-05 |
| BR-04 | T-78 | AC-12, `ledger_that_others_can_write_is_empty` |
| BR-05 | T-76, T-78 | AC-05, inspection |
| BR-06 | T-81 | AC-18 |
| BR-07 | T-77 | AC-14 |
| BR-08 | T-82 | AC-15, AC-16 |
| BR-09 | T-76, T-79 | AC-02 |
| NFR-01 | T-76, T-84 | AC-01 to AC-04 on three systems, inspection |
| NFR-02 | T-79 | AC-06; unit test of the time limit |
| Error cases of the spec | T-79, T-83 | unit tests of T-79, AC-12, `detached_disk_is_not_written` |
| windows-storage AC-17, AC-09 (mount point) | T-81 | the two named tests |
| Required document changes | T-84 | inspection |

| Criterion | Task | Criterion | Task |
|---|---|---|---|
| AC-01 to AC-05 | T-76 | AC-13 | built (T-67), rerun at P2 to P5 |
| AC-06, AC-07, AC-09, AC-10, AC-12 | T-79 | AC-14 | T-77 |
| AC-08, AC-11 | T-83 | AC-15, AC-16 | T-82 |
| AC-17 | T-80 | AC-18 | T-81 |

### Task status log   (orchestrator updates checkboxes; never delete history)
- 2026-12-30: plan created, T-75 to T-84, all todo.
- 2026-12-30: Gate B passed, user approved Q-F (commit per task, pushes P1 to P5 with fix pushes, runs by workflow_dispatch), Q-G and Q-H; Q-I and Q-J by their defaults.
- 2026-12-30: T-75 done, probe run 52806725401 (Windows Server, DiskPart 10.0.26100; branch `feature/probe-what-windows-reports-about-disks`, not merged). Nothing blocks T-78 to T-80.
  - Q1: without any access: bus type, serial, device number, size and sector size (`Geometry`, `PartitionInfo`, `AccessAlignment`), layout with disk GUID. `Length` and `Capacity` need `FILE_READ_DATA` (else error 5). A blank VHDX is bus 15, has no serial and no GUID. A missing disk: open fails with error 2.
  - Q2: `GetStorageDependencyInformation` needs the flags DISK+HOST (DISK alone: error 87). Not virtual: error 0xC03A0015. A VHDX gives 1 entry, a differencing child 2 (child and parent). Backing paths have the volume GUID form and lead to the file.
  - Q3: Windows, system partition (registry and kernel) and page files equal PowerShell (disk 0).
  - Q4: new VHDX online and writable; SAN policy Online All.
  - Q5: with owner and access list for Administrators and SYSTEM only, a token without Administrators is refused (11 of 11), also when set afterwards; without them it is not.
- 2026-12-30: T-76 done, gate and CROSS green on the Mac. For T-78/T-79: compare ledger and backing paths in one form (Windows reports the volume GUID form, the harness writes drive letters); pass only the child of a differencing disk, with `has_parent`; make `decide` crate-private once `authorize` and `check` exist; a place that a search did not find is `NoAnswer`, never an empty list.
- 2026-12-30: T-77 done. T-78 (40584d8) and T-79 built, gate and CROSS green on the Mac, runner pending (P2). `authorize` takes no operation yet; T-82 adds it, and changes the AC-09 and AC-12 checks that expect `PlaceUnknown`.
- 2026-12-31: P2 run 52825062906 green on all jobs, first try; its Windows log shows AC-06, 07, 09, 10, 12, disk 9999, AC-13 and the T-78 rights tests with `ok`. T-78 and T-79 done.
- 2026-12-31: P3 run 52964909824 failed only in the mount-point test (it expected one pack; fixed in a5f0f4c). In run 52970973444 every test job is green, with AC-17, AC-18, WS AC-17 and WS AC-09 `ok`; the macOS arm64 build got no hosted runner and was rerun. T-80 and T-81 done.
- 2026-12-31: T-80 built, gate and CROSS green on the Mac, runner pending (P3). Open for the security review: a ledger VHDX used as a Storage Spaces pool member may not be recognised (not tested); `volume.rs` repeats the `DeviceIoControl` helper of `disk.rs`. For T-82: resolve a repository path before taking it as lying on the volume its name starts with.
- 2026-12-31: T-82 and T-83 built; reviews on f90b543: code review 2 blockers and 6 minor, security 5 medium and 5 low, QA failed on AC-15 only. All blockers and mediums fixed (69c8d03, d769b8c, 12222e9); security re-check: no critical, high or medium finding.
- 2026-12-31: red runs: 52987883205 (AC-15, nested image: `diskpart` did not match it through the mount folder; fixed in 69c8d03) and 53002264572 (two fake tests assumed `/`; fixed in f366768).
- 2026-12-31: run 53008800097 on f366768 green on all jobs, with AC-06 to AC-10 and AC-12 to AC-18 `ok`; Windows shards 253 to 427 s. T-82 and T-83 done.
- 2026-12-31: T-84 done: documents updated; NOT VERIFIED items and open low findings in test plan section 11. reqs/ unchanged (Q-I). The document commit has no CI run yet, and nothing is merged. Open for the user: whether BR-07 should name the further purposes and matches of the source search.

### Metrics (write-guard)
started: 2026-12-30 | finished: 2026-12-31 | size: feature | difficulty: D3
dispatches: task-planner 1, implementer about 11, qa-verifier 1, code-reviewer 1, security-auditor 2, docs-writer 1
escalations: none | review findings: 2 blockers / 5 medium



## Format rules before the freeze (format-freeze FR-14 to FR-17)

Spec: [format-freeze](reqs/format-freeze.md), BR-05 and BR-06, approved 2026-12-30. Branch `feature/record-unreadable-ranges-and-newer-versions`. The rest of format-freeze is still open.

- [x] Region maps judged by the version of their manifest, `unsupported` in `verify` (AC-12, AC-13). Difficulty: D3
- [x] Section with tag 8, "Unreadable ranges": read, checked, written (AC-14, AC-15). Difficulty: D3
- [x] Shown by `list`, warned of by `restore` (AC-16). Difficulty: D2
- [x] format.md, architecture.md, hostile inputs and fuzz seeds. Difficulty: D1

Open: AC-14 to AC-16 build the section by hand, because no command writes it (FR-17). The golden repository gets it when it is made again (FR-07).
- [ ] Follow-up, found in review and older than this change: `expect_known_versions` in `crates/skugga-repo/src/versions.rs` drops `Unsupported` for a manifest of a newer version that cannot be read, so forget and `--retire-damaged` go on. format.md section 10 says that they refuse. Belongs to FR-04.

### Metrics
started: 2026-12-30 | finished: 2026-12-30 | size: feature | difficulty: D3
dispatches: 4 (requirements-auditor:sonnet/high, qa-verifier:sonnet/high, code-reviewer:opus/high, security-auditor:opus/high) | self-implemented tasks: 4
gate reds: 4 (fixture, two long tests, golden.rs) | escalations: none | review findings: 0 blockers / 1 major / 13 minor or lower
spec rounds: 2 | tokens: n/a

## Read the source with several requests in flight

Spec: [parallel-source-reads](reqs/parallel-source-reads.md), approved 2026-12-31. Branch `feature/read-source-in-parallel`.

- [x] `BlockSource` can be read by several threads, image files too (AC-14). Difficulty: D2
- [x] Planner, readers and workers; order of errors; memory limit (AC-01 to AC-13). Difficulty: D3
- [x] Measurements before and after (NFR-01, NFR-02). Difficulty: D1
- [x] architecture.md, and what vss-backup needs from its disk source (FR-25, AC-31). Difficulty: D1

### Metrics
started: 2026-12-31 | finished: 2026-12-31 | size: feature | difficulty: D3
dispatches: 4 (requirements-engineer:opus/high, requirements-auditor:sonnet/high, code-reviewer:opus/high, qa-verifier:sonnet/high) and a second look of the code-reviewer | self-implemented tasks: 4
gate reds: lints only | escalations: none | review findings: 0 blockers / 2 majors / 5 minor, all fixed
spec rounds: 1 | tokens: n/a

## Restore in the order of the packs

Spec: [restore-in-pack-order](reqs/restore-in-pack-order.md), approved 2026-12-31. Branch `feature/restore-in-pack-order`. Gates: fmt, clippy, tests, MSRV check as in CI.

- [x] Repository: first copy of a blob, joined reads of an open pack. Difficulty: D2
- [x] Requests of a window (AC-04). Difficulty: D2
- [x] Threads, order, single reads, limits (AC-01 to AC-03, AC-05 to AC-19). Difficulty: D3
- [x] architecture.md. Difficulty: D1
- [x] The old restore in the benchmark, then P-01 on the PC with the hard disk: 2.9 times faster for the fresh backup, 2.3 times for the scattered one. Difficulty: D1

### Metrics

size: feature | difficulty: D3
dispatches: 4 (requirements-engineer:opus/high, requirements-auditor:sonnet/high, code-reviewer:opus/high, qa-verifier:sonnet/high) | self-implemented tasks: 4
gate reds: 0 | escalations: none | review findings: 0 blockers / 0 major / 13 minor or lower
spec rounds: 1 | tokens: n/a

## Read ahead during verify

Spec: [verify-with-read-ahead](reqs/verify-with-read-ahead.md), approved 2026-12-31. Branch `feature/verify-with-several-threads`. Gates: fmt, clippy, tests, MSRV check, fuzz crate check as in CI.

- [x] Move requests, reader, decoders and memory limit from the engine to the repository crate. Difficulty: D2
- [x] Verify reads ahead, counts what it checks, single reads after a failure (AC-01 to AC-16). Difficulty: D3
- [x] Measurement on the Mac (P-01), architecture.md. Difficulty: D1
- [ ] P-02 on the PC with the hard disk. Difficulty: D1

### Metrics

size: feature | difficulty: D3
dispatches: 3 (requirements-auditor:sonnet/high, code-reviewer:opus/high, qa-verifier:sonnet/high) | self-implemented tasks: 3, and the spec
gate reds: 1 (the growth check of `maintenance_memory_is_bounded`, now with a full buffer and one request of slack) | escalations: none | review findings: code 0 blockers / 0 major / 3 minor, all fixed; tests 3 medium (fixed) / 2 low (the memory limit fixed; AC-09 does not watch for storage calls after the end)
spec rounds: 1 | tokens: n/a

## Plan: Back up the NTFS data volumes of a running Windows disk          spec: reqs/vss-backup.md   planned: 2026-12-31   status: planned

Milestone 3, part 3 of 5. Design: [architecture](docs/architecture.md) sections 2 to 6, 10, 11. Branch `feature/vss-backup`. Engineers: `implementer`, `cpp-engineer` (shim), `security-auditor`, `docs-writer`. Task ids continue.

### Before the first task
- The VSS spike code is not on a branch any more. It is the unreachable commit `f085ce0` (`spike/vss.cpp`, `spike/run.ps1`), which git can delete at any time. Keep it first: `git branch spike/vss f085ce0` (local, never merged). It has a working MSVC build, the lifecycle, the bitmap ioctl and the timeout trap (`IVssAsync::Wait` returns `S_OK` on timeout).

### Approvals needed (nothing below is added, installed or pushed without the user's yes)
| Id | Approval | Needed by |
|---|---|---|
| Q-K | New workspace crate `skugga-windows`, with internal dependencies only, and `skugga-cli` depending on it under `cfg(windows)` | T-91 |
| Q-K | New direct build-dependency `cc` 1.15.0 (already in `Cargo.lock` through `zstd-sys`), for that crate only | T-91 |
| Q-K | New dev-dependency of `skugga-windows`: `windows-sys` 0.61.2, features `Win32_Foundation`, `Win32_System_IO`, `Win32_System_Ioctl` (the reference reader's own bitmap query) | T-97 |
| Q-K | Recommended: do **not** add `windows` (the spec names it; with the shim nothing uses it, S28). If it is wanted all the same: `windows` 0.101, features to be named then | T-91 |
| Q-K | System libraries of the Windows SDK (no crates): `vssapi`, `ole32`, `oleaut32`, `wbemuuid` | T-91 |
| Q-K | `windows-sys` in `skugga-os`: no new feature expected **[U]** (queries lie in `Win32_Storage_FileSystem`, `Win32_System_Ioctl`, `Win32_System_IO`, `Win32_System_SystemInformation`, `Win32_Storage_Vhd`, `Win32_UI_Shell`, all enabled). Anything else is asked again | T-93 |
| Q-L | Commits per task; pushes of `feature/vss-backup` (`git push -u origin feature/vss-backup`) at P1 to P7 with fix pushes; runs by `gh workflow run build --ref feature/vss-backup`. Pull request and merge are asked separately | P1 |
| Q-L | CI change: a further Windows job matrix for the VSS tests (more runner minutes) | T-92 |
| Q-M | Optional, recommended: `brew install mingw-w64`, so that the whole workspace can be linted for `x86_64-pc-windows-gnu` on the Mac. Today only `skugga-os` and `skugga-guard` can, because `zstd-sys` needs a C compiler for the target. That `zstd` builds with it is **[U]** | T-85 |

The shim and the Mac: `build.rs` compiles it only for `target_env = "msvc"`. On the gnu target the Rust declarations are type-checked but not linked; the C++ is neither compiled nor linted on the Mac. Every error in it costs a push, so it stays thin: plain C structs and one function per VSS step.

### Questions for the user (the default holds until answered)
- Q-N (before T-88): may AC-15 and AC-19 measure "within 125 s" and "120 to 130 s" on an injected clock? Default: yes. Real time would add about 4.5 minutes to every test job of every system.
- Q-O (before T-96): is AC-31 met by 4 calls in flight on 4 handles of one device, seen at the call site (S33)? Default: yes.
- Q-P (before T-90): the writers of BR-02 need manifest section 7, which format-freeze defines (BR-04, FR-02) and nothing has built. Build it now, with its AC-04? Default: yes. It is a format change (new non-critical section, format still experimental).
- Q-Q (before T-91): conversion and lock state of BitLocker come from WMI, asked inside the C++ shim (no crate), and only for a partition whose raw boot sector says BitLocker. Default: yes. Any failed query is `EncryptedVolume`.

### Spec ambiguities and contradictions (reqs/ unchanged)
- S28 "New dependency: `windows`" against the shim of architecture section 10: the shim needs none of it.
- S29 BR-02 refers to format-freeze for the record of writers, but format-freeze is part 5 (Q-P).
- S30 "A writer failed before or after the snapshot": status is read after `PrepareForBackup` and after `DoSnapshotSet`, not after `BackupComplete`. A failure makes one new attempt for the whole set, so the test seam is called once per snapshot; tests use the last.
- S31 FR-11 and FR-10: a synchronous VSS call that hangs cannot be interrupted. The engine returns after 120 s and leaves the thread; the snapshot is released when the call returns or the process ends.
- S32 AC-15, AC-19: see Q-N.
- S33 AC-31 "in progress at the device": Windows cannot be asked this reliably; see Q-O.
- S34 AC-30 names image-backup AC-19, a CLI test, so it needs the CLI. Its 20 cancel points use one disk, or the test alone would pass 10 minutes.
- S35 FR-06 is about volumes, the guard's BR-08 resolution returns disks. The guard gets a second answer (volumes), which changes a reviewed module. A repository on an excluded volume of the source disk is allowed.
- S36 BR-04 "the clusters of the bitmap itself": found by reading `$MFT` record 6 of the snapshot with the existing parser. If it cannot be read as expected, that is doubt; a failed read is `Source`.
- S37 An excluded partition is recorded as format-freeze BR-01 says (content 3, encryption 255, file system unknown, serial 0), although that part is not built.
- S38 AC-22 is [VM]. The mapping "access denied to stage privileges" gets an extra [P] test; the criterion stays PENDING. The same for AC-26 and AC-27: extra [P] tests of the decision, never reported as the criterion.
- S39 FR-19 "say so before the snapshot": the disk backup gets a notice to the caller besides progress and report.
- S40 Architecture section 6 is to list `GuardRefused`: no code of this feature raises it; documented only.

### Assumptions / open risks
- A64 **[U]** until the runner shows it: the snapshot device is as long as the partition (BR-05 refuses otherwise, so every backup would fail); `std` opens `\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy<n>`; `fsutil dirty set` leaves a volume that VSS still snapshots (AC-24); the BitLocker WMI namespace is absent on a Server without the feature; `vssadmin add shadowstorage` takes a VHDX volume (AC-20).
- A65 Test volumes are at least 1 GiB (expandable), so that shadow storage stays on the VHDX and not on a disk of the runner.
- A66 4096-byte sectors (AC-04) need `CreateVirtualDisk`; `diskpart` cannot set the sector size. It goes into `skugga-os` and is called by the harness only.
- A67 CI time: Windows shards took 253 to 427 s of the 10 minutes allowed. About 25 new serialized VHDX tests, each 1 to 3 min, would be 45 to 60 min more **[U]**. They run in their own job matrix (`binary(/^vss_/)`), starting with 6 shards; the old 4 shards exclude them. `slice` splits by count, not by time, so the number is tuned from the log at P3 and P6. A single test must stay below 7 min.
- A68 Backups of one disk need reads aligned to the sector (offset, length, buffer); physical disk handles as well as snapshot devices.
- A69 Another session works on verify. No task touches `crates/skugga-repo/src/{verify*,read_ahead*}` or `crates/skugga-repo/tests/verify_*`. Rebase on `main` before P1 and before the merge; `ManifestContent` literals (T-90) are the likely conflict.
- A70 Only Windows Server is tried; Windows 11, BitLocker and fast startup stay NOT VERIFIED.

### Definition of Done (all tasks)
- Formatted, linted, builds; acceptance tests written first with exactly the names of the spec; unit tests for new logic; no skipped or weakened tests; no new warnings; functions at most 40 lines, files at most 400 (C++ too); no dependency, feature or tool without the user's yes; no secrets. No task touches `reqs/**` or the files of A69; `docs/**` and `fuzz/**` only where owned.
- **Hard safety**: nothing writes to a physical disk (the runner's disks count as physical). Tests change only VHDX files that they created, through the harness, under write-guard BR-06. Source disks and volumes are opened for reading only. Snapshots are deleted only by the id of one that the test created. Every [R] test refuses to run off a hosted runner.
- A new file with a name of the source search is listed with its purpose in the same task.
- **GATE** (every task, Mac): `cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`
- **CROSS** (every task that touches `cfg(windows)` code): `cargo clippy --locked --target x86_64-pc-windows-gnu -p skugga-os -p skugga-guard --all-targets -- -D warnings`; with Q-M the whole workspace: `cargo clippy --locked --all-targets --target x86_64-pc-windows-gnu -- -D warnings`
- **RUNNER** (every [R] criterion): the run is green, each named test is in its log with `ok`, and every job took under 10 minutes. A test that is not in the log is a failure. Until then the task is `built, runner pending`, never `done`.
- [VM] items are PENDING / NOT VERIFIED.

### Execution order
Walking skeleton: T-85 (portable path with a fake provider) and T-91 -> T-92 (shim and one real snapshot on the runner).
G1 {T-85, T-91}. Then two tracks in parallel (disjoint files, one worktree each): track A (engine, format, CLI text) T-86 -> T-87 -> T-88 -> T-89 -> T-90; track B (Windows) T-92 -> T-93 -> T-94 -> T-95. Then, one after another: T-96 -> T-97 -> T-98 -> T-99 -> T-100 -> T-101 -> T-102 -> T-103 -> T-104 -> T-105 -> T-106.
Critical path: T-85 -> T-86 -> T-87 -> T-88 -> T-89 -> T-96 -> T-97 -> ... -> T-106.

Push points (Q-L):

| Point | Content | Proves |
|---|---|---|
| P1 | T-85, T-91, T-92 | the shim builds, a snapshot of a VHDX volume lives and goes, job layout |
| P2 | T-86 to T-90, T-93 to T-95 | portable tests on Windows and Linux, queries, harness changes, 4K VHDX |
| P3 | T-96, T-97 | first whole backup equals the snapshot; job times, number of shards |
| P4 | T-98, T-99, T-100 | moments, incremental runs, refusals |
| P5 | T-101, T-102 | repository on the source, release after failure and kill |
| P6 | T-103, T-104 | CLI, image-backup behaviour, job times |
| P7 | fixes of T-105, T-106, then pull request and merge (asked separately) | review findings, documents |

### Tasks

#### T-85 — Portable walking skeleton: back up one data volume of a fake disk          [x] done
- Type: skeleton
- Requirements: FR-01, FR-15, FR-22, FR-23; seam of the spec
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D3 — the traits that every later task and disk-restore build on
- Depends on: none
- Files owned: `crates/skugga-engine/src/{lib.rs,error.rs,backup.rs,probe.rs,report.rs,disk/**}`, `backup/{partitions,region}.rs`, `tests/disk_skeleton.rs`, `tests/support/fake_disk.rs`, `crates/skugga-cli/src/{failure.rs,failure/tests.rs}`     Must not touch: `skugga-repo/**`, `skugga-format/**`
- Context: traits `SnapshotProvider` (a session with one method per VSS step, released on drop, so that stages, time limits and retries are engine logic) and a description of the source disk (partitions, volumes, sector sizes, model, computer name). A composite `BlockSource` reads the tables from the disk and each stored partition from its snapshot. `Error::Snapshot{stage, code}`.
- Acceptance criteria:
  - [ ] `fake_disk_with_one_volume_is_backed_up` [P]: source kind Disk, consistency VSS, both tables equal the disk, content equals the fake snapshot and not the fake disk, computer name in `host`, physical sector size of the disk (a logical one if it is no power of two from logical to 1 MiB), label defaults to the model.
  - [ ] The snapshot is released before the call returns, on success and on failure.
  - [ ] All existing image-backup tests pass unchanged.
- Verification: GATE; `cargo test --locked -p skugga-engine --test disk_skeleton`
- Gate: host [P]

#### T-86 — Decide each partition before the snapshot          [x] done
- Type: slice
- Requirements: FR-03, FR-04, FR-20, BR-01, BR-05, input `--exclude`
- Agent: implementer    Priority: P0    Size: M    Parallel group: track A
- Difficulty: D2 — table of cases over fake descriptions
- Depends on: T-85
- Files owned: `crates/skugga-engine/src/{report.rs,disk/**}`, `tests/disk_plan.rs`, `tests/support/fake_disk.rs`, `crates/skugga-cli/src/commands.rs` (text of new warnings)
- Acceptance criteria:
  - [ ] AC-11 `unsupported_partitions_are_refused` [P]: each case of the last row of BR-01 returns `Unsupported` naming the partition and the option, and no snapshot was requested.
  - [ ] AC-29 `snapshot_of_another_length_is_refused` [P]: one sector longer and one shorter give `Unsupported` naming the partition, nothing stored, snapshot released.
  - [ ] [P] Excluded partitions are recorded without content (S37) and named in the report; an unknown number, or nothing left to store, is `InvalidArgument`; a disk offline or without GPT is refused without a snapshot.
  - [ ] [P] `bitlocker_state_decides_before_the_snapshot`: unlocked is stored with encryption 1 and a notice before the snapshot (S39); locked or converting is `EncryptedVolume` with nothing stored, unless excluded.
- Verification: GATE; `cargo test --locked -p skugga-engine --test disk_plan`
- Gate: host [P]

#### T-87 — Used clusters from the volume bitmap, with doubt          [x] done
- Type: slice
- Requirements: FR-15, FR-16, FR-17, FR-18, BR-04, NFR-01
- Agent: implementer    Priority: P0    Size: M    Parallel group: track A
- Difficulty: D3 — a wrong bit loses data without a trace
- Depends on: T-86
- Files owned: `crates/skugga-engine/src/{probe.rs,ntfs.rs,ntfs/bitmap.rs,disk/**}`, `tests/{disk_doubt,disk_memory}.rs`, `tests/support/fake_disk.rs`
- Context: the bitmap is asked in pieces from a starting cluster and never held whole.
- Acceptance criteria:
  - [ ] AC-23 `doubtful_allocation_means_all_used` [P]: each item of BR-04 stores the whole partition and the report has the reason.
  - [ ] AC-25 `failed_bitmap_query_is_an_error` [P]: a failure at the second piece is `Source`, no fallback.
  - [ ] [P] Everything after the last whole cluster is stored; a short, shifted or oversized answer is an error.
  - [ ] [P] `disk_backup_memory_is_bounded`: at most 512 MiB plus 64 bytes per blob with the counting allocator.
- Verification: GATE; `cargo test --locked -p skugga-engine --test disk_doubt`; `--test disk_memory`
- Gate: host [P]

#### T-88 — Snapshot steps: failures, time limits, writers, waiting          [x] done
- Type: slice
- Requirements: FR-10, FR-11, FR-12, FR-13 (waiting), BR-02, BR-03, NFR-04
- Agent: implementer    Priority: P0    Size: M    Parallel group: track A
- Difficulty: D3 — threads, deadlines, release on every path
- Depends on: T-87, Q-N
- Files owned: `crates/skugga-engine/src/{report.rs,disk/**}`, `tests/disk_snapshot.rs`, `tests/support/fake_disk.rs`, `crates/skugga-cli/src/commands.rs`
- Acceptance criteria:
  - [ ] AC-15 `each_failed_stage_releases_the_snapshot` [P]: each stage fails in turn and one never answers: `Snapshot` names the stage (within 125 s), no backup, everything created was released.
  - [ ] AC-17 `failed_writer_is_retried_and_reported` [P]: failing once gives no warning; failing always gives name and code; both backups exist.
  - [ ] AC-19 `waits_for_another_snapshot` [P]: `0x80042316` for 20 s succeeds; always gives `Snapshot` after 120 to 130 s; one try every 5 s.
  - [ ] [P] A cancel during any step or wait gives `Cancelled` with everything released; the report has the time from request to creation.
- Verification: GATE; `cargo test --locked -p skugga-engine --test disk_snapshot`
- Gate: host [P]

#### T-89 — Aligned reads and the checks at the end of a run          [x] done
- Type: slice
- Requirements: FR-07, FR-14, FR-25 (portable half), error "read error on the snapshot"
- Agent: implementer    Priority: P0    Size: S    Parallel group: track A
- Difficulty: D2 — known arithmetic and one comparison
- Depends on: T-88
- Files owned: `crates/skugga-engine/src/disk/**`, `tests/disk_reads.rs`, `tests/support/fake_disk.rs`
- Acceptance criteria:
  - [ ] [P] Any range into any buffer is served by reads whose offset, length and buffer address are multiples of 512, and of 4096 for such disks (property).
  - [ ] [P] A table or volume place that differs at the end, a snapshot that is gone, or one lost after the last read, is `Source` with no backup; a read error is `Source{offset}`.
- Verification: GATE; `cargo test --locked -p skugga-engine --test disk_reads`
- Gate: host [P]

#### T-90 — Record failed writers in the manifest; list shows them and the computer          [x] done
- Type: slice
- Requirements: BR-02 (manifest), FR-23 (list); format-freeze FR-02, BR-04, BR-06 (order)
- Agent: implementer    Priority: P0    Size: M    Parallel group: track A
- Difficulty: D3 — on-disk format, untrusted input
- Depends on: T-89, Q-P
- Files owned: `crates/skugga-format/src/manifest{.rs,/**}`, `crates/skugga-format/tests/**`, `crates/skugga-repo/src/list.rs`, `tests/{golden,alloc_limits}.rs`, `tests/common/fixture.rs`, `crates/skugga-engine/src/{backup.rs,disk/**}`, `crates/skugga-cli/src/{commands,text}.rs` and its tests, `docs/format.md`, `fuzz/**` (seed)
- Acceptance criteria:
  - [ ] format-freeze AC-04 `failed_writers_round_trip_in_manifest` [P]: 0, 1, 64, 65 and 300 writers, one name of 2000 bytes; committed example bytes; a reader without the section reads the rest.
  - [ ] [P] Each rule of BR-04 broken alone is `Corrupt` on reading and `InvalidArgument` on writing.
  - [ ] [P] `list` marks such a backup with the number and prints the computer name, escaped; image backups list as before.
  - [ ] Golden files unchanged.
- Verification: GATE; `cargo test --locked -p skugga-format`; `cargo +nightly fuzz run fuzz_manifest -- -max_total_time=1800`
- Gate: host [P]

#### T-91 — C++ shim for VSS and the BitLocker state          [x] done
- Type: enabling (T-92, T-96)
- Requirements: FR-08, FR-09, FR-11, FR-20
- Agent: cpp-engineer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D3 — COM, C++ memory, a C ABI that Rust trusts
- Depends on: Q-K, Q-Q
- Files owned: `Cargo.toml`, `Cargo.lock`, `crates/skugga-windows/{Cargo.toml,build.rs,shim/**,src/lib.rs,src/ffi.rs}`
- Context: start from `spike/vss`. One function per step, each with a 120 s limit on the async wait and `QueryStatus`; no exception crosses the boundary; `CoInitializeSecurity` once per process; strings are length-checked UTF-16.
- Acceptance criteria:
  - [ ] Steps: initialise (context backup, type copy), add volumes to one set, gather metadata, prepare, writer status, snapshot, properties (device, id, original volume), still exists, complete, abort, release.
  - [ ] Code 0x80042316 and every HRESULT reach the caller unchanged; a second release is harmless.
  - [ ] BitLocker query: protected, locked, converting; "no namespace" and any failure are distinct answers.
  - [ ] GATE green on the Mac and in the ubuntu build: the shim is skipped off MSVC.
- Verification: GATE; CROSS; compiled first at P1
- Gate: host (build) + [R] at P1    Risk/notes: no C++ compile check on the Mac.

#### T-92 — First real snapshot on the runner          [x] done
- Type: skeleton
- Requirements: FR-08, FR-09, FR-10
- Agent: implementer    Priority: P0    Size: M    Parallel group: track B
- Difficulty: D3 — `unsafe` FFI, first run of the toolchain
- Depends on: T-91, Q-L
- Files owned: `crates/skugga-windows/src/{lib,ffi,vss}.rs`, `tests/vss_lifecycle.rs`, `.config/nextest.toml`, `.github/workflows/ci.yml`, `crates/skugga-guard/tests/source_search/allowed.rs`
- Context: safe wrapper with a record of the calls, a `vhdx` group entry `binary(/^vss_/)` (A67), and the separate job matrix. Uses the harness as it is (one NTFS partition).
- Acceptance criteria:
  - [ ] AC-21 `snapshot_is_of_type_copy` [R]: backup type *copy*, context non-persistent backup.
  - [ ] [R] `snapshot_of_a_harness_volume_is_read_and_released`: first sector reads, `IOCTL_DISK_GET_LENGTH_INFO` equals the partition (A64); after release the read fails.
  - [ ] Every CI job under 10 minutes.
- Verification: GATE; CROSS (Q-M); RUNNER (P1)
- Gate: [R]

#### T-93 — Disk and volume queries of Windows          [x] done
- Type: enabling (T-96)
- Requirements: FR-02, FR-05, FR-15, FR-23, BR-04, BR-05, inputs
- Agent: implementer    Priority: P0    Size: M    Parallel group: track B
- Difficulty: D3 — `unsafe`, parsing answers of ioctls
- Depends on: T-92
- Files owned: `crates/skugga-os/**`, the allowed list
- Acceptance criteria:
  - [ ] Safe functions: disk numbers present; volumes with file system and extents (disk, offset, length); physical sector size; device length; bitmap piece from a cluster; dirty flag; allow extended DASD IO; computer name; is administrator.
  - [ ] [P] Every parser of an answer refuses a cut off or inconsistent one (tests as in `disk.rs`).
  - [ ] No function opens anything for writing.
- Verification: GATE; CROSS; `cargo test --locked -p skugga-os`
- Gate: host + [R] (through T-96)

#### T-94 — Harness: several volumes, cluster sizes, FAT32, 4K sectors          [x] done
- Type: enabling (T-97 to T-104)
- Requirements: write-guard FR-15, BR-06; fixtures of the spec's acceptance criteria
- Agent: implementer    Priority: P0    Size: M    Parallel group: track B
- Difficulty: D3 — runs programs that partition and format
- Depends on: T-93
- Files owned: `crates/skugga-repo/tests/common/**` (not `fixture.rs`), `tests/{harness_changes*,vhdx_harness*}`, `crates/skugga-os/src/{lib.rs,windows/create_image.rs}`, the allowed list
- Acceptance criteria:
  - [ ] Changes: partitions with given sizes; NTFS with 512 B, 4 KiB, 64 KiB; FAT32; add a partition to an attached disk; image of 1 GiB and more; image with 4096-byte sectors (A66); each takes objects only and checks the guard first.
  - [ ] write-guard AC-18 `harness_changes_only_its_own_disks` covers every new kind.
  - [ ] [R] `harness_makes_the_volumes_of_the_tests`: V1, V2, V3 and a 4K disk mount.
- Verification: GATE; `cargo test --locked -p skugga-repo --test harness_changes`; RUNNER (P2)
- Gate: host + [R]

#### T-95 — Harness: dirty flag, dismount, shadow storage, snapshot list and deletion          [x] done
- Type: enabling (T-98, T-100, T-102)
- Requirements: write-guard FR-15, BR-06
- Agent: implementer    Priority: P0    Size: S    Parallel group: track B
- Difficulty: D3 — `vssadmin` can delete snapshots of the machine
- Depends on: T-94
- Files owned: `crates/skugga-repo/tests/common/**` (not `fixture.rs`), `tests/harness_changes*`, the allowed list
- Acceptance criteria:
  - [ ] Changes: `fsutil dirty set`, dismount, limit shadow storage of a harness volume; delete a snapshot only by the id that the test's own provider returned; fixed query `vssadmin list shadows`.
  - [ ] AC-18 refuses each for a foreign or detached disk, with no program started; no form of deletion without an id exists.
- Verification: GATE; `cargo test --locked -p skugga-repo --test harness_changes`; RUNNER (P2)
- Gate: host + [R]

#### T-96 — The Windows disk source and provider          [x] done
- Type: slice
- Requirements: FR-01, FR-05, FR-19, FR-20, FR-25, NFR-03
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — concurrency, the only place that opens source devices
- Depends on: T-89, T-90, T-92, T-93, T-94, Q-O
- Files owned: `crates/skugga-windows/src/**` (not `shim/**`, `ffi.rs`), `tests/vss_device.rs`, the allowed list
- Context: implements the two traits of T-85. One module opens disks and volumes, read only, 4 handles each, and records what it opened.
- Acceptance criteria:
  - [ ] AC-07 `source_opens_are_read_only` [R]: no opened device had write access.
  - [ ] AC-31 `disk_source_serves_four_reads_at_once` [R]: each read returns the bytes of its range and 4 were in flight at once.
  - [ ] [R] `skeleton_backup_of_a_running_volume`: one whole backup through the real provider succeeds.
  - [ ] [P] Access denied becomes `Snapshot` stage "privileges" (S38).
- Verification: GATE; CROSS (Q-M); RUNNER
- Gate: [P] + [R]

#### T-97 — Reference reader; the backup equals the snapshot          [x] done
- Type: slice
- Requirements: FR-01, FR-15, FR-16, FR-22, FR-23
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — the oracle for this feature and disk-restore
- Depends on: T-95, T-96
- Files owned: `crates/skugga-windows/{Cargo.toml,tests/common/**,tests/vss_content.rs}`, `Cargo.lock`, the allowed list
- Context: a provider wrapper calls the test after creation and before release; the reader saves bitmap, used clusters and file hashes with its own ioctl code. Fixtures V1 to V3 (V2 also fragmented, at least 95 % full, compressed files).
- Acceptance criteria:
  - [ ] AC-01 `snapshot_backup_holds_all_used_clusters` [R]
  - [ ] AC-04 `disk_with_4k_sectors_is_backed_up` [R]
  - [ ] AC-08 `backup_records_its_source` [R]
  - [ ] The reader uses no code of the backup (inspection).
- Verification: GATE; RUNNER (P3); job times in the log, shard number adjusted
- Gate: [R]

#### T-98 — One moment: changing files, two volumes, parser agreement          [x] done
- Type: slice
- Requirements: FR-01, FR-08, FR-15, A-03 of the spec
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D2 — tests over the existing path
- Depends on: T-97
- Files owned: `crates/skugga-windows/tests/{vss_moment,vss_parser}.rs`, `tests/common/**`
- Acceptance criteria:
  - [ ] AC-02 `files_match_the_moment_of_the_snapshot` [R]: restored to an image file, mounted through the harness as a VHD with the source detached; hashes equal the reference.
  - [ ] AC-03 `several_volumes_share_one_moment` [R]
  - [ ] AC-05 `portable_parser_agrees_with_windows` [R]
- Verification: GATE; RUNNER
- Gate: [R]    Risk/notes: a failure of AC-05 or AC-02 questions A-03; go back to the spec, do not adjust the test.

#### T-99 — Incremental runs          [x] done
- Type: slice
- Requirements: FR-21
- Agent: implementer    Priority: P1    Size: S    Parallel group: -
- Difficulty: D2 — counting over reference copies
- Depends on: T-97
- Files owned: `crates/skugga-windows/tests/vss_incremental.rs`, `.config/nextest.toml`
- Acceptance criteria:
  - [ ] AC-09 `second_run_stores_only_changed_chunks` [R]
  - [ ] AC-10 `run_without_changes_is_measured` [R]: k and the number of new blobs are in the CI log (nextest hides output of passing tests: `success-output = "immediate"` for this test).
- Verification: GATE; RUNNER
- Gate: [R]

#### T-100 — Refusals and fallback on the runner          [x] done
- Type: slice
- Requirements: FR-04, FR-07, FR-17
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — changes of a partition table during a run
- Depends on: T-95, T-97
- Files owned: `crates/skugga-windows/{src/**,tests/vss_refusals.rs,tests/common/**}` (not `shim/**`)
- Acceptance criteria:
  - [ ] AC-12 `excluded_partition_is_recorded_without_content` [R]
  - [ ] AC-14 `changed_partition_table_creates_no_backup` [R]
  - [ ] AC-24 `dirty_volume_is_stored_in_full` [R]
  - [ ] [R] `volume_without_bitlocker_is_not_refused`: the only part of the BitLocker path the runner can show.
- Verification: GATE; RUNNER (P4)
- Gate: [R]

#### T-101 — Refuse a repository on a volume that is stored          [x] done
- Type: security
- Requirements: FR-06
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — changes the reviewed guard; links, shares, VHDX chains
- Depends on: T-97
- Files owned: `crates/skugga-guard/src/**`, `crates/skugga-windows/src/**` (not `shim/**`), `tests/vss_repository.rs`, the allowed list
- Acceptance criteria:
  - [ ] AC-13 `repository_on_the_source_is_refused` [R]: drive letter, volume path, junction, loopback share, administrative share, and a VHDX whose file lies on the volume: `InvalidArgument`, no snapshot taken.
  - [ ] [P] with a fake system: a volume that cannot be resolved refuses; a repository on another or an excluded volume is accepted.
  - [ ] All tests of write-guard pass unchanged.
- Verification: GATE; CROSS; `cargo test --locked -p skugga-guard`; RUNNER (P5)
- Gate: [P] + [R]

#### T-102 — No snapshot stays: failures, kill, lost snapshot          [x] done
- Type: slice
- Requirements: FR-10, FR-13, FR-14, BR-03, BR-06
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — timing, killed processes, deletion of snapshots
- Depends on: T-95, T-97
- Files owned: `crates/skugga-windows/{src/**,tests/vss_release.rs,tests/common/**}` (not `shim/**`)
- Acceptance criteria:
  - [ ] AC-16 `no_snapshot_is_left` [R]: success, cancel at 10 random moments, read error, full repository; `vssadmin list shadows` has none of the ids of the run.
  - [ ] AC-18 `rerun_after_a_kill_succeeds_at_once` [R]
  - [ ] AC-20 `lost_snapshot_creates_no_backup` [R]: deleted by its id, and overflow of the smallest storage.
- Verification: GATE; RUNNER (P5)
- Gate: [R]

#### T-103 — CLI: `backup --disk`, `--exclude`, `disks`          [x] done
- Type: slice
- Requirements: FR-02, FR-04, FR-19, FR-22, FR-23, NFR-04, document change "CLI"
- Agent: implementer    Priority: P1    Size: M    Parallel group: -
- Difficulty: D2 — arguments and text over a finished engine
- Depends on: T-101, T-102
- Files owned: `crates/skugga-cli/{Cargo.toml,src/**,tests/cli_disk_args.rs,tests/vss_cli_disks.rs}`, `Cargo.lock`, the allowed list
- Acceptance criteria:
  - [ ] AC-28 `cli_lists_disks` [R]: number, size, both partitions with file system and BitLocker state, control characters escaped.
  - [ ] [P] Exactly one of image and `--disk`; `--sector-size` only with an image, `--exclude` only with a disk; exit code 2 otherwise; on Linux `--disk` is `Unsupported`.
  - [ ] [P] Report text: excluded partitions, failed writers, BitLocker notice before the snapshot and in the report, snapshot time. No option selects another provider.
- Verification: GATE; CROSS (Q-M); RUNNER (P6)
- Gate: [P] + [R]

#### T-104 — A disk backup reports like an image backup          [x] done
- Type: slice
- Requirements: FR-22
- Agent: implementer    Priority: P1    Size: M    Parallel group: -
- Difficulty: D2 — existing assertions with another source
- Depends on: T-103
- Files owned: `crates/skugga-windows/tests/{vss_parity.rs,common/**}`, `crates/skugga-cli/tests/vss_cli_disks.rs`
- Acceptance criteria:
  - [ ] AC-30 `disk_backup_reports_like_an_image_backup` [R]: the assertions of image-backup AC-14 (20 cancel points), AC-15, AC-16, AC-17 and AC-19 hold with a disk as the source, none weakened (S34).
  - [ ] Every CI job under 10 minutes.
- Verification: GATE; RUNNER (P6)
- Gate: [R]

#### T-105 — Security review          [x] done
- Type: security
- Requirements: FR-05, FR-06, NFR-03, write-guard BR-06, BR-07
- Agent: security-auditor    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — elevated process, C++ ABI, changed guard
- Depends on: T-104
- Files owned: none (read only); fixes go back to the owning task
- Acceptance criteria:
  - [ ] Reviewed: shim and FFI (memory, writer names), new calls of `skugga-os`, device opens, the guard change, harness changes, snapshot deletion. No open critical, high or medium finding.
- Verification: the auditor's report; re-check after fixes
- Gate: host

#### T-106 — Documents          [x] done
- Type: docs
- Requirements: "Required document changes", NFR-02, NFR-04
- Agent: docs-writer    Priority: P1    Size: S    Parallel group: -
- Difficulty: D1 — the spec lists the changes
- Depends on: T-105
- Files owned: `docs/{architecture,test-plan,status,command-line,usage,troubleshooting,building}.md`, `README.md`
- Acceptance criteria:
  - [ ] Architecture: section 2 (`skugga-windows`), 3 (`SnapshotProvider` as seam, `Allocation` from the Windows bitmap), 4 (what M3 refuses), 6 (`Snapshot`, `GuardRefused`, stage "privileges"), 10 (BR-02, BR-03, [U] resolved only where a run shows it), 11 (findings); section 13 (dependencies as approved).
  - [ ] Test plan: section 7 (zero data chunks for images only; AC-09 on Windows); a section "part 3, not verified" with the table below.
  - [ ] CLI documents: image or `--disk`, `--exclude`, `disks`; building needs MSVC on Windows.
- Verification: GATE; CI run of P7
- Gate: host    Risk/notes: then the final `qa-verifier` and `code-reviewer` pass over the feature.

### Not verified, and not in this plan
| Item | Environment | State |
|---|---|---|
| AC-06 `fast_startup_is_recognised` | [VM] | PENDING, NOT VERIFIED (no rented host) |
| AC-22 `needs_administrator_rights` | [VM] | PENDING, NOT VERIFIED (extra [P] test of the mapping only) |
| AC-26 `unlocked_bitlocker_volume_is_stored_decrypted` | [VM] | PENDING, NOT VERIFIED (FR-19 not shown on a real volume) |
| AC-27 `locked_or_converting_volume_is_refused` | [VM] | PENDING, NOT VERIFIED (FR-20 not shown on a real volume) |
| NFR-02: every [R] criterion once in the VM (needed for the freeze) | [VM] | PENDING, NOT VERIFIED |
| Real disks, vendor storage drivers, databases during a snapshot | - | not verified (spec) |

### Traceability
| Requirement | Tasks | Verified by |
|---|---|---|
| FR-01 | T-85, T-96, T-97, T-98 | AC-01, AC-02, AC-04 |
| FR-02 | T-93, T-103 | AC-28 |
| FR-03, BR-01 | T-86 | AC-11 |
| FR-04 | T-86, T-100 | AC-12 |
| FR-05, NFR-03 | T-93, T-96, T-105 | AC-07, inspection |
| FR-06 | T-101 | AC-13 |
| FR-07 | T-89, T-100 | AC-14 |
| FR-08 | T-91, T-98 | AC-03 |
| FR-09 | T-91, T-92 | AC-21 |
| FR-10 | T-85, T-88, T-102 | AC-15, AC-16, AC-29 |
| FR-11 | T-88, T-91 | AC-15, AC-22 (PENDING) |
| FR-12, BR-02 | T-88, T-90 | AC-17, format-freeze AC-04 |
| FR-13, BR-03, BR-06 | T-88, T-102 | AC-18, AC-19 |
| FR-14 | T-89, T-102 | AC-20 |
| FR-15, FR-16 | T-87, T-97, T-98 | AC-01, AC-05, AC-06 (PENDING) |
| FR-17, BR-04 | T-87, T-100 | AC-23, AC-24, AC-06 (PENDING) |
| FR-18 | T-87 | AC-25 |
| FR-19, FR-20 | T-86, T-91, T-96 | AC-26, AC-27 (PENDING) |
| FR-21 | T-99 | AC-09, AC-10 |
| FR-22 | T-85, T-103, T-104 | AC-08, AC-30 |
| FR-23 | T-85, T-90, T-97 | AC-08 |
| FR-24 | - | Won't, milestone 3 |
| FR-25 | T-89, T-96 | AC-31 |
| BR-05 | T-86 | AC-29 |
| NFR-01 | T-87 | `disk_backup_memory_is_bounded` |
| NFR-02 | - | PENDING [VM] |
| NFR-04 | T-88, T-103 | inspection, report text |
| Required document changes | T-90 (format), T-106 | inspection |

| Criterion | Task | Criterion | Task |
|---|---|---|---|
| AC-01, AC-04, AC-08 | T-97 | AC-15, AC-17, AC-19 | T-88 |
| AC-02, AC-03, AC-05 | T-98 | AC-16, AC-18, AC-20 | T-102 |
| AC-06, AC-22, AC-26, AC-27 | PENDING [VM] | AC-21 | T-92 |
| AC-07, AC-31 | T-96 | AC-23, AC-25 | T-87 |
| AC-09, AC-10 | T-99 | AC-28 | T-103 |
| AC-11, AC-29 | T-86 | AC-30 | T-104 |
| AC-12, AC-14, AC-24 | T-100 | AC-13 | T-101 |

### Task status log   (orchestrator updates checkboxes; never delete history)
- 2026-12-31: plan created, T-85 to T-106, all todo.
- 2026-12-31: Gate B passed, user approved Q-K, Q-L and the default answers to Q-N to Q-Q. Q-M (mingw-w64) not asked, not installed.
- 2026-12-31: T-85 done (a627416), T-91 built (79647e3), MSVC build pending P1. Merged gate green.
- 2026-12-31: P1 pushed (44d5b7d, run 53042370947). T-86 and T-87 done; T-87 goes with the next push.
- 2026-12-31: P1 green, run 53042370947: AC-21 and the read-and-release test pass; 13 writers, none failed; snapshot after 8 to 9 s; reading a released device gives error 2; longest job about 7 min. T-91 and T-92 done.
- 2027-01-01: T-89 and T-90 done. P2 run 53057646717: snapshot devices answer the dirty flag and the bitmap; two test bugs (4K physical sectors on 512 B disks, case of COMPUTERNAME), fixed, run 53058581626.
- 2027-01-01: the 30-minute fuzz run of T-90 is still open (ran 10 minutes).
- 2027-01-01: run 53058581626 green, longest job 420 s. T-93, T-94 and T-95 done.
- 2027-01-01: run 53065367142 green with 5 Windows shards, longest job 414 s. T-96 done: AC-07, AC-31 and the first whole backup of a running volume pass. Until T-101 a repository in a VHDX on a stored volume is not recognised.
- 2027-01-01: T-100, T-101, T-103 and T-104 done (runs 53101719691 to 53110126536). T-102: all built tests pass; the half of AC-20 that deletes a snapshot by its id is not built, because `vssadmin` deletes only another type of snapshot. Open question for the user.
- 2027-01-01: T-97, T-98 and T-99 stay open. AC-01, AC-04, AC-09/10 and the repeated backups fail now and then on clusters of VSS's shadow storage files; AC-03 failed twice with a second numbered block, thought to be the same cause, not confirmed. Open question for the user.
- 2027-01-01: T-105 done. One medium (planted DLL beside the elevated program) fixed and tested on the runner, run 53110126536; no critical or high. Low, listed and not fixed: repository place checked only before the run (L-1); loopback share under another name accepted (L-2, to be documented in T-106); no overall time limit for the BitLocker questions (L-3); COM accepts calls of any local caller (L-4). Not run: secret scanner, dependency CVE check (no tool installed).
- 2027-01-01: T-106 written (a49a4d8). Code review: no blocker, no production bug; two majors fixed (1682f70 AC-21 test, 1760df3 10-minute limits). Minors listed, not fixed: tolerance accepts any value for a unit that changed between reference reads (`compare.rs`); AC-18's 10 s start not asserted; dead code in `ffi.rs`; `vss_repeated.rs` is a diagnostic in the required gate; duplicated helpers in `vss_device.rs`; comment in `fake_clock.rs`. Run 53116640552: only AC-03, AC-04 and the repeated backups fail; longest job 448 s. Still to do: qa-verifier once the open criteria are decided, P7, pull request and merge (asked separately). The `build` job of build.yml keeps its 30-minute limit.
- 2027-01-01: user decided that content checks ignore shadow storage files (906704b, 33b2fcc); AC-03's second block confirmed to be one. T-97, T-98, T-99 and T-106 done.
- 2027-01-01: final QA: 25 criteria pass, AC-06/22/26/27 pending a VM, AC-20 half built, AC-31's snapshot half read nothing (fixed, aa8b4a4). Run 53136098668 green on aa8b4a4, longest job 451 s. Run 53133987548 failed only on `tombstone_of_a_pack_behind_a_link_stays`, an older test, fixed in a session of its own. Open: AC-20 delete-by-id (T-102), pull request and merge.
- 2027-01-01: the user approved a delete-by-id call for the harness (7bc3005, test-only cargo feature). Security review: no finding above low. Run 53146858765 green, longest job 420 s; both halves of AC-20 pass. T-102 done. Lows listed, not fixed: release guard relies on `debug_assertions`; the source search does not check the two feature gates; `vss_delete_snapshot` is `pub` without its own runner check. BR-07 of write-guard.md does not list the new search rule. Open: pull request and merge.
- 2027-01-01: at the user's wish, `vss_repeated.rs` (a diagnostic without a criterion) removed and the snapshot tests cut from 16 shards to 5.

## Plan: Restore a backup to a guarded disk          spec: reqs/disk-restore.md   planned: 2027-01-01   status: planned

Milestone 3, part 4 of 5. Design: [architecture](docs/architecture.md) sections 2 to 6, 9. Branch `feature/restore-to-disk` (from main `e08b910`). Engineers: `implementer`, `security-auditor`, `docs-writer`. Task ids continue.

### Approvals needed (nothing below is added or pushed without the user's yes)
| Id | Approval | Needed by |
|---|---|---|
| Q-R | `windows-sys` 0.61.2 in `skugga-os`: one further feature, `Win32_System_Threading` (`CreateMutexW`, the disk-in-use lock of FR-21). `Win32_Security` is enabled already. Everything else needs no new feature: the offline attribute and `IOCTL_DISK_UPDATE_PROPERTIES` are in `Win32_System_Ioctl`, flushing is `File::sync_all`, and unbuffered access is a flag through `std` | T-108 |
| - | No new crate, no new dependency, no new edge between crates | - |
| Q-S | CI change: a further Windows job matrix `restore-disk` (more runner minutes) | T-110 |
| Q-T | Commits per task; pushes of `feature/restore-to-disk` (`git push -u origin feature/restore-to-disk`) at P1 to P6 with fix pushes; runs by `gh workflow run build --ref feature/restore-to-disk`. Pull request and merge are asked separately | P1 |

### Questions for the user (the default holds until answered)
Items marked **SPEC** change a spec file; **CHECK** would loosen or widen a check.
- Q-U **SPEC CHECK** (before T-111): AC-01 needs the exception of vss-backup AC-01, but its text in disk-restore.md does not have it. Default: the test skips the content of shadow storage clusters, and only of these, if Windows names such a file as their owner (same code as vss-backup), and prints the count. The same words should go into disk-restore.md AC-01 (`requirements-engineer`).
- Q-V **SPEC** (before T-121): "Required document changes" includes `reqs/image-restore.md`. Default: T-121 changes that one bullet and nothing else in `reqs/`.
- Q-R (before T-108): feature as above, or a lock file in `%ProgramData%\skugga` instead? Default: the feature. A lock file would be a second module that writes a file outside the repository, against image-restore NFR-02.
- Q-W **CHECK** (before T-108): the source search lists `offline.rs` as the file that "takes a disk offline, changes nothing else". It gets bringing online and rereading the partition table. Default: yes. The purpose text is widened, and the search newly reports `bring_online` in every other file (stricter).
- Q-X (before T-119): the closing message says how to bring the disk online by naming Disk Management only. Default: yes. Naming `diskpart` or `Set-Disk` would need an exception in the source search.
- Q-Y (before T-111): may a restore test shrink volume V2 if a test takes more than 4 minutes? Default: yes; no spec gives its size. Raising the 5-minute test limit or the 10-minute job limit instead would be **CHECK** and is asked first.
- Q-Z **CHECK** (only if it happens): AC-06 and AC-19 want unchanged content on a disk with a mounted volume, which Windows may write to by itself. Default: flush the volume, wait until two reads are equal, then compare the whole disk. Anything narrower is asked first.

### Spec ambiguities and contradictions (reqs/ unchanged)
- S41 AC-01 and the shadow storage files: Q-U.
- S42 FR-21 "within 1 s": a decision of the guard may take 5 s. The lock is therefore taken at the start of `authorize`, slightly before "authorised". It is a named object, not the disk, so write-guard FR-07 holds.
- S43 The order of architecture section 4 puts the checks of the backup before the checks of the target. FR-21 needs the target first: authorise, sizes, overwrite, then the backup. All of it is phase 1.
- S44 FR-06 and FR-07 want texts with values in `InvalidArgument`, whose `detail` is `&'static str`. It becomes `Cow<'static, str>`.
- S45 "`GuardRefused`": the engine gets a variant `GuardRefused{disk, reason}` with the reason as text, without a dependency on the guard. Exit code 1. Architecture section 6 is to list it.
- S46 "If that fails, the message says that the disk is offline": variant `LeftOffline{source}` with the exit code of its cause. A disk whose identity changed is not brought online either, and gets this message.
- S47 FR-18: the CLI has no handler for Ctrl-C (as image-restore). Ctrl-C is a kill; the engine accepts a cancel.
- S48 AC-13 "no other disk was written": shown by a second VHDX whose whole content is compared, and by the first and last MiB and the attributes of all other disks (as write-guard AC-06).
- S49 "Bytes written" for a disk counts data, zeros, cleared areas of FR-20 and both tables, not the erasure of the table areas.
- S50 FR-15 "all written content": data, zeros, cleared areas, and the table areas outside stored partitions. The tables come after.
- S51 AC-09 does not name FR-20; the clearing belongs to "content".
- S52 "Source detached" (AC-02) and "a backup made of this disk" (AC-18) differ on purpose: Windows changes the identity of a duplicate.

### Assumptions / open risks
- A71 **[U]** until T-110 shows it: unbuffered access and `sync_all` work on the authorised disk handle; Windows shows the restored table after the disk is brought online (else the adapter asks it to reread the table after the last flush); writes to a VHDX that was detached during a restore fail and hit no other disk (write-guard risk).
- A72 **[U]** until T-111 shows it: `chkdsk` without repair ends with 0 on a restored snapshot. This is the largest risk of the feature, so it is tried right after the skeleton. If it does not, stop and ask: AC-02 is not adjusted.
- A73 **[U]** AC-01 writes 13 GiB to fill the target, about 11 GiB to restore and reads both back. Estimated 4 min against a limit of 5, and the runner needs about 30 GiB free. T-110 measures the speed; see Q-Y.
- A74 Only AC-01, AC-02, AC-03 and AC-18 need real snapshots. All other [R] tests restore a backup of a synthetic image or of a fake disk, which makes them much faster.
- A75 Unbuffered writes in the order of the packs may be slow on a hard disk. No criterion measures it; nothing is claimed.
- A76 A parallel session closes format rules: no task touches `crates/skugga-format/**` or `crates/skugga-repo/src/**`. Read back uses the public `Blob::new(..).id()`. Rebase on `main` before P1 and before the merge.
- A77 Only Windows Server is tried. AC-04 and AC-05 are PENDING: no VM run. Real disks, booting and power loss are not verified (spec). A power loss during the one write of the primary table is not modelled.
- A78 The guard and the harness change, so the security review of write-guard is repeated (T-120).

### Definition of Done (all tasks)
- Formatted, linted, builds; acceptance tests written first with exactly the names of the spec; unit tests for new logic; no skipped or weakened tests; no new warnings; functions at most 40 lines, files at most 400; no dependency, feature or tool without the user's yes; no secrets. No task touches `reqs/**` (except Q-V) or the files of A76.
- **Hard safety**: nothing writes to a physical disk (the runner's disks count as physical). Disks are written only through `AuthorisedDisk`, changed only through the harness, and only VHDX files that the test created. No test names a disk by a number (NFR-03). Every [R] test refuses to run off a hosted runner. No [R] test and no `skugga restore --disk` is run on the Mac or on a machine of the user.
- A new file that the source search finds is listed with its purpose in the same task.
- **GATE** (every task, Mac): `cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`
- **CROSS** (code under `cfg(windows)` of `skugga-os` or `skugga-guard`): `cargo clippy --locked --target x86_64-pc-windows-gnu -p skugga-os -p skugga-guard --all-targets -- -D warnings`. `skugga-windows` and the Windows parts of the CLI cannot be linted on the Mac (no mingw); errors there show only in CI.
- **RUNNER** (every [R] criterion): the run is green, each named test is in its log with `ok`, and every job took under 10 minutes. A test that is not in the log is a failure. Until then the task is `built, runner pending`, never `done`.
- [VM] items are PENDING / NOT VERIFIED.

### CI sharding
- New [R] tests of this feature are in binaries named `restore_disk_*` (portable tests are named `disk_restore_*` and stay in the `test` job). The [R] additions to `crates/skugga-guard/tests/writes.rs` stay in the `test` job.
- `.github/workflows/ci.yml`: new job `restore-disk` on `windows-latest`, `-E 'binary(#restore_disk_*)' --partition slice:n/N`, `save-if: false`, temporary files on the work drive, limit 10 min. The `test` job changes to `-E 'not (binary(#vss_*) + binary(#restore_disk_*))'`. The `vss` job is unchanged.
- `.config/nextest.toml`: override `binary(#restore_disk_*)` in test group `vhdx`, `success-output = "immediate"`.
- `N` must not be larger than the number of tests (an empty shard fails): 1 at P1, 3 at P2, 5 from P4, then tuned from the log. Estimated 20 to 25 min of tests in all **[U]**. `slice` splits by count, so AC-01 to AC-03 must be checked to not share a shard that passes 8 min.

### Execution order
Walking skeleton: T-107 (portable, fake disk) and T-110 (first restore on a VHDX of the runner).
Parallel groups: G1 {T-107, T-108, T-109} (engine and CLI failure mapping; guard and os; harness), one worktree each. G2 {T-111, T-112} (test files of `skugga-windows`; engine). G3 {T-116, T-117, T-118} (separate test files only; product fixes go back to the owning task, one at a time).
Everything else one after another: T-110, then G2, T-113, T-114, T-115, G3, T-119, T-120, T-121.
Critical path: T-107 -> T-110 -> T-112 -> T-113 -> T-114 -> T-115 -> T-116 -> T-119 -> T-120 -> T-121.

| Push point | Content | Proves |
|---|---|---|
| P1 | T-107 to T-110 | new job, unbuffered writes to an offline VHDX, A71, throughput |
| P2 | T-111, T-112 | restored snapshot equals and passes `chkdsk` (A72), overwrite rules |
| P3 | T-113, T-114, T-115 | read back, cleared partitions |
| P4 | T-116, T-117, T-118 | failures, detach, kill, two processes, moments; job times |
| P5 | T-119 | CLI |
| P6 | fixes of T-120, T-121, then pull request and merge (asked separately) | review, documents |

### Tasks

#### T-107 — Engine skeleton: restore a backup to a fake disk, in the required phases          [x] done
- Type: skeleton
- Requirements: FR-01, FR-02, FR-03, FR-04, FR-05, FR-06, FR-08, FR-10, FR-11, NFR-02, BR-01, BR-02, BR-05
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D3 — the public trait and the order of destructive writes
- Depends on: none
- Files owned: `crates/skugga-engine/**` (`target.rs`, new `target_disk.rs`, `restore.rs`, `restore/**`, `error.rs`, `report.rs`, construction sites of `InvalidArgument`), `crates/skugga-cli/src/{failure.rs,failure/tests.rs}`     Must not touch: `skugga-format/**`, `skugga-repo/src/**`, `skugga-guard/**`, `skugga-os/**`
- Context: a trait `TargetDisk` (describe, was online, `take_offline`, `bring_online`, `read_at`, `write_at`, `flush`) and an adapter that is a `BlockTarget` and holds the phases. Checks and content are the code of the restore to a file (NFR-02); a file target behaves as before. New entry `restore_to_disk` with options (overwrite, read back) and a notice to the caller; it gets the function that authorises the disk. Names: S44 to S46; `TargetOp` gains `TakeOffline`, `Erase`, `ReadBack{offset}`.
- Acceptance criteria:
  - [ ] AC-07 `unsuitable_disk_is_never_changed` [P]: a guard refusal, one sector larger, one smaller, another sector size, each with overwriting: `GuardRefused` or `InvalidArgument` naming both values, no recorded change.
  - [ ] AC-15 `corrupt_chunk_is_not_written_to_disk` [P]: one changed byte: `Corrupt` names the pack, inside `IncompleteTarget`, and no recorded write has the chunk.
  - [ ] [P] `disk_restore_writes_the_disk_of_the_backup`: offline; zeros to sectors 0 and 1 in the first write; zeros to the rest of the first and last MiB; flush; content, zeros for zero chunks; flush; backup table; flush; primary table; flush. The disk equals the source on all used units and both tables.
  - [ ] [P] Lock check and cancel sit between going offline and the first write (the trait has the hook), and a refusal at the first write counts as before it.
  - [ ] All existing restore tests pass unchanged.
- Verification: GATE; `cargo test --locked -p skugga-engine --test disk_restore_skeleton`
- Gate: host [P]

#### T-108 — Guard and os: read, flush, bring online, one user at a time          [x] done
- Type: enabling (for T-110, T-114, T-116, T-117)
- Requirements: FR-05, FR-09, FR-12, FR-15, FR-21; write-guard FR-05, FR-06, FR-08
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D3 — `unsafe` calls and the only code that writes disks
- Depends on: Q-R, Q-W
- Files owned: `crates/skugga-guard/src/**`, `crates/skugga-os/{Cargo.toml,src/**}`, `crates/skugga-guard/tests/{writes.rs,common/disk.rs,source_search.rs,source_search/rules.rs}`     Must not touch: `source_search/allowed.rs` (T-109), `skugga-engine/**`
- Context: `AuthorisedDisk` gets `read_at`, `flush`, `bring_online`, whether it was online, and the model. The handle for writing is unbuffered; `OpenDisk` aligns the buffers itself, so callers only need whole sectors. The disk-in-use lock is a named mutex `Global\skugga-disk-<n>`, whose existence is the lock, held by the `AuthorisedDisk`.
- Acceptance criteria:
  - [ ] [P] A second `authorize` of a disk in use returns `InvalidArgument` without examining or opening it; the lock is free after drop and after every failure of `authorize`; `check` takes none; a lock that cannot be taken for any other reason refuses.
  - [ ] [P] `bring_online` refuses a changed identity, and refuses once any write was attempted (FR-09).
  - [ ] [P] Aligned reads and writes never touch a sector outside the range.
  - [ ] [P] The source search reports `bring_online` in a file that may not name it; the offline request changes only the offline flag in both directions.
  - [ ] [R] `authorised_disk_reads_back_what_it_wrote` and `authorised_disk_can_return_online`: attributes and all other sectors as expected. Existing guard tests pass unchanged.
- Verification: GATE; CROSS; `cargo test --locked -p skugga-guard`; RUNNER at P1
- Gate: host [P], runner [R]

#### T-109 — Harness: bring online, check a volume, ask about partitions          [x] done
- Type: enabling (for T-110, T-111, T-116, T-118, T-119)
- Requirements: write-guard FR-15, BR-06, BR-07; for AC-02, AC-03, AC-12, AC-21
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D2 — new kinds of change in the existing checked path
- Depends on: none
- Files owned: `crates/skugga-repo/tests/common/{vhdx.rs,vhdx/**,queries.rs,programs.rs,windows_disks.rs}`, `crates/skugga-repo/tests/{harness_changes.rs,harness_changes/**,vhdx_harness/**}`, `crates/skugga-guard/tests/source_search/allowed.rs`     Must not touch: product code
- Context: new changes on a VHDX of the test: online, offline, `chkdsk` without repair on a volume by GUID path, and partitions of given sizes. New fixed queries: offline state, volumes on a disk, file system of each partition. `programs.rs` is over 400 lines: new scripts go into a new file.
- Acceptance criteria:
  - [ ] [P] Each new change is refused for a disk that the check refuses, and no program is started (fake machine).
  - [ ] [R] `harness_changes_only_its_own_disks` covers every new kind.
  - [ ] `source_search_finds_violations` passes; `chkdsk` is started only by the one module.
- Verification: GATE; `cargo test --locked -p skugga-repo --test harness_changes`; RUNNER at P1
- Gate: host [P], runner [R]

#### T-110 — Windows target and the first restore on a VHDX          [x] done
- Type: skeleton
- Requirements: FR-01, FR-05, FR-08, FR-09; CI
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — first real writes, new CI job, unknown behaviour of Windows
- Depends on: T-107, T-108, T-109
- Files owned: `crates/skugga-windows/src/{lib.rs,disk.rs,target.rs}`, `crates/skugga-windows/tests/{restore_disk_skeleton.rs,common/mod.rs,common/synthetic.rs,common/restoring.rs}`, `.github/workflows/ci.yml`, `.config/nextest.toml`
- Context: `WindowsTarget` is the `TargetDisk` over `AuthorisedDisk`, with `Operation::restore` from the path and id of the repository. Time box for the probes of A71: one push and one fix push, then report the findings and ask.
- Acceptance criteria:
  - [ ] [R] `restore_writes_a_virtual_disk`: a backup of a synthetic 64 MiB image is restored to a 64 MiB VHDX; tables and used units equal the image; the disk is offline; brought online by the harness, Windows lists the partitions of the image.
  - [ ] [R] The test prints: speed of filling and restoring 2 GiB, and the result of a write after detaching during a restore.
  - [ ] The job `restore-disk` runs the test, and no other job does.
- Verification: GATE; RUNNER at P1; the findings are written into the status log
- Gate: runner [R]    Risk/notes: decides A71 and A73; Q-Y.

#### T-111 — A restored snapshot equals the reference and Windows accepts it          [x] done
- Type: slice
- Requirements: FR-01, FR-03, BR-04
- Agent: implementer    Priority: P0    Size: M    Parallel group: G2
- Difficulty: D3 — the comparison decides whether data is lost, and A72 is open
- Depends on: T-110; Q-U
- Files owned: `crates/skugga-windows/tests/{restore_disk_content.rs,restore_disk_windows.rs,common/compare_disk.rs}`
- Context: the comparison tool reads the target raw and compares it with the reference copy, without code of the restore. Fixtures, reference reader and exception as in vss-backup AC-01.
- Acceptance criteria:
  - [ ] AC-01 `restored_disk_equals_the_snapshot` [R]: target of the same size filled with 0xFF, backups of V1 to V3: every used cluster equals the reference (except shadow storage, count printed), both tables equal those of the backup, before the target is online.
  - [ ] AC-02 `windows_accepts_the_restored_volume` [R]: source detached, target online: each volume mounts, all file hashes equal those of the snapshot, `chkdsk` without repair ends with 0.
- Verification: RUNNER at P2
- Gate: runner [R]    Risk/notes: AC-04 [VM] stays PENDING.

#### T-112 — Every disk needs `--overwrite`, and the target is described first          [x] done
- Type: slice
- Requirements: FR-07, FR-16 (engine), input `--overwrite`
- Agent: implementer    Priority: P0    Size: S    Parallel group: G2
- Difficulty: D3 — parses untrusted content of a disk
- Depends on: T-110
- Files owned: `crates/skugga-engine/src/{restore.rs,restore/**}`, `tests/disk_restore_found.rs`, `crates/skugga-windows/tests/restore_disk_overwrite.rs`
- Context: a portable classification of what is on the target (GPT with partitions, MBR, damaged GPT, no table) with the existing parser, without changing a parser rule. The notice has number, model, serial number, size, partitions and whether the disk GUID is that of the backup.
- Acceptance criteria:
  - [ ] AC-08 `every_disk_needs_overwrite` [R]: GPT, MBR, damaged GPT, file system in sector 0, zero but one sector, only zeros: without the flag refused, unchanged and as online as before; with it each restore succeeds.
  - [ ] [P] `target_is_described_before_it_is_taken_offline`, with the message of the refusal for each case; any content of the first and last sectors gives a description and no panic (proptest).
- Verification: GATE; `cargo test --locked -p skugga-engine --test disk_restore_found`; RUNNER at P2
- Gate: host [P], runner [R]

#### T-113 — Failure, cancel and interruption in every phase          [x] done
- Type: slice
- Requirements: FR-12, FR-13, FR-14, FR-19, BR-01, BR-05, FR-18
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — a state machine that must never leave a disk that looks complete
- Depends on: T-112
- Files owned: `crates/skugga-engine/src/{target_disk.rs,restore.rs,restore/**}`, `tests/{disk_restore_interrupted,disk_restore_cancel}.rs`, `tests/support/fake_target_disk.rs`
- Context: the fake disk keeps unflushed writes apart, so that they can be lost.
- Acceptance criteria:
  - [ ] AC-10 `interrupted_disk_never_looks_complete` [P]: every n from 0 to N, with and without loss; the state is that of the table of phases (or unchanged if the first write was lost), and a repeated restore succeeds.
  - [ ] AC-14 `cancelled_disk_restore_is_incomplete` [P]: 20 random moments of phase 3: `Cancelled` inside `IncompleteTarget`, no valid primary table.
  - [ ] AC-20 `cancel_has_no_effect_on_the_tables` [P]: cancel after the first write of phase 4: success.
  - [ ] [P] Going offline fails: `Target`, nothing written, online. Returning online fails: the message says that the disk is offline. A disk that was offline stays offline. Prune is deleting: `Locked`.
  - [ ] [P] A write or flush error in phase 3 or 4 is `IncompleteTarget` with `Target` and the offset of a write.
- Verification: GATE; `cargo test --locked -p skugga-engine --test disk_restore_interrupted`; `--test disk_restore_cancel`
- Gate: host [P]

#### T-114 — Read back before the tables; memory bound          [x] done
- Type: slice
- Requirements: FR-15, NFR-01, input `--read-back`
- Agent: implementer    Priority: P1    Size: M    Parallel group: -
- Difficulty: D2 — walks the same maps again
- Depends on: T-113
- Files owned: `crates/skugga-engine/src/{progress.rs,report.rs,restore.rs,restore/**}`, `tests/{disk_restore_read_back,disk_restore_memory}.rs`, `crates/skugga-cli/src/commands.rs` (text of the new phase), `crates/skugga-windows/tests/restore_disk_read_back.rs`
- Context: nothing is kept per chunk: the maps are walked again and each range is compared with its id or with zero. Progress and cancel as in phase 3.
- Acceptance criteria:
  - [ ] AC-09 `operations_have_the_required_order` [P]: the complete order of the spec.
  - [ ] AC-16 `read_back_finds_a_difference` [P]: one changed byte, in data, zeros and table area: `Target` with the offset, no table written, `IncompleteTarget`.
  - [ ] AC-17 `read_back_succeeds_on_a_disk` [R]: success, and the report says that it was read back.
  - [ ] [P] `disk_restore_memory_is_bounded`: at most 512 MiB plus 64 bytes per indexed blob, with the counting allocator, with and without reading back.
- Verification: GATE; `cargo test --locked -p skugga-engine --test disk_restore_read_back`; `--test disk_restore_memory`; RUNNER at P3
- Gate: host [P], runner [R]

#### T-115 — Clear the ends of partitions without content          [x] done
- Type: slice
- Requirements: FR-20, BR-02, outputs of the report
- Agent: implementer    Priority: P0    Size: S    Parallel group: -
- Difficulty: D2 — computed ranges of zeros
- Depends on: T-114
- Files owned: `crates/skugga-engine/src/{report.rs,restore.rs,restore/**}`, `tests/disk_restore_unstored.rs`, `crates/skugga-windows/tests/restore_disk_unstored.rs`
- Context: part of phase 3, and part of what is read back. The report gets the names of partitions without content and whether the backup records BitLocker.
- Acceptance criteria:
  - [ ] [P] First and last MiB, or all of a partition under 2 MiB, are zeros; the middle is not written; a file target gets nothing new.
  - [ ] AC-21 `old_file_system_is_not_found_in_unstored_partition` [R]: an NTFS volume exactly where the backup (of a fake disk with that table) has an excluded partition: after restore and online, Windows finds no file system there.
- Verification: GATE; `cargo test --locked -p skugga-engine --test disk_restore_unstored`; RUNNER at P3
- Gate: host [P], runner [R]

#### T-116 — Failures on a real disk: damage, detach, lost lock          [x] done
- Type: hardware-validation (virtual disk of the runner)
- Requirements: FR-04, FR-08, FR-09, FR-12, FR-13
- Agent: implementer    Priority: P0    Size: M    Parallel group: G3
- Difficulty: D3 — surprise removal and timing
- Depends on: T-115
- Files owned: `crates/skugga-windows/tests/{restore_disk_failures.rs,restore_disk_detached.rs}`
- Acceptance criteria:
  - [ ] AC-06 `damaged_backup_leaves_the_disk_untouched` [R]: deleted pack, damaged map, contradicting manifest, with overwriting: each its error, content unchanged, volume online (Q-Z).
  - [ ] AC-12 `target_stays_offline_after_the_first_write` [R]: success, damaged chunk, cancel in phase 3: offline, no volume of it mounted.
  - [ ] AC-13 `detached_target_is_reported` [R]: `IncompleteTarget` with `Target` within 60 s; no other disk written (S48).
  - [ ] AC-19 `failure_before_the_first_write_changes_nothing` [R]: a cancel, and a lost readers lock (fault storage), between offline and the first write: plain error, content unchanged, online again.
- Verification: RUNNER at P4
- Gate: runner [R]

#### T-117 — Killed restores and two restores at once          [x] done
- Type: hardware-validation
- Requirements: FR-13, FR-14, FR-21
- Agent: implementer    Priority: P0    Size: M    Parallel group: G3
- Difficulty: D3 — processes, kills and a lock between them
- Depends on: T-115
- Files owned: `crates/skugga-windows/tests/restore_disk_processes.rs`
- Acceptance criteria:
  - [ ] AC-11 `killed_disk_restore_can_be_repeated` [R]: 20 random kills: unchanged, no valid primary table, or complete; a repeated restore with overwriting succeeds, also on a disk left offline; the states seen are printed.
  - [ ] AC-22 `disk_in_use_by_another_restore_is_refused` [R]: a child in phase 1 and in phase 3: the second gets `InvalidArgument` within 1 s, nothing changed; the first succeeds.
- Verification: RUNNER at P4
- Gate: runner [R]

#### T-118 — Each incremental backup restores its own moment          [x] done
- Type: slice
- Requirements: FR-01
- Agent: implementer    Priority: P0    Size: S    Parallel group: G3
- Difficulty: D2 — reuses the tools of T-111
- Depends on: T-111, T-115
- Files owned: `crates/skugga-windows/tests/restore_disk_moments.rs`
- Acceptance criteria:
  - [ ] AC-03 `each_incremental_backup_restores_its_own_moment` [R]: three backups with changes in between: each restore has the file hashes of its snapshot, `chkdsk` ends with 0.
- Verification: RUNNER at P4
- Gate: runner [R]

#### T-119 — CLI: `restore <backup> --disk <number>`          [x] done
- Type: slice
- Requirements: FR-16, FR-17, FR-18, BR-03, inputs and exit codes
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — public command that destroys data
- Depends on: T-116, T-117, T-118; Q-X
- Files owned: `crates/skugga-cli/src/{main.rs,commands.rs,disks.rs,disks/**,restore.rs}`, `crates/skugga-cli/tests/{cli_disk_args.rs,restore_disk_cli.rs}`
- Context: either a target path or `--disk`; `--read-back` only with `--disk`; on other systems `--disk` is `Unsupported`. The description goes to standard error before phase 2, the report and BR-03 to standard output. All text of disks and backups is escaped.
- Acceptance criteria:
  - [ ] [P] Both or neither of path and `--disk`, and `--read-back` with a path: exit code 2. Report and closing message for each statement of BR-03, each only if it applies, with control characters escaped.
  - [ ] AC-18 `cli_names_the_target_and_what_to_do` [R]: a backup with a reserved partition, restored to the disk it was made of: all items of FR-16 before the first line of writing; each statement of BR-03 that applies.
- Verification: GATE; `cargo test --locked -p skugga-cli --test cli_disk_args`; RUNNER at P5
- Gate: host [P], runner [R]    Risk/notes: AC-05 [VM] stays PENDING.

#### T-120 — Security review          [x] done
- Type: security
- Requirements: FR-05, FR-21, write-guard FR-05 to FR-08, BR-06, BR-07
- Agent: security-auditor    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — elevated process that overwrites disks
- Depends on: T-119
- Files owned: none (read only); fixes go back to the owning task
- Acceptance criteria:
  - [ ] Reviewed: every new write and attribute call and its path to the guard, the lock (squatting, fail closed), aligned buffers, the source search changes, harness changes, parsing of the target's content, escaped output. No open critical, high or medium finding.
- Verification: the auditor's report; re-check after fixes
- Gate: host

#### T-121 — Documents          [x] done
- Type: docs
- Requirements: "Required document changes"
- Agent: docs-writer    Priority: P1    Size: S    Parallel group: -
- Difficulty: D1 — the spec lists the changes
- Depends on: T-120; Q-V
- Files owned: `docs/{architecture,test-plan,status,command-line,usage,troubleshooting}.md`, `README.md`, one bullet of `reqs/image-restore.md`
- Acceptance criteria:
  - [ ] Architecture section 4: the phases; a target of another size is refused in M3; reading back before the tables; the target stays offline; partitions without content (FR-20). Section 9: the lock of a disk target; `--overwrite` for every disk. Section 6: `TargetOp` gains taking offline, erasing, reading back; the new error variants.
  - [ ] image-restore.md: "Reading the target back" settled for disks, open for image files.
  - [ ] Test plan: section "Milestone 3 part 4: not verified" with the table below, and the exception of shadow storage.
  - [ ] Command line, usage, troubleshooting: `--disk`, `--read-back`, bringing online, duplicate identities.
- Verification: GATE; CI run of P6
- Gate: host    Risk/notes: then the final `qa-verifier` and `code-reviewer` pass over the feature.

### Not verified, and not in this plan
| Item | Environment | State |
|---|---|---|
| AC-04 `windows_11_accepts_the_restored_volume` | [VM] | PENDING, NOT VERIFIED (no VM run) |
| AC-05 `restored_bitlocker_volume_is_readable` | [VM] | PENDING, NOT VERIFIED (text of the statement tested [P] only) |
| A restored system boots; real disks; power loss while writing | - | not verified (spec) |
| Restore points and Previous Versions on a restored volume | [VM] | NOT VERIFIED |

### Traceability
| Requirement | Tasks | Verified by |
|---|---|---|
| FR-01, FR-03 | T-107, T-110, T-111, T-118 | AC-01, AC-02, AC-03, AC-04 (PENDING), AC-05 (PENDING) |
| FR-02 | T-107 | AC-15 |
| FR-04 | T-107, T-116 | AC-06 |
| FR-05, FR-06 | T-107, T-108 | AC-07 |
| FR-07 | T-112 | AC-08 |
| FR-08, FR-09 | T-107, T-108, T-116 | AC-09, AC-12 |
| FR-10, FR-11 | T-107, T-114 | AC-09, AC-10 |
| FR-12, BR-05 | T-113, T-116 | AC-06, AC-19 |
| FR-13, FR-14 | T-113, T-116, T-117 | AC-10, AC-11, AC-13, AC-14 |
| FR-15 | T-108, T-114 | AC-09, AC-16, AC-17 |
| FR-16, FR-17, BR-03 | T-112, T-119 | AC-18, AC-05 (PENDING) |
| FR-18 | T-113, T-119 | AC-14, progress lines in AC-18 |
| FR-19, BR-01 | T-113 | AC-10, AC-20 |
| FR-20, BR-02 | T-115 | AC-21 |
| FR-21 | T-108, T-117 | AC-22 |
| BR-04 | T-111, T-118 | AC-01 before online, `chkdsk` in AC-02 and AC-03 |
| NFR-01 | T-114 | `disk_restore_memory_is_bounded` |
| NFR-02 | T-107 | inspection, existing restore tests |
| NFR-03 | all | inspection |
| Required document changes | T-121 | inspection |

| Criterion | Task | Criterion | Task |
|---|---|---|---|
| AC-01, AC-02 | T-111 | AC-12, AC-13, AC-19, AC-06 | T-116 |
| AC-03 | T-118 | AC-14, AC-10, AC-20 | T-113 |
| AC-04, AC-05 | PENDING [VM] | AC-09, AC-16, AC-17 | T-114 |
| AC-07, AC-15 | T-107 | AC-18 | T-119 |
| AC-08 | T-112 | AC-21 | T-115 |
| AC-11, AC-22 | T-117 | | |

### Task status log   (orchestrator updates checkboxes; never delete history)
- 2027-01-01: plan created, T-107 to T-121, all todo.
- 2027-01-01: T-107 to T-110 done. CI run 53172295840 (push P1) green, all jobs under 10 min. Restore to a VHDX 82 MiB/s (2 GiB), fill 165, read 321; a detach ended the restore in 5 ms with `IncompleteTarget`.
- 2027-01-01: T-111, T-112 done. CI run 53183047952 (P2) green: AC-01, AC-02, AC-08 pass (`chkdsk` 0, A72 holds). Skipped as shadow storage in AC-01: 4 clusters (V2), 2 (V3). AC-01 274 s and AC-02 256 s of the 300 s test limit: thin margin, job about 7.7 min.
- 2027-01-01: T-113 done (tests only; the engine already met AC-10, AC-14, AC-20; 14 planted faults all caught).
- 2027-01-01: T-114 built; AC-17 runner pending. One test of T-107 renamed to `missing_consent_is_refused` because reading back is now supported. The offset of a read-back difference is the start of the chunk.
- 2027-01-01: CI run 53189810082 green, AC-17 passes; Windows test 2/5 took 9.6 min (existing maintenance_memory 377 s), so the Windows test matrix gets a sixth shard. T-115 built; AC-21 runner pending.
- 2027-01-01: CI run 53192665161 green (P3): AC-21 passes; Windows test shards now at most 6.8 min, restore-disk at most 7.9 min.
- 2027-01-01: T-116 to T-118 done. CI run 53199338472 green (P4): AC-03, AC-06, AC-11 (3 unchanged, 13 incomplete, 4 complete of 20 kills), AC-12, AC-13, AC-19, AC-22. AC-06 and AC-19 compare the whole disk with a FAT32 volume on it, because NTFS writes its log on every mount; Q-Z did not arise.
- 2027-01-01 T-119 done: CLI merged, main (#14) merged in; local fmt, clippy (host and Windows), actionlint and tests green. AC-18 waits for CI (P5).
- 2027-01-01 P5: CI 53210699811 green, AC-18 passes; Windows test 1/6 took 9.0 min after merging main.
- 2027-01-01 T-121 done. T-120: 1 medium (links below the repository root are not protected by the guard), 2 low; all three being fixed.
- 2027-01-01 CI 53218933986: a single linked pack was still readable after take_offline, so the restore wrote over it (test VHDX). Fixed by refusing linked pack files (D-6).
- 2027-01-02 CI 53225807633 green, every job under 10 minutes, restore_disk_linked passes. Independent QA and review started.
- 2027-01-02 T-120 done: security re-check closed all three findings; CI 53239191828 green, cached data of the old volume did not reach the restored disk. QA: 20 criteria pass, AC-04/05 pending; review: 0 blockers, 0 majors.

### Auto decisions
id | step | gate/prompt | chosen | alternatives | rationale
--|--|--|--|--|--
D-1 | plan | Q-R, Q-S, Q-T (feature flag, CI job, branch pushes) | yes | ask first | routine under the user's "keep going"; PR and merge still asked
D-2 | plan | Gate B | approved as produced | wait | --auto
D-3 | plan | Q-U AC-01 shadow-storage exception | apply in the test as vss-backup does; spec text unchanged, reported as open | amend spec now | the task brief expected the exception; a spec edit needs the user
D-4 | plan | Q-V to Q-Y | planner defaults | - | Q-V is a document change the spec requires; Q-W only adds a search hit
D-5 | plan | Q-Z (narrower compare than whole disk) | ask if it arises | - | would loosen a check
D-6 | T-120 | linked pack file | refuse a restore to a disk if any pack of the index is a link | ask the guard for each link; keep the second lookup only | the second lookup does not protect; refusing is narrower than the spec allows, changes nothing on the disk

### Open follow-ups
- Before physical disks: refuse a write-protected disk in phase 1 (it is now taken offline and reported incomplete); a repository on the target through a share name this computer does not have (DFS) is not seen.
- Review minors: keep the reason in `LeftOffline`; delete the unused `reread_table`; pass an authorised disk instead of a closure; simplify the disk-only hooks of `BlockTarget`; one enum for file or disk in the CLI.
- QA: AC-01 takes up to 274 s of the 300 s test limit; no test checks `RestoreReport.unreadable`; the CLI restores even if the target description cannot be printed.
- Spec: AC-01 lacks the shadow-storage exception; write-guard BR-08 names only the repository path; disk-restore does not name the refusal of linked packs (D-6).

### Metrics
started: 2027-01-01T14:41Z | finished: 2027-01-02T03:12Z | size: feature | difficulty: D3
dispatches: 25 (task-planner:sonnet/high x2, implementer:opus/high x12, implementer:sonnet/high x3, implementer:sonnet/medium x2, security-auditor:opus/high x2, docs-writer:sonnet/medium x2, qa-verifier:sonnet/high x1, code-reviewer:opus/high x1), plus resumed agents | self-implemented tasks: 0
gate reds: 3 (source search locally; CI 53218933986, 53224481067) | escalations: none | review findings: 0/0/5 (security: 0 high, 1 medium, 2 low, all closed)
spec rounds: 0 | tokens: n/a

## Feature: Restore refuses unsafe targets (disk-restore FR-22, FR-23)

Spec: reqs/disk-restore.md 1.1 (AC-23 to AC-25), approved by the user 2027-01-02. Branch `bugfix/restore-refuses-unsafe-targets`.

- [ ] T-122 (D3) failing VHDX tests AC-23 to AC-25; red in CI (`gh workflow run build.yml --ref <branch>`)
- [ ] T-123 (D3) FR-22 serial matching in the guard, with fake-computer unit tests
- [ ] T-124 (D3) FR-23 `Reason::WriteProtected` in `authorize`, with unit tests
- [ ] T-125 (D1) docs: architecture section 4, usage, test-plan, follow-up list; CI green

### Auto decisions
id | step | gate/prompt | chosen | alternatives | rationale
--|--|--|--|--|--
D-7 | plan | Gate B | no separate question | ask | the approved card holds the design
