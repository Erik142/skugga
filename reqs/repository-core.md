## Feature: Store and read backups in a crash-safe repository
status:            ready
priority:          must
version:           1.0

### Problem Statement
A disk backup is only worth having if it can be read back after something went wrong, including during a later backup. Milestone 1 delivers the storage foundation: a versioned repository that stores each distinct chunk once, makes a backup visible only when it is complete, and detects damage. It runs entirely on portable code with synthetic data; no disk, volume or Windows API is involved.

Constraints: byte layout per [format.md](../docs/format.md); commit and lock protocol per [architecture.md section 7](../docs/architecture.md); Rust 1.91; synchronous API.

Terms: *blob* = a stored data chunk or region map. *Session* = one writer's work from taking the lock to commit or abort. *Published* = renamed to its final name.

### Actors
| Actor | Human/System | Description |
|---|---|---|
| Engine | System | Library code (milestone 2 onwards) that writes and reads backups |
| Storage | System | Local directory or SMB share; can fail, fill up or disappear |
| Developer | Human | Runs the tests; approves format changes |

### Functional Requirements
- FR-01 [Must]: When asked to create a repository in an empty or absent directory, the system shall create one that can be opened.
- FR-02 [Must]: If the target directory is not empty, then the system shall refuse to create a repository there.
- FR-03 [Must]: If a file has an unknown major version or incompatible flag, then the system shall refuse it with `Unsupported`.
- FR-04 [Must]: If a repository has a higher minor version, then the system shall refuse write sessions.
- FR-05 [Must]: When a blob is stored, the system shall return the id defined in format.md section 5.
- FR-06 [Must]: When a blob with an already indexed id is stored, the system shall not write it again.
- FR-07 [Must]: The system shall store a blob uncompressed when compression does not make it smaller.
- FR-08 [Must]: When a blob is read, the system shall verify its id before returning data.
- FR-09 [Must]: When a session commits, the system shall publish the manifest after every pack and index it needs.
- FR-10 [Must]: If a manifest refers to a missing blob, then the system shall refuse the commit.
- FR-11 [Must]: If a session ends without a commit for any reason, then every earlier backup shall remain readable with identical content.
- FR-12 [Must]: The system shall list only backups whose manifest is valid.
- FR-13 [Must]: The system shall report invalid manifests separately from valid backups.
- FR-14 [Must]: While one session is open, the system shall refuse a second session with `Locked`.
- FR-15 [Must]: If the writer lock cannot be confirmed immediately before commit, then the system shall refuse the commit.
- FR-16 [Must]: When a session starts, the system shall remove unpublished files left in `tmp/`.
- FR-17 [Must]: When cancelled, the system shall end the session with `Cancelled` and without a manifest.
- FR-18 [Must]: If parsed input violates format.md, then the system shall return a typed error without panicking.
- FR-19 [Must]: The system shall reject unknown critical sections.
- FR-20 [Must]: The system shall skip unknown non-critical sections.
- FR-21 [Should]: When a session follows an interrupted one, the system shall reuse blobs from packs the interrupted session had indexed.
- FR-22 [Should]: When index files are missing, the system shall rebuild the index from pack files on request.
- FR-23 [Could]: If one copy of a duplicated blob is damaged, then the system shall return an intact copy.
- FR-24 [Won't, milestone 2]: Prune, forget and whole-repository verify.

### Business Rules
- BR-01: A manifest is published -> the backup exists. No other file or state decides this.
- BR-02: A file is published -> it is never modified.
- BR-03: Success is reported -> the manifest was read back and all its blobs and pack lengths were checked.

### Inputs
| Name | Type | Required | Constraints |
|---|---|---|---|
| Repository path | path | yes | Local path or mounted/UNC share |
| Chunk size | integer | no | Power of two, 64 KiB to 4 MiB; default 256 KiB |
| Blob | bytes + type | yes | 1 byte to chunk size (data) or 2 MiB (map) |
| Manifest | structure | yes | Limits in format.md section 12 |
| Cancel token | object | yes | Checked at least once per blob |

### Outputs
| Name | Type | Constraints |
|---|---|---|
| Blob id | 32 bytes | Same input, type and format version give the same id |
| Backup id | 16 bytes | Random, unique per backup |
| Backup list | valid backups + damaged entries | Sorted by creation time |
| Session report | counts | Blobs seen, new blobs, raw and stored bytes added |

### Error Cases
| Condition | Expected behaviour |
|---|---|
| Directory not empty at creation | `NotEmpty`; directory unchanged |
| No `repo.cfg` | `NotARepository` |
| Chunk size outside limits | `InvalidArgument`; nothing created |
| Storage full | `StorageFull`; session ends; earlier backups intact |
| Storage disappears | `Storage{op}`; session ends; earlier backups intact |
| Damaged pack, index or manifest | `Corrupt{object}` naming the file |
| Pack file missing | `Missing{object}` |
| Second writer | `Locked` within 1 s |
| Blob larger than the limit | `InvalidArgument`; session stays usable |

### Acceptance Criteria
One criterion = one test. "Earlier backup" means a committed backup whose full content was recorded before the action.

**Creation and versions**
- AC-01 `creates_repository_that_opens` (FR-01): Given an empty directory, When a repository is created and reopened, Then the configured chunk size and repository id are returned.
- AC-02 `refuses_create_in_nonempty_directory` (FR-02): Given a directory containing one file, When creation is requested, Then `NotEmpty` is returned And the directory listing is unchanged.
- AC-03 `rejects_chunk_size_outside_limits` (FR-01): Given sizes 32 KiB, 65 537 bytes and 8 MiB, When creation is requested, Then each returns `InvalidArgument` And nothing is created.
- AC-04 `interrupted_create_is_not_a_repository` (FR-01): Given creation is stopped after each storage step before `repo.cfg` is published, When the directory is opened, Then `NotARepository` is returned.
- AC-05 `refuses_unknown_major_or_incompatible_flag` (FR-03): Given a config with major version 2, and another with an unknown incompatible flag, When opened, Then both return `Unsupported`.
- AC-06 `newer_minor_version_is_read_only` (FR-04): Given a repository with minor version 1, When opened, Then backups can be read And starting a session returns `Unsupported`.

**Blobs**
- AC-07 `blob_id_matches_golden_vectors` (FR-05): Given fixed inputs for both blob types, When stored, Then the ids equal the committed values And the same bytes give different ids per type.
- AC-08 `stores_duplicate_blob_once` (FR-06): Given the same blob stored twice in one session and once in a later session, When both have committed, Then exactly one copy exists in all packs And the later report shows 0 new data blobs.
- AC-09 `incompressible_blob_is_stored_raw` (FR-07): Given 256 KiB of random bytes, When stored, Then its encoding is raw And its stored length is 262 144.
- AC-10 `blob_round_trip` (FR-08, property): Given arbitrary blobs from 1 byte to the chunk size, When stored, committed, reopened and read, Then the bytes are identical.
- AC-11 `corrupt_blob_is_detected` (FR-08, property): Given a committed blob, When any one byte of its record is changed, Then reading returns `Corrupt` naming the pack or the original bytes, never different bytes And for a raw-encoded blob a changed content byte always returns `Corrupt`.
- AC-12 `oversized_blob_is_rejected` (FR-05): Given a blob one byte above the limit, When stored, Then `InvalidArgument` is returned And a valid blob can still be stored and committed.

**Commit and interruption**
- AC-13 `manifest_is_published_last` (FR-09): Given a storage that records operations, When a session commits, Then each pack and index is flushed before its rename And the manifest rename follows all of them.
- AC-14 `refuses_commit_with_missing_blob` (FR-10): Given a manifest containing an id never stored, When committed, Then `Missing` is returned And the backup list is unchanged.
- AC-15 `crash_at_every_step_keeps_earlier_backups` (FR-11): Given an earlier backup and a second session with N storage operations, When storage stops after operation n, for every n from 0 to N, Then the earlier backup reads back identically And the second is either absent or complete.
- AC-16 `unflushed_writes_lost_keeps_earlier_backups` (FR-11): Given AC-15, When writes not yet flushed are also dropped or cut short, Then the same result holds.
- AC-17 `killed_process_keeps_earlier_backups` (FR-11): Given a child process writing a session, When it is killed at 50 random moments, Then the earlier backup reads back identically And a new session can start and commit.
- AC-18 `full_storage_keeps_earlier_backups` (FR-11): Given storage that reports "no space" during a pack, index or manifest write, When a session runs, Then `StorageFull` is returned And the earlier backup reads back identically.
- AC-19 `lost_storage_keeps_earlier_backups` (FR-11): Given storage whose operations all fail from step n and later recover, When a session runs, Then `Storage` is returned And after recovery the earlier backup reads back identically And a new session commits.
- AC-20 `cancel_creates_no_backup` (FR-17): Given a session with stored blobs, When cancelled before commit, Then `Cancelled` is returned And the backup list is unchanged.
- AC-21 `leftover_tmp_files_are_removed` (FR-16): Given files left in `tmp/`, When a session starts, Then `tmp/` is empty And published files are unchanged.
- AC-22 `reuses_indexed_packs_after_interruption` (FR-21): Given a session stopped after its first index was published, When the same blobs are stored again, Then blobs in that index are not written again.

**Listing, locks and recovery**
- AC-23 `damaged_manifest_is_reported_separately` (FR-12, FR-13): Given three backups, one with a changed manifest byte, When listed, Then two are valid And one is reported as damaged with its file name.
- AC-24 `second_writer_is_refused` (FR-14): Given an open session in another process, When a second starts, Then `Locked` is returned within 1 s And the first can commit.
- AC-25 `lost_lock_prevents_commit` (FR-15): Given a session whose lock handle returns errors, When it commits, Then an error is returned And no manifest is published.
- AC-26 `missing_pack_is_reported` (FR-08): Given a committed backup, When one pack is deleted and its blob read, Then `Missing` names that pack And blobs in other packs are readable.
- AC-27 `rebuilds_index_from_packs` (FR-22): Given all index files are deleted, When a rebuild is requested, Then every backup reads back identically.
- AC-28 `reads_intact_duplicate_copy` (FR-23): Given a blob present in two packs, one copy damaged, When read, Then the correct bytes are returned.

**Parsers**
- AC-29 `format_round_trip` (FR-18, property): Given any valid config, index, manifest, tombstone or region map, When encoded and parsed, Then the result equals the original.
- AC-30 `golden_repository_is_readable` (FR-18): Given the repository committed as test data, When read, Then its content equals the recorded content And re-encoding its metadata gives identical bytes.
- AC-31 `rejects_values_outside_limits` (FR-18): Given a table with each limit in format.md section 12 at its maximum and one above, When parsed, Then the maximum is accepted And one above is rejected with `Corrupt`.
- AC-32 `arbitrary_bytes_never_panic` (FR-18, property): Given arbitrary bytes, and valid files with random changes and a corrected checksum, When parsed, Then a value or typed error is returned.
- AC-33 `rejects_non_canonical_region_map` (FR-18): Given a map with an unused chunk that has an id, a data chunk with no used units, or a set padding bit, When parsed, Then each returns `Corrupt`.
- AC-34 `unknown_critical_section_is_rejected` (FR-19): Given a manifest with an unknown critical section, When parsed, Then `Unsupported` is returned.
- AC-35 `unknown_optional_section_is_skipped` (FR-20): Given a manifest with an unknown non-critical section, When parsed, Then the known content is returned.

### Non-Functional Requirements
- NFR-01: The index uses at most 64 bytes of memory per blob, measured with 1 000 000 synthetic entries.
- NFR-02: Parsing a file never allocates more than 4 times the file's size plus 1 MiB; decompression never exceeds the declared raw length plus the decoder's own state.
- NFR-03: `imgtool-format` contains no `unsafe`, file access or OS-specific code.
- NFR-04: All milestone 1 tests except fuzzing finish within 5 minutes on the development Mac.
- NFR-05: Each milestone 1 fuzz target runs 30 minutes without a finding.
- NFR-06: No code in milestone 1 opens a disk or volume device.

### Verification
| Requirement | Method |
|---|---|
| FR-01 to FR-23 | Test: the AC naming that FR, on macOS |
| NFR-01, NFR-02 | Test with a counting allocator |
| NFR-03, NFR-06 | `#![forbid(unsafe_code)]` plus inspection |
| NFR-04 | Measured test run |
| NFR-05 | Fuzz log (cargo-fuzz); otherwise NOT VERIFIED |

Not verified by milestone 1: Windows and SMB behaviour of flush, rename and lock (milestone 3), and real power loss.

### Out of Scope
- Reading or writing raw disk image files; GPT and NTFS parsing - milestone 2.
- Reading or writing disks, volumes, VHDX files; VSS; the write guard - milestone 3.
- Prune, forget, verify, chunk-size tuning - milestone 2. Tombstone parsing is included because the format defines it.
- CLI - milestone 2.
- Encryption - reserved in the format only.
- Several simultaneous writers - not needed for one-machine backups.

### Assumptions
- A-01: One writer at a time per repository is acceptable, including when several PCs share it.
- A-02: Losing at most the current backup after a NAS power cut is acceptable.
- A-03: The format may change without migration until the end of milestone 3.

### Open Questions
- [x] Approve format 1.0, architecture and test plan? Approved. - owner: user
- [x] Licence: `MIT OR Apache-2.0` or GPL-3.0-or-later? `MIT OR Apache-2.0`. - owner: user
- [x] May nightly Rust and cargo-fuzz be installed on the Mac? Yes; both are installed. - owner: user
