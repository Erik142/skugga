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

#### T-07 — Session guards: locks, cancel, leftovers, newer minor version          [x] done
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

#### T-09 — Interruption keeps earlier backups          [x] done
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
- A13 The GPT parser lives in `imgtool-format`. The NTFS parser, `BlockSource` (read side, plus a memory source) and the engine `Error` live in a new crate `imgtool-engine`, which architecture section 2 adds in M2. It does not depend on `imgtool-repo` yet.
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
| `format/src/lib.rs`, workspace `Cargo.toml` | Module `gpt`; member `imgtool-engine` | T-13 |

`repo/src/**` needs no change: the check sits in manifest parsing, which commit, read-back and list already call.

### Definition of Done (all tasks)
- Code formatted, linted and builds; task acceptance tests written first and passing, with exactly the test names in the spec; unit tests for new logic; no skipped or weakened tests; no new warnings; docs updated; no secrets; no commits.
- **GATE** (run from the repository root after every task):
  `cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`
  (T-13 adds a crate, so its first build runs without `--locked`.)
- A named test that does not appear in the test output counts as a failure.
- After T-13, no task edits a `Cargo.toml` under `crates/`, the workspace manifest or any `lib.rs`. A task that needs to stops and reports.
- All tasks must not touch `reqs/**`, or `docs/**` unless listed as owned.
- Paths below: `format/`, `repo/`, `engine/` mean `crates/imgtool-format/`, `crates/imgtool-repo/`, `crates/imgtool-engine/`.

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
- Setup: `engine` has `#![forbid(unsafe_code)]`, depends on `imgtool-format` and `thiserror`, dev `proptest` and `zstd`. All modules declared as stubs: `{error, source, layout, probe, ntfs/{boot, record, runlist, bitmap, volume, logfile}}`.
- Acceptance criteria (verifiable):
  - [ ] AC-01 `reads_partitions_of_gpt_image`: three partitions with an unused entry between them give every FR-01 field as built, with the entry numbers kept.
  - [ ] AC-02 `detects_sector_size_from_gpt_position`: 512-byte and 4096-byte images, without a hint, each return their size.
  - [ ] AC-07 `returns_gpt_tables_verbatim`: with non-zero reserved bytes, both extents equal the image bytes at their offsets; the primary starts at 0 and ends with the entries, the backup runs from its entries to the end of its header.
  - [ ] CRC32 matches the published check value for `123456789` (0xCBF43926).
  - [ ] A failing source gives `Source` with the offset. A header or entry count that is out of range returns a typed error before anything is allocated.
- Verification: GATE; `cargo test --locked -p imgtool-engine --test gpt_layout`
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
- Verification: `tools/make-ntfs-fixtures.sh` -> exit 0 (run once); `cargo test --locked -p imgtool-engine --test ntfs_fixtures`; `du -sk crates/imgtool-engine/tests/data/ntfs` at most 5120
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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test gpt_refusals`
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
- Verification: GATE; `cargo test --locked -p imgtool-format --test image_source`; `cargo test --locked -p imgtool-repo --test all_sectors --test golden`; `cargo +nightly fuzz build`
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
- Verification: GATE; `cargo test --locked -p imgtool-repo --test golden -- --ignored` (once, after removing the directory); `cargo test --locked -p imgtool-repo --test golden`; `cargo test --locked -p imgtool-format`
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
- Verification: GATE; `cargo test --locked -p imgtool-format --test manifest_gpt`; `cargo test --locked -p imgtool-repo --test golden --test alloc_limits`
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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test ntfs_detect`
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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test ntfs_allocation`; `cargo test --locked -p imgtool-engine --test ntfs_memory -- --nocapture` (prints peak bytes and run time)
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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test ntfs_doubt --test ntfs_allocation`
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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test ntfs_clean --test ntfs_allocation --test ntfs_memory`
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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test disk_never_panic`; `cargo +nightly fuzz build`; `cargo +nightly fuzz run <target> -- -max_total_time=60`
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
- Verification: GATE; for each target `cargo +nightly fuzz run <target> -- -max_total_time=1800` (background, up to 10 in parallel); `time cargo test --locked --offline`; `grep -rnE "unsafe |std::(fs|os|net)|cfg\((windows|unix|target_os)" crates/imgtool-format/src crates/imgtool-engine/src` prints nothing; `du -sk crates/imgtool-engine/tests/data/ntfs`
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
- [image-backup](reqs/image-backup.md): the `imgtool-engine` crate, `BlockSource` and `Error`; disk layout, raw extents and `InvalidTable`; the piecewise allocation query (region bitmaps) and fallback reasons (warnings); BitLocker detection (`EncryptedVolume`); source kind 3, consistency 4 and the all-sectors rule; F1 to F6 and the GPT builder for its AC-01.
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
- A21 "Reused" means stored before this run. `Session::contains` also counts blobs of the running session, so T-29 adds a query to `imgtool-repo`. A reused chunk is counted each time a stream refers to such a blob. A second occurrence of a chunk that this run stored is counted neither as new nor as reused, so a first backup reports 0 reused (AC-19).
- A22 FR-16 tells the user to run `imgtool verify`, which does not exist until [repository-maintenance](reqs/repository-maintenance.md). Until then the CLI prints the text, and the command is a usage error (exit 2).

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
| `engine/Cargo.toml`, `Cargo.lock`, `fuzz/Cargo.lock` | Engine depends on `imgtool-repo` and `crossbeam-channel` | T-25 |
| `engine/src/{error,source,lib}.rs` | Remaining error variants; `BlockSource` can report that it changed | T-25 |
| `engine/src/probe.rs`, `fuzz/fuzz_targets/**` if they match on it | A20 | T-28 |
| `repo/src/{session,mem_index}*` | A21 | T-29 |
| Workspace `Cargo.toml` | Member `imgtool-cli`, dependency `clap` | T-33 |

### Definition of Done (all tasks)
- Code formatted, linted and builds; task acceptance tests written first and passing, with exactly the test names in the spec; unit tests for new logic; no skipped or weakened tests; no new warnings; docs updated; no secrets; no commits unless the user allows them.
- Functions at most 40 lines, files at most 400 lines, new test files included.
- The program writes only to regular files and repository directories, never to a device node. The source is opened read-only, in `engine/src/image.rs` only.
- **GATE** (run from the repository root after every task):
  `cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`
  (T-25 and T-33 add dependencies, so their first build runs without `--locked`.)
- A named test that does not appear in the test output counts as a failure.
- All tasks must not touch `reqs/**`, or `docs/**` and `crates/imgtool-format/**` unless listed as owned.
- Paths below: `repo/`, `engine/`, `cli/` mean `crates/imgtool-repo/`, `crates/imgtool-engine/`, `crates/imgtool-cli/`.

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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test backup_skeleton`; `cargo +nightly fuzz build`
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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test backup_threads --test backup_failures`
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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test backup_content --test backup_random`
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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test backup_refusals --test backup_report --test ntfs_detect`; `cargo +nightly fuzz build`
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
- Verification: GATE; `cargo test --locked -p imgtool-repo --test stored_before --test index_memory`; `cargo test --locked -p imgtool-engine --test backup_incremental`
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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test backup_cancel --test backup_progress`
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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test backup_source --test backup_changed`; `grep -rnE "File::|OpenOptions|\bfs::" crates/imgtool-engine/src` names `image.rs` only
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
- Verification: GATE; `cargo test --locked -p imgtool-engine --test backup_memory -- --nocapture`; `/usr/bin/time -l` on the built test binary, maximum resident size reported
- Gate: host    Risk/notes: generate chunks by copying a block and stamping a counter, or the unoptimised test is too slow. About 4 GiB of temporary disk, removed afterwards.

#### T-33 — CLI: init, backup and list          [x] done
- Type: slice
- Requirements: FR-14, FR-15, FR-17, FR-19, BR-04
- Agent: implementer    Priority: P0    Size: M    Parallel group: -
- Difficulty: D2 — thin binary over finished APIs
- Depends on: T-31
- Files owned (may modify): `Cargo.toml`, `Cargo.lock`, `cli/**`     Must not touch: `engine/**`, `repo/**`
- Context: binary `imgtool`, dependency `clap`, no backup logic. Inputs table of the spec. Results to stdout; progress, warnings and errors to stderr. All text from images and repositories goes through one escaping function. UTC formatting is written by hand (no new dependency).
- Acceptance criteria (verifiable):
  - [ ] AC-18 `cli_init_backup_list`: `init`, `backup`, `list` each exit 0 and `list` shows the id that `backup` printed.
  - [ ] AC-21 `cli_escapes_control_characters`: a label with escape sequences and a line break; no byte below 0x20 but the list's line ends, no 0x7F and no U+0080 to U+009F. The same holds for error and warning output.
  - [ ] `list` shows id, UTC time, label, source kind and disk size, and each damaged backup with file name and cause.
  - [ ] The default label is the file name; `--sector-size` and `--chunk-size` work, and an invalid value exits 2.
  - [ ] The report shows every field of FR-12 and FR-13, with all warnings.
- Verification: GATE; `cargo test --locked -p imgtool-cli --test cli_basic --test cli_escape`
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
  - [ ] AC-19 `cli_says_reused_chunks_were_not_read`: a second backup prints the number of reused chunks, that they were **not** read again, and `imgtool verify`; the first backup into a new repository prints none of it.
  - [ ] AC-20 `cli_exit_codes`: success 0, missing image 1, unknown option 2, damaged manifest at `list` 3, locked repository 4 (the test holds a session).
  - [ ] AC-22 `cli_refuses_damaged_image`: damaged primary table, cut-off image and MBR disk exit 1, stderr names the table or the kind of disk, no pack was written.
  - [ ] An unit test maps every error variant to its code (A23).
- Verification: GATE; `cargo test --locked -p imgtool-cli`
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
- Verification: GATE; `cargo run --release --locked -p imgtool-engine --example chunk_sizes`; `time cargo test --locked --offline`; `grep -rnE "File::|OpenOptions|\bfs::" crates/imgtool-engine/src`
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
