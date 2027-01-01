## Feature: Verify backups and reclaim space
status:            ready
priority:          must
version:           1.0

### Problem Statement
A repository grows with every backup, and stored data can decay unnoticed. Later backups reference old chunks without reading them, so one damaged chunk can spoil many backups that were all reported as successful. This feature reads stored data back, and removes backups the user no longer wants. It is the only code that deletes published files, so any doubt must stop it.

Milestone 2, part 4 of 4. Needs [image-backup](image-backup.md); its end-to-end tests also use [image-restore](image-restore.md).

**Decision for the second M2 gate** (see Q5): a backup reports success when its new data was committed and everything it references is indexed in packs of the right length. It does *not* read reused chunks. `verify` does, and reads everything by default. The CLI says so after each backup that reused chunks (FR-16 of image-backup).

Constraints: protocol per [architecture sections 7 and 8](../docs/architecture.md); [format.md](../docs/format.md) sections 7 and 9.

Terms: *live* = referenced by a manifest that exists, directly or through a map. *Kept copy* = the one copy of a live blob that prune relies on (BR-07). *Dead pack* = a pack that holds no kept copy. *Tombstone* = the record that a pack is to be deleted. *Mark* = finding all live blobs. *Sweep* = deleting packs. *Age* = time since a tombstone was written, by the clock of the storage. *Durable* = the content is flushed and, on Unix, so is every directory in which a name was added or removed.

### Actors
| Actor | Human/System | Description |
|---|---|---|
| User | Human | Decides which backups to keep |
| Script | System | Runs verify and prune regularly |
| Other client | System | May back up or restore at the same time, or have lost its lock |

### Functional Requirements
**Verify**
- FR-01 [Must]: When asked to verify, the system shall read every copy of every blob that the chosen backups reference, once, and check it against its id. Without a choice, that means all backups.
- FR-02 [Must]: The system shall check every manifest, region map, index, tombstone and pack length against the format, the header, directory and footer of each indexed pack, which must agree with the index, and that the raw length of each data blob equals the length of its chunk.
- FR-03 [Must]: When it finds damage, the system shall continue and report every damaged or missing object.
- FR-04 [Must]: The system shall name every backup affected by each damaged object.
- FR-05 [Must]: If a damaged copy of a blob has an intact second copy, then the system shall report the copy but not count the backup as damaged.
- FR-06 [Should]: Where a quick check is requested, the system shall do all of FR-02 without reading data blobs, and say that content was not checked.
- FR-07 [Must]: Without `--retire-damaged`, verify shall not write, replace or delete any repository file other than lock files.
- FR-08 [Should]: Where `--retire-damaged` is given, the system shall read every copy of every indexed blob, referenced or not, and write a tombstone for each pack with a copy, or with a header, directory or footer, that is damaged or cannot be read.
- FR-30 [Should]: When `--retire-damaged` has read everything and written its tombstones, the system shall write a tombstone for every pack that no index lists and then delete damaged tombstones.

**Backups after a tombstone**
- FR-09 [Must]: A backup shall not reuse a blob whose only copies are in packs with a tombstone, but store it again.
- FR-29 [Must]: While a tombstone is damaged or cannot be read, a backup shall check each stored blob before reusing it, store it again if the check fails, and warn naming the tombstone.

**Forget**
- FR-10 [Must]: When asked to forget backups, the system shall delete exactly their manifests.
- FR-11 [Must]: If one of the given ids is unknown or ambiguous, then the system shall delete nothing.
- FR-12 [Must]: When given the full id of a damaged manifest, the system shall delete it.
- FR-13 [Must]: If a manifest has a newer format version or cannot be read, then the system shall refuse to delete it.
- FR-14 [Must]: The CLI shall delete only after the user confirmed the listed backups or passed `--yes`.

**Prune**
- FR-15 [Must]: If any manifest, live map or index is unusable, or any live blob has no copy in an indexed pack that exists with the right length, then prune shall stop without changing the repository, and name the object and the backup.
- FR-16 [Must]: When a pack is dead, prune shall write a tombstone for it. Packs that no index lists count as dead.
- FR-17 [Must]: Prune shall delete a pack only if all conditions of BR-01 hold.
- FR-18 [Must]: When more than 50 % of a pack's stored blob bytes are not kept copies, or it has a tombstone and a kept copy, or prune read a bad copy in it of a blob that has an intact one, prune shall write its kept copies to new packs.
- FR-19 [Must]: After a completed sweep, no index in force shall list a deleted pack.
- FR-20 [Should]: The sweep shall also delete index files that a readable index supersedes, and tombstones whose packs are all gone.
- FR-21 [Must]: If prune is interrupted at any point, then every remaining backup shall keep its full content and a repeated prune shall succeed.
- FR-22 [Must]: If the repository has no backups, then prune shall change nothing.
- FR-23 [Must]: If a reader holds its lock, then prune shall skip the whole sweep, including the deletions of FR-20, report that, and do the rest.
- FR-24 [Must]: Prune shall report bytes freed, bytes waiting, and that waiting packs need another prune after 72 hours.
- FR-28 [Must]: Prune shall follow the order of BR-08 and make each step durable before the next one starts.
- FR-25 [Should]: Where a dry run is requested, prune shall report what it would do without changing the repository.
- FR-26 [Should]: `skugga rebuild-index` shall run the rebuild of milestone 1 and print its report.
- FR-27 [Won't, part 2]: Rules such as "keep the last 7".

### Business Rules
- BR-01: A pack is deleted only if **all** of this holds:
  - A readable tombstone lists it and is at least 72 h old. Its age is the modification time of the writer lock file, after this run wrote to it, minus that of the tombstone. This needs no free space. A negative age counts as 0.
  - The mark of this run finds it dead.
  - The kept copy of each live blob in it was read in this run and matched its id. The pack with that copy, and an index that lists it, are durable.
  - The writer lock and the exclusive readers lock are held, and the repository was found present and unchanged in identity after taking them.
- BR-02: The 72 h are fixed. There is no option to shorten them.
- BR-03: A damaged or unreadable tombstone permits no deletion. Prune reports it and leaves it in place, because it may be all that marks a bad pack. Only FR-30 removes it, when the bad packs are known again.
- BR-04: Locks:

  | Operation | `locks/writer` | `locks/readers` |
  |---|---|---|
  | List | none | shared |
  | Verify | none | shared |
  | Verify with `--retire-damaged` | exclusive, taken before reading starts and confirmed before a tombstone is published | shared |
  | Forget | exclusive | exclusive |
  | Prune | exclusive throughout | exclusive, for the sweep only |

- BR-05: Verify gives exit code 3 for any damage except a bad copy of a blob that has an intact one, which is a warning. A skipped sweep gives 0.
- BR-06: If prune finds that a live blob has no intact copy, it reports pack and backups, keeps the pack, writes a tombstone for it, so that the next backup stores the blob again, continues with the others, says that `verify` checks the rest, and ends with exit code 3.
- BR-07: Each live blob has exactly one kept copy. Candidates are copies in indexed packs that exist with the right length; one in a pack without a tombstone is preferred. All other copies count as dead. If a kept copy turns out to be bad, an intact candidate replaces it, and the pack with that one is then not dead.
- BR-08: Order of prune:
  1. Mark, with all checks of FR-15.
  2. Sweep: delete the packs that BR-01 allows; publish an index without them; delete superseded index files and used-up tombstones.
  3. Write tombstones for dead packs that have none, and for packs in which this run read a bad copy (FR-18, BR-06). The latter are marked before anything is copied, so an interrupted prune does not forget the bad copy.
  4. Repack, in batches of about one new pack each: publish the new packs, then an index that lists them, then tombstones for the packs that the batch emptied, then the next batch. A storage that fills up keeps what was emptied by then, so that later prunes can delete it.

  Packs are deleted before the new index is written, so that a full repository can be freed. That is safe because an index that lists every kept copy is durable already, and readers skip copies in packs that are gone.
- BR-09: Verify lists manifests first, then loads indexes, then lists packs. A backup publishes in the opposite order, so everything a listed manifest needs is found. Backups that finish later are not covered. Packs without an index are not damage.

### Inputs
| Name | Type | Required | Constraints |
|---|---|---|---|
| Repository (`--repo`) | path | yes | Existing repository |
| Backups | hex text, repeated | forget: at least 1; verify: no | Full id or unique prefix as for restore; a damaged one needs the full id |
| `--quick`, `--retire-damaged` | flags | no | Verify only; they exclude each other |
| `--yes` | flag | no | Forget only |
| `--dry-run` | flag | no | Prune only |

### Outputs
| Name | Type | Constraints |
|---|---|---|
| Verify report | damaged objects, affected backups, blobs and bytes read | Complete although damage was found |
| Prune report | packs given a tombstone, repacked, deleted; bytes freed and waiting | FR-24 |
| Exit code | 0 to 4 | As in [image-backup](image-backup.md) |

### Error Cases
| Condition | Expected behaviour |
|---|---|
| Damaged data at verify | Report to the end, exit code 3 |
| Unusable manifest, map or index at prune | Stop, nothing changed; the message suggests forgetting that backup or rebuilding the index |
| Another writer is active | `Locked` within 1 s for forget, prune and `--retire-damaged`; plain verify runs |
| A restore or verify is running | Forget: `Locked`. Prune: sweep skipped |
| Storage full during prune | `StorageFull`; packs already swept stay deleted, nothing more is; backups intact |
| Prune or `--retire-damaged` fails after it found or deleted something | The report up to then is printed, then the failure. Exit code 3 if damage was found, with the failure as a warning; otherwise that of the failure |
| Tombstone damaged or unreadable | Verify: reported as damage. Prune: BR-03. Backup: FR-29 |
| Live blob only in a missing or truncated pack | Prune stops (FR-15). The user forgets the backup, or backs up a source that still has the data |
| `manifests/` is missing although there are packs (`verify`, `list`) | Said so, exit code 3 |
| Repository vanishes | `Storage`; nothing more is deleted |
| Newer minor version, or a manifest, index file or tombstone of a newer major version | Forget, prune, `--retire-damaged`: `Unsupported`; verify runs |
| Cancelled | `Cancelled`; state as after an interruption |
| No terminal and no `--yes` at forget | Exit code 2; nothing deleted |

### Acceptance Criteria
One criterion = one test. "Aged" = the tombstone's file time was set back by 72 h.

**Verify**
- AC-01 `verify_reads_every_referenced_copy_once` (FR-01): Given three backups that share chunks, one of them stored in two packs, When verified, Then exactly the copies of referenced blobs were read, each once And the result is clean.
- AC-02 `verify_finds_damage_in_reused_chunk` (FR-01, FR-04): Given a backup, one changed byte in one of its chunks and a second successful backup that reuses it, When verified, Then the pack and both backups are reported.
- AC-03 `verify_continues_after_damage` (FR-02, FR-03): Given a damaged chunk, map, manifest, index and tombstone, a missing and a truncated pack, and a data blob shorter than its chunk, When verified, Then all eight are reported in one run.
- AC-04 `verify_tolerates_damaged_second_copy` (FR-05): Given a blob in two packs, one copy damaged, tried for each of the two, When verified, Then the copy is reported, no backup is called damaged And the exit code is 0.
- AC-05 `quick_verify_reads_no_data_blobs` (FR-06): Given a changed data byte and a missing pack, When verified quickly, Then only the missing pack is reported, no data blob is read And the output says that content was not checked.
- AC-06 `verify_changes_nothing` (FR-07): Given a damaged repository, When verified, Then names, bytes and times of all files except in `locks/` are unchanged.
- AC-07 `retired_damage_is_stored_again` (FR-08, FR-09): Given a damaged chunk and verify with `--retire-damaged`, When the unchanged image is backed up again, Then that chunk is stored again And the old and the new backup restore identically.
- AC-30 `retiring_damage_needs_the_writer_lock` (FR-08): Given an open backup session in another process, When verify runs with `--retire-damaged`, Then `Locked` is returned within 1 s, no tombstone exists And the session commits.
- AC-31 `damaged_tombstone_does_not_revive_a_bad_pack` (FR-29, FR-30): Given a retired pack with a damaged chunk whose tombstone is then damaged, and one whose tombstone cannot be read, When prune and then a backup of the unchanged image run, Then the tombstone is still there, the chunk is stored again And the backup warns. When `--retire-damaged` runs, Then the pack has a new tombstone And the damaged one is gone.
- AC-32 `verify_beside_a_running_backup_is_clean` (FR-01): Given a backup that commits between any two of verify's steps in BR-09, When verified, Then no damage is reported.

**Forget**
- AC-08 `forget_deletes_only_chosen_manifests` (FR-10): Given three backups, When one is forgotten, Then only its manifest is gone And the others have their full content.
- AC-09 `forget_with_unknown_id_deletes_nothing` (FR-11): Given one valid and one unknown id, and one valid and one ambiguous id, When forgotten, Then `InvalidArgument` is returned And all backups are listed.
- AC-10 `forget_removes_damaged_manifest` (FR-12, FR-13): Given a damaged manifest and one without read permission, When each is forgotten by its full id, Then only the damaged one is deleted.
- AC-37 `forget_refuses_beside_a_newer_manifest` (FR-13): Given a damaged manifest, an intact one and one of a newer major version, When each is forgotten by its full id, Then each time `Unsupported` is returned And none is deleted. (Split from AC-10 by [format-freeze](format-freeze.md) FR-04.)
- AC-11 `forget_needs_confirmation` (FR-14): Given input that is no terminal, When run without `--yes`, Then the exit code is 2 and nothing is deleted And with `--yes` it is 0.

**Prune**
- AC-12 `prune_stops_on_any_unusable_object` (FR-15): Given a table with one damaged manifest, unreadable manifest, manifest of a newer version, damaged map, damaged index, unindexed live blob, live blob only in a missing pack, and live blob only in a truncated pack, each beside an aged tombstone, When pruned, Then each returns an error naming the object And no file was added, changed or deleted outside `tmp/` and `locks/`.
- AC-13 `dead_pack_is_only_marked_at_first` (FR-16): Given a forgotten backup, When pruned twice in a row, Then its packs have a tombstone and still exist.
- AC-14 `aged_dead_pack_is_deleted` (FR-17): Given AC-13, When the tombstone is 71 h 59 min old, Then prune keeps the packs And at 72 h it deletes them.
- AC-15 `tombstone_age_ignores_client_clock` (FR-17): Given a storage clock that differs from the client's by 100 h in either direction, When a fresh tombstone is examined, Then its pack is kept.
- AC-16 `revived_pack_is_not_deleted` (FR-17): Given an aged tombstone for a pack that a manifest references again, When pruned, Then no live blob is lost And the backup has its full content.
- AC-17 `kept_copy_is_checked_before_deletion` (FR-17): Given an aged dead pack whose live blobs have kept copies elsewhere, one of them damaged, When pruned, Then the pack is kept, the damaged copy is reported And every backup has its full content.
- AC-33 `one_copy_of_a_duplicate_survives` (FR-16, FR-17): Given two packs with the same live blobs and no tombstone, When pruned, aged and pruned until nothing changes, Then exactly one copy of each blob is left And the backup has its full content.
- AC-34 `sweep_works_on_full_storage` (FR-28): Given an aged dead pack and no room for any new pack, index or tombstone, When pruned, Then the pack is deleted, `StorageFull` is returned And every backup has its full content.
- AC-35 `removals_wait_for_durable_replacements` (FR-28): Given a storage that records operations, When pruned with a sweep and a repack, Then the steps of BR-08 appear in order, each durable before the next And no superseded index is deleted before the index that supersedes it is durable.
- AC-18 `mostly_dead_pack_is_repacked` (FR-18): Given packs with exactly 50 % and with more than 50 % dead bytes, When pruned, Then only the second is repacked and gets a tombstone And all live blobs are readable.
- AC-36 `bad_pack_is_marked_before_anything_is_copied` (FR-18, FR-28): Given a pack that is less than 50 % dead and holds a bad copy of a blob that is intact elsewhere, When prune is interrupted while repacking, Then the pack already has a tombstone And every backup has its full content.
- AC-19 `orphaned_packs_are_reclaimed` (FR-16): Given packs of a backup killed before its first index, When pruned, aged and pruned, Then they are gone And the next backup succeeds.
- AC-20 `no_index_lists_deleted_packs` (FR-19, FR-20): Given a completed sweep, When the repository is opened, Then all listed packs exist, superseded index files and used-up tombstones are gone And a full verify is clean.
- AC-21 `prune_crash_at_every_step_keeps_backups` (FR-21): Given a prune that repacks, writes tombstones and sweeps with N storage operations, When storage stops after operation n, for every n from 0 to N, with and without loss of everything that was not durable (unflushed bytes, renames, removals), Then every remaining backup has its full content And a repeated prune succeeds.
- AC-22 `killed_prune_keeps_backups` (FR-21): Given a child process killed at 50 random moments, When examined, Then the result is as in AC-21.
- AC-23 `full_storage_during_repack_keeps_backups` (FR-21): Given aged dead packs and "no space" while repacking, When pruned, Then `StorageFull` is returned, the aged packs are gone And every remaining backup has its full content.
- AC-24 `prune_without_backups_changes_nothing` (FR-22): Given a repository whose `manifests/` directory is missing or empty, and an aged tombstone, When pruned, Then no pack is given a tombstone or deleted And the output says why.
- AC-25 `sweep_waits_for_readers` (FR-23): Given a restore in another process, aged dead packs and a superseded index, When pruned, Then no pack, index or tombstone is deleted, the skipped sweep is reported And the restore succeeds.
- AC-26 `later_backups_survive_forgetting_the_first` (FR-10, FR-17): Given three incremental backups, When the first is forgotten and pruned, aged and pruned, Then space was freed And the other two restore identically.
- AC-27 `dry_run_changes_nothing` (FR-25): Given dead packs, When run dry, Then the report equals that of the following real prune And no file changed before it.
- AC-28 `random_histories_never_lose_data` (FR-17, FR-21, property): Given random sequences of backup, forget, prune, ageing, interruption and `--retire-damaged`, When each step ends, Then every listed backup has its recorded content.

**CLI**
- AC-29 `cli_maintenance_reports` (FR-24, FR-26): Given a repository with a dead pack and a deleted index, When `rebuild-index`, `verify` and `prune` run, Then each exits with 0 And prune prints bytes freed, bytes waiting and the 72 h rule.

### Non-Functional Requirements
- NFR-01: Verify and prune use at most 512 MiB plus 72 bytes per indexed blob of heap memory. A set of 32-byte ids would not fit.
- NFR-02: All deletions of published files are in one module of `skugga-repo`.
- NFR-03: At the end of milestone 2, all ten fuzz targets have run 30 minutes without a finding since the last change to a parser, and all tests pass on macOS arm64 and Linux.

### Verification
| Requirement | Method |
|---|---|
| FR-01 to FR-26, FR-28 to FR-30 | Test: the AC naming that FR |
| NFR-01 | Test with a counting allocator and 1 000 000 synthetic blobs |
| NFR-02 | Inspection by search for `remove` |
| NFR-03 | Fuzz and test logs; what did not run is NOT VERIFIED |

Not verified here: file times, locks and flushes over SMB (M3), and real power loss.

### Required document changes
**format.md**

| Section | Change |
|---|---|
| 7 | An index that supersedes itself, or lists a pack or a superseded index twice, is rejected |
| 9 Tombstone | A pack listed twice is rejected. A tombstone may list a pack that still has live blobs: writers do not reuse it, and prune empties it before deletion. A damaged tombstone is kept until bad packs are known again |

**architecture.md**
- Section 7: "Only the prune sweep deletes" becomes "only forget and prune delete". Forget takes both locks. "Locking": the table in BR-04 replaces the purposes listed there.
- Section 8: the steps get the order of BR-08, sweep before repack. New are kept copies (BR-07), reading them before deletion, the stop rules of FR-15 and FR-22, the skipped sweep, and tombstones for damaged packs.
- Section 3: `Storage` gains the two operations below.
- Section 7, step 6: states what "success" does not cover, as decided above.

**Effect on M1**
- `Storage` cannot do two things that are needed here: tell the modification time of a file, and make names durable. Today `publish` flushes at most the renamed file, never its directory, and `remove` flushes nothing. Both are added. On macOS, flushing a directory with `F_FULLFSYNC` was tried on APFS and is accepted.
- `FaultStorage` keeps every rename and removal (M1 assumption A7). It gets a mode that undoes those not made durable, and a settable clock. Without it, AC-21 and AC-35 would pass without testing anything.
- Sessions read tombstones (FR-09, FR-29), so `Session::contains` can say no for a stored blob.
- `any_index` in `conformance.rs` must not repeat ids.
- The M1 commit does not make pack names durable before the manifest. It could use the new operation; that is not required here, because only the newest backup is at risk.

### Out of Scope
- Retention rules and scheduling - part 2, with the service.
- Undoing a forget - not offered; the packs survive 72 h, the manifest does not.
- Repair from a second repository or parity data - not planned.
- Verifying only a part, such as 10 % per run - deferred until full runs prove too slow.
- Prune over SMB, including a writer that lost its connection - M3.

### Risks
- A bug here destroys backups. AC-21 and AC-28 are the main defence and must not be thinned out to save time.
- A storage clock that jumps forward by days shortens the grace period. BR-01 still requires a dead pack and checked copies, so only a writer that lost its lock is exposed.
- Regular full verifies read the whole repository. On a NAS that can take hours, during which prune frees nothing.
- `--retire-damaged` blocks backups while it reads the whole repository. Taking the lock only at the end would let backups run, but could waste hours when the lock is then taken.
- While a tombstone is damaged, each backup reads all it reuses and is as slow as a full verify. The alternatives were refusing backups or risking known bad chunks.
- `--retire-damaged` helps only if the source still has the chunk. Otherwise that backup stays damaged until it is forgotten.

### Assumptions
- A-01: Nobody but this tool changes files in the repository.
- A-02: A fixed 72 h suits home use. A full repository can be freed only by packs that already have an aged tombstone. If not even a small tombstone file fits, the user has to make room first or delete the repository.
- A-03: Unindexed packs are leftovers. If an index was lost instead, FR-15 stops prune as soon as a live blob is not found.

### Open Questions
- [x] Q5 Verify: full by default, separate from backup, `--quick` for structure only, and `--retire-damaged` so that the next backup replaces damaged chunks? Yes to all. - owner: user
- [x] Q7 Forget: only explicit ids, with confirmation or `--yes`, and no retention rules yet? Yes. - owner: user
