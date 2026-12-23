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
- A10 No progress sink in M1 (no requirement asks for one); it arrives with `imgtool-engine` in M2.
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
- Files owned (may modify): `Cargo.toml`, `Cargo.lock`, `clippy.toml`, `.gitignore`, `.gitattributes`, `LICENSE-MIT`, `LICENSE-APACHE`, `crates/imgtool-format/**`, `crates/imgtool-repo/**`, `fuzz/**`, `docs/format.md` (A1 only)     Must not touch: `reqs/**`
- Context: proves the whole path (workspace, zstd C build, local storage, tests, nightly fuzzing) and freezes the layout so later tasks own disjoint files. Format sections 1, 3, 4; architecture sections 2, 3.
- Setup:
  - Edition 2024, `rust-version = "1.91"`, `license = "MIT OR Apache-2.0"`; copyright holder "imgtool contributors". `fuzz/` is excluded from the workspace.
  - All M1 dependencies declared now: blake3, zstd (default features off, so no legacy decoders), getrandom, thiserror; proptest and tempfile for tests. Dependencies built optimised in dev and test profiles.
  - Clippy budgets as in `~/.claude/rules/rust.md`. `#![forbid(unsafe_code)]` goes in each `lib.rs`, not in a manifest lint table (test binaries need a counting allocator).
  - `.gitignore` covers `target/`, `.scratch/`, fuzz build output, corpus and artifacts. `.gitattributes` marks `crates/imgtool-repo/tests/data/**` binary.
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
- Verification: GATE; `cargo test --locked -p imgtool-repo --test create`; `cargo +nightly fuzz run fuzz_config -- -max_total_time=60`
- Gate: host    Risk/notes: first crate downloads need network; blake3 and proptest are not in the local cache.

#### T-02 — Blob identity, compression and pack file layout          [x] done
- Type: slice
- Requirements: FR-03, FR-05, FR-07, FR-08, FR-18
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D3 — untrusted input and bounded decompression
- Depends on: T-01
- Files owned (may modify): `crates/imgtool-format/src/{blob,pack}.rs` and submodules under `src/{blob,pack}/`, `crates/imgtool-format/tests/blob_pack.rs`     Must not touch: other modules, `crates/imgtool-repo/**`, manifests, `lib.rs`
- Context: format sections 5, 6, 12. Pure functions over bytes; the directory entry type is reused by the index (T-05).
- Acceptance criteria (verifiable):
  - [ ] AC-07 `blob_id_matches_golden_vectors`: fixed inputs for both types give the committed ids, and the same bytes give different ids per type.
  - [ ] AC-09 `incompressible_blob_is_stored_raw`: 256 KiB of random bytes gives encoding raw, stored length 262 144.
  - [ ] Decoding returns data only after the id matches; a changed content byte of a raw blob gives `Corrupt`.
  - [ ] A zstd blob whose output is longer or shorter than the declared raw length, or with trailing bytes or a second frame, gives `Corrupt`; output never exceeds the declared length.
  - [ ] Data blobs from 1 byte to the chunk size and map blobs to 2 MiB are accepted; empty and one above the limit give a typed error.
  - [ ] Pack header, records, directory and footer round-trip; footer hash, total length, record ranges, overlap, 1 GiB and 2^20 limits are checked with checked arithmetic.
  - [ ] A bounded record walk (used by `fuzz_pack`) returns records or a typed error on arbitrary bytes.
- Verification: GATE; `cargo test --locked -p imgtool-format --test blob_pack`
- Gate: host    Risk/notes: repository-level repair by record walk is not required in M1.

#### T-03 — Manifest and region map layout          [x] done
- Type: slice
- Requirements: FR-03, FR-18, FR-19, FR-20
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D3 — untrusted input with many cross-field rules
- Depends on: T-01
- Files owned (may modify): `crates/imgtool-format/src/{manifest,region_map}.rs` and submodules under `src/{manifest,region_map}/`, `crates/imgtool-format/tests/manifest_map.rs`, `docs/format.md` (A1 only)     Must not touch: other modules, `crates/imgtool-repo/**`, manifests, `lib.rs`
- Context: format sections 4, 8, 9, 12. Parsing takes the repository chunk size, because region counts depend on it. Assumptions A1 and A2 apply.
- Acceptance criteria (verifiable):
  - [ ] AC-33 `rejects_non_canonical_region_map`: an unused chunk with an id, a data chunk with no used units, and a set padding bit each give `Corrupt`.
  - [ ] AC-34 `unknown_critical_section_is_rejected`: gives `Unsupported`.
  - [ ] AC-35 `unknown_optional_section_is_skipped`: known content is returned.
  - [ ] Every section and region map round-trips to identical bytes.
  - [ ] A table rejects with `Corrupt`: unlisted enum values, non-zero reserved bytes, repeated non-repeatable section, wrong region count, stream length not a multiple of the sector size or above 64 TiB, overlapping streams, more than 512 sections or 128 streams, raw extent above 1 MiB, string above 1 KiB or not UTF-8, any overflow.
- Verification: GATE; `cargo test --locked -p imgtool-format --test manifest_map`
- Gate: host    Risk/notes: counts are compared with remaining bytes before any buffer is reserved.

#### T-04 — Fault-injecting storage and interrupted creation          [x] done
- Type: enabling (enables AC-13, AC-15, AC-16, AC-18, AC-19, AC-22, AC-25, BR-03)
- Requirements: FR-01
- Agent: implementer    Priority: P0    Size: M    Parallel group: G1
- Difficulty: D2 — test harness in known territory, but it is the oracle for every crash test
- Depends on: T-01
- Files owned (may modify): `crates/imgtool-repo/tests/common/{mod,fault_storage}.rs`, `crates/imgtool-repo/tests/{fault_storage,create_interrupted}.rs`     Must not touch: `src/**`
- Context: a wrapper around the real local storage (test plan section 5), built early so the writer is developed against it.
- Acceptance criteria (verifiable):
  - [ ] AC-04 `interrupted_create_is_not_a_repository`: creation stopped after each storage step before `repo.cfg` is published gives `NotARepository`; the number of steps swept is asserted to be above zero.
  - [ ] Self-tests prove each mode takes effect: operation log in order (including flush and rename); stop after operation n; drop or cut unflushed bytes (A7); "no space" at byte n for a chosen object kind, as a real `StorageFull` error; all operations fail from step n and later recover; lock confirmation fails; a published file is truncated or altered.
  - [ ] Locks are released when the wrapped handle is dropped, also after a simulated crash.
- Verification: GATE; `cargo test --locked -p imgtool-repo --test fault_storage --test create_interrupted`
- Gate: host    Risk/notes: a fault mode that silently does nothing makes later tests pass vacuously.

#### T-05 — Index files, tombstones and the in-memory index          [x] done
- Type: slice
- Requirements: FR-03, FR-06, FR-18, NFR-01
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — untrusted input parsing and a hard memory limit
- Depends on: T-02
- Files owned (may modify): `crates/imgtool-format/src/{index,tombstone}.rs`, `crates/imgtool-format/tests/index_tombstone.rs`, `crates/imgtool-repo/src/mem_index.rs` and `src/mem_index/`, `crates/imgtool-repo/tests/index_memory.rs`, `crates/imgtool-repo/tests/support/counting_alloc.rs`     Must not touch: other modules, `lib.rs`
- Context: format sections 7, 9 (tombstone), 12. The in-memory index must answer "is this id stored", return every location of an id, and accept new entries during a session.
- Acceptance criteria (verifiable):
  - [ ] Index and tombstone files round-trip to identical bytes; limits (256 MiB, 16 MiB, per-pack blob count, ranges inside the pack, no overlap) are checked; superseded ids are preserved.
  - [ ] NFR-01 `index_memory_per_blob`: 1 000 000 synthetic entries retain at most 64 bytes each, measured by counting allocator, both after loading from index files and after inserting as a session does.
  - [ ] An id present in two packs returns both locations; indexes named as superseded are ignored.
  - [ ] Entries for a pack that is absent or has another length can be excluded from deduplication (A6).
- Verification: GATE; `cargo test --locked -p imgtool-format --test index_tombstone`; `cargo test --locked -p imgtool-repo --test index_memory -- --nocapture` (prints bytes per blob)
- Gate: host    Risk/notes: see the `HashMap` risk above.

#### T-06 — Write blobs, commit a manifest and read it back          [x] done
- Type: slice
- Requirements: FR-05, FR-06, FR-09, FR-10, BR-01, BR-02, BR-03
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D3 — commit ordering that all crash safety rests on, and the public API
- Depends on: T-03, T-04, T-05
- Files owned (may modify): `crates/imgtool-repo/src/error.rs` (add variants only), `crates/imgtool-repo/src/{session,pack_writer,commit,reader,list,cancel,repository}.rs` and their submodules, `crates/imgtool-repo/tests/{commit.rs,common/**}`     Must not touch: `crates/imgtool-format/**`, `mem_index`, `rebuild.rs`, `lib.rs`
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
- Verification: GATE; `cargo test --locked -p imgtool-repo --test commit`
- Gate: host    Risk/notes: the largest task. Limit checks may be tested through injected lower limits.

#### T-07 — Session guards: locks, cancel, leftovers, newer minor version          [ ] committed, review pending
- Type: slice
- Requirements: FR-04, FR-14, FR-15, FR-16, FR-17
- Agent: implementer    Priority: P0    Size: S    Parallel group: G2
- Difficulty: D3 — cross-process locking and ordering against commit
- Depends on: T-06
- Files owned (may modify): `crates/imgtool-repo/src/{session,commit,cancel}.rs` and their submodules, `crates/imgtool-repo/src/storage.rs` and `src/storage/`, `crates/imgtool-repo/tests/session_guards.rs`     Must not touch: `reader.rs`, `list.rs`, `mem_index`, `rebuild.rs`, `tests/common/**`
- Context: architecture section 7 (steps 1 and 4, locking).
- Acceptance criteria (verifiable):
  - [ ] AC-06 `newer_minor_version_is_read_only`: with minor 1, backups can be read and starting a session gives `Unsupported`.
  - [ ] AC-20 `cancel_creates_no_backup`: stored blobs, cancel, then `Cancelled` and an unchanged list; the token is checked at least once per blob.
  - [ ] AC-21 `leftover_tmp_files_are_removed`: `tmp/` is empty after session start and published files are unchanged.
  - [ ] AC-24 `second_writer_is_refused`: against a session in another process (the test binary re-executed), `Locked` within 1 s, and the first commits.
  - [ ] AC-25 `lost_lock_prevents_commit`: a lock handle that returns errors gives an error and no manifest.
  - [ ] `tmp/` is never touched without the writer lock.
- Verification: GATE; `cargo test --locked -p imgtool-repo --test session_guards`
- Gate: host    Risk/notes: the child process needs a ready handshake and a timeout, and is killed on every exit path.

#### T-08 — List and read in the presence of damage          [x] done
- Type: slice
- Requirements: FR-08, FR-12, FR-13, BR-01
- Agent: implementer    Priority: P0    Size: S    Parallel group: G2
- Difficulty: D2 — new logic over existing verified parsers
- Depends on: T-06
- Files owned (may modify): `crates/imgtool-repo/src/{reader,list}.rs` and their submodules, `crates/imgtool-repo/tests/damage.rs`     Must not touch: `session.rs`, `commit.rs`, `storage*`, `tests/common/**`, `rebuild.rs`
- Context: spec "Listing, locks and recovery" and Error Cases; A5.
- Acceptance criteria (verifiable):
  - [ ] AC-11 `corrupt_blob_is_detected` (property): any one changed byte of a record gives `Corrupt` naming the pack or the original bytes, never different bytes; a raw content byte always gives `Corrupt`.
  - [ ] AC-23 `damaged_manifest_is_reported_separately`: three backups, one changed byte, gives two valid and one damaged with its file name.
  - [ ] AC-26 `missing_pack_is_reported`: `Missing` names the deleted pack and blobs in other packs are readable.
  - [ ] A damaged index gives `Corrupt` naming it for blobs only it lists; other backups stay readable.
  - [ ] The list is sorted by creation time, ignores names outside the format's patterns, and takes the shared reader lock.
- Verification: GATE; `cargo test --locked -p imgtool-repo --test damage`
- Gate: host    Risk/notes: public signatures from T-06 do not change.

#### T-09 — Interruption keeps earlier backups          [ ] committed, review pending
- Type: slice
- Requirements: FR-11, FR-21, BR-01
- Agent: implementer    Priority: P0    Size: M    Parallel group: G3
- Difficulty: D3 — crash consistency under every failure point
- Depends on: T-07, T-08
- Files owned (may modify): `crates/imgtool-repo/src/{session,pack_writer,commit}.rs` and their submodules, `crates/imgtool-repo/src/storage.rs` and `src/storage/`, `crates/imgtool-repo/tests/{crash_safety.rs,process_kill.rs,common/**}`     Must not touch: `reader.rs`, `list.rs`, `rebuild.rs`, `mem_index`
- Context: the point of the milestone. "Earlier backup" means full content recorded before the action and compared byte for byte after. Small pack size and index interval, so the second session publishes several packs and at least one index before commit.
- Acceptance criteria (verifiable):
  - [ ] AC-15 `crash_at_every_step_keeps_earlier_backups`: for every n from 0 to N the earlier backup reads back identically and the second is absent or complete.
  - [ ] AC-16 `unflushed_writes_lost_keeps_earlier_backups`: the same with unflushed bytes dropped and cut short.
  - [ ] AC-17 `killed_process_keeps_earlier_backups`: a child killed at 50 random moments; the earlier backup is identical and a new session commits. The seed is printed, and at least 25 kills are asserted to land before commit.
  - [ ] AC-18 `full_storage_keeps_earlier_backups`: "no space" during a pack, an index and a manifest write each give `StorageFull` and an identical earlier backup.
  - [ ] AC-19 `lost_storage_keeps_earlier_backups`: failure from every step n gives `Storage` (with the operation); after recovery the earlier backup is identical and a new session commits.
  - [ ] AC-22 `reuses_indexed_packs_after_interruption`: stopped after the first index is published, the indexed blobs are not written again.
- Verification: GATE; `cargo test --locked -p imgtool-repo --test crash_safety --test process_kill -- --nocapture`
- Gate: host    Risk/notes: a failure here is a protocol bug; fix it in `src`, never by narrowing the sweep.

#### T-10 — Rebuild the index and read an intact duplicate          [x] done
- Type: slice
- Requirements: FR-22, FR-23
- Agent: implementer    Priority: P1    Size: S    Parallel group: G3
- Difficulty: D2 — reuses the pack and index parsers and the writer lock
- Depends on: T-07, T-08
- Files owned (may modify): `crates/imgtool-repo/src/{rebuild,reader}.rs` and their submodules, `crates/imgtool-repo/tests/recovery.rs`     Must not touch: `session.rs`, `commit.rs`, `pack_writer.rs`, `storage*`, `tests/common/**`
- Context: format section 7; A5.
- Acceptance criteria (verifiable):
  - [ ] AC-27 `rebuilds_index_from_packs`: with all index files deleted, a rebuild makes every backup read back identically.
  - [ ] AC-28 `reads_intact_duplicate_copy`: a blob in two packs with one copy damaged returns the correct bytes (try both orders: damaged copy first and second).
  - [ ] Rebuild holds the writer lock, is refused on a newer minor version, honours cancel, reports unreadable packs and continues, and supersedes damaged indexes without modifying published files.
- Verification: GATE; `cargo test --locked -p imgtool-repo --test recovery`
- Gate: host    Risk/notes: none.

#### T-11 — Format conformance: round trip, limits, arbitrary bytes, golden repository          [x] done
- Type: slice
- Requirements: FR-18, NFR-02
- Agent: implementer    Priority: P0    Size: M    Parallel group: G3
- Difficulty: D2 — tests over finished parsers with an existing harness
- Depends on: T-03, T-05, T-06
- Files owned (may modify): `crates/imgtool-format/tests/conformance.rs`, `crates/imgtool-repo/tests/{golden.rs,alloc_limits.rs,data/**}`, `crates/imgtool-repo/tests/support/counting_alloc.rs`, `crates/imgtool-format/src/**` (fixes only)     Must not touch: `crates/imgtool-repo/src/**`, `tests/common/**`
- Context: the cross-format criteria, one named test each.
- Acceptance criteria (verifiable):
  - [ ] AC-29 `format_round_trip` (property): config, index, manifest, tombstone and region map encode and parse back equal.
  - [ ] AC-31 `rejects_values_outside_limits`: every row of format.md section 12 accepted at the maximum and `Corrupt` one above.
  - [ ] AC-32 `arbitrary_bytes_never_panic` (property): arbitrary bytes, and valid files changed with a corrected checksum, give a value or typed error for every parser.
  - [ ] AC-30 `golden_repository_is_readable`: the committed repository reads with the recorded content and re-encoded metadata is byte-identical. The test reads a temporary copy; regeneration is a separate ignored test, run once.
  - [ ] NFR-02 `parsing_allocation_is_bounded`: each parser stays within 4 times the file size plus 1 MiB, including hostile counts; decompression output stays within the declared raw length.
- Verification: GATE; `cargo test --locked -p imgtool-format --test conformance`; `cargo test --locked -p imgtool-repo --test golden --test alloc_limits`; `git status --porcelain crates/imgtool-repo/tests/data` is unchanged by a test run
- Gate: host    Risk/notes: the golden repository holds small synthetic data only; git does not keep its empty directories.

#### T-12 — Fuzz all M1 parsers and close the milestone          [ ] todo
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
- Verification: GATE; `cargo +nightly fuzz build`, then for each target `cargo +nightly fuzz run <target> -- -max_total_time=1800` (background; up to 7 in parallel on 10 cores); `time cargo test --locked`; `grep -rnE "unsafe |std::(fs|os|net)|cfg\((windows|unix|target_os)" crates/imgtool-format/src` prints nothing; `grep -rnE "/dev/|PhysicalDrive|PHYSICALDRIVE" crates/*/src` prints nothing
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
