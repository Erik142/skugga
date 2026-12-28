## Feature: Back up a raw disk image into a repository
status:            ready
priority:          must
version:           1.0

### Problem Statement
The repository from milestone 1 can store chunks but nothing fills it. This feature turns a disk image file into a complete backup, stores only what is used and not stored yet, and offers the first commands a person can run. It uses image files so that chunking, deduplication and error behaviour are proven before any Windows code or real disk is involved.

Milestone 2, part 2 of 4. Needs [disk-layout](disk-layout.md).

Constraints: pipeline, public API and error type per [architecture sections 3 to 6](../docs/architecture.md); byte layout per [format.md](../docs/format.md); new dependencies only `crossbeam-channel` and `clap`. "Incremental" concerns storage: every run reads all used data, and every backup is complete by itself.

Terms: *chunk*, *region*, *blob*, *session* as in [repository-core](repository-core.md). *New* = not in the repository before this run. *Reused* = already there and only referenced.

### Actors
| Actor | Human/System | Description |
|---|---|---|
| User | Human | Runs the CLI on macOS or Linux |
| Script | System | Runs the CLI and reads its exit code |
| Image file | System | Source; read only, untrusted |
| Repository | System | Destination; can be locked, full or vanish |

### Functional Requirements
**Engine**
- FR-01 [Must]: When asked to back up a GPT image, the system shall create one backup that holds every used unit of every stored partition.
- FR-02 [Must]: If the source is not a regular file, then the system shall refuse it before reading from it.
- FR-03 [Must]: The system shall not modify the source.
- FR-04 [Must]: The system shall store partitions as BR-01 defines.
- FR-05 [Must]: The system shall replace unused units with zeros before hashing.
- FR-06 [Must]: When a chunk is already stored, the system shall reference it instead of storing it again.
- FR-07 [Must]: The system shall produce the same map ids whatever the number of worker threads.
- FR-08 [Must]: If the size or modification time of the source changes during the run, or on Unix its change time, then the system shall fail without creating a backup.
- FR-09 [Must]: If a partition is BitLocker-encrypted, then the system shall fail with `EncryptedVolume` before storing anything.
- FR-10 [Must]: When cancelled, the system shall return `Cancelled` without creating a backup.
- FR-11 [Must]: The system shall report progress as phase, bytes done, bytes total and new bytes stored, at most 10 times per second.
- FR-12 [Must]: The system shall return a report with used bytes, new and reused chunks, new bytes raw and as stored, duration, and all warnings.
- FR-13 [Should]: The report shall state how many bytes lie outside all partitions and tables, which are not stored.

**CLI**
- FR-14 [Must]: `skugga init` shall create a repository.
- FR-15 [Must]: `skugga backup` shall back up an image and print the backup id and the report.
- FR-16 [Must]: When a backup reused chunks, the CLI shall state their number, that they were **not** read again, and the `verify` command that does so.
- FR-17 [Must]: `skugga list` shall print each backup's id, creation time in UTC, label, source kind and disk size, and each damaged one with its file name and cause.
- FR-18 [Must]: The CLI shall use the exit codes of BR-03.
- FR-19 [Must]: The CLI shall print control characters, invisible characters and bidirectional formatting characters from images or repositories only in escaped form.
- FR-20 [Should]: The project shall record measurements for chunk sizes of 64 KiB, 256 KiB and 1 MiB (NFR-03).

### Business Rules
- BR-01: By partition:

  | Partition | Content | File system | Encryption |
  |---|---|---|---|
  | NTFS with trusted allocation data, type Basic Data or Windows Recovery | Used units; unit = cluster | NTFS | none |
  | NTFS with fallback | All sectors; unit 4096; plus a warning with the reason | NTFS | none |
  | Microsoft reserved (by type GUID) | Not stored | unknown | none |
  | Anything else | All sectors; unit 4096 | unknown | unknown |

  An NTFS boot sector under any other partition type, or beside an md or LVM label (BR-02 of disk-layout), is "NTFS with fallback". A Microsoft reserved partition that is larger than 128 MiB, or starts like a known file system, md or LVM, is still not stored, and the report warns of it.

- BR-02: A used chunk that is all zeros -> recorded as zero, no blob.
- BR-03: Exit codes: 0 success; 1 other failure; 2 wrong usage or argument; 3 damaged or missing repository data; 4 repository locked.
- BR-04: Results go to standard output; progress, warnings and errors to standard error.

### Inputs
| Name | Type | Required | Constraints |
|---|---|---|---|
| Image | path | yes | Regular file; a link to one is followed |
| Repository (`--repo`) | path | yes | Existing repository; for `init` an empty or absent directory |
| Chunk size (`init --chunk-size`) | integer | no | 64 KiB to 4 MiB, power of two; default 256 KiB |
| Label (`--label`) | text | no | At most 1 KiB; default: file name of the image |
| Sector size (`--sector-size`) | integer | no | 512 or 4096; only if detection is ambiguous |

### Outputs
| Name | Type | Constraints |
|---|---|---|
| Backup | manifest and blobs | Source kind 3, consistency 4; statistics section present |
| Report | structure; text in the CLI | FR-12, FR-13 |
| Exit code | 0 to 4 | BR-03 |

### Error Cases
| Condition | Expected behaviour |
|---|---|
| Source is a device, FIFO, socket or directory | `InvalidArgument` within 1 s; the repository is unchanged |
| Read error in the source | `Source{offset}`; no backup |
| Image shorter than its tables say | `InvalidTable` before anything is stored (BR-05 of disk-layout); exit code 1 |
| Source changed or cut off during the run | `Source`; no backup; the message says to unmount the image |
| Image refused by disk-layout | That error; no session is started |
| Repository locked | `Locked`, exit code 4 |
| Repository full or vanished | `StorageFull` or `Storage`; earlier backups intact |
| Process killed | No backup; the next run succeeds |
| Damaged index file | The backup goes on; warning naming the file |

### Acceptance Criteria
One criterion = one test. "Content of a backup" is read by a test helper that uses manifest, maps and blobs directly, not the restore code.

**Content**
- AC-01 `backup_holds_all_used_units` (FR-01, FR-04, FR-05): Given fixtures F1 to F6, each in a GPT image with an EFI and a reserved partition, When backed up, Then every used unit equals the image, every unused unit reads as zero And content, file system and encryption codes follow BR-01.
- AC-02 `random_layouts_back_up_correctly` (FR-01, property): Given random partitions, cluster sizes from 512 B to 2 MiB, bitmaps and chunk sizes, When backed up, Then used units equal the image.
- AC-03 `fallback_stores_all_sectors_with_warning` (FR-04): Given an NTFS volume marked dirty, When backed up, Then all its sectors are stored And the report names partition and reason.
- AC-04 `zero_chunks_store_no_data` (FR-04): Given a partition of unknown type that is all zeros, When backed up, Then 0 new data blobs are stored.
- AC-05 `source_is_never_modified` (FR-03): Given an image with mode 0400, When backed up, Then its bytes and modification time are unchanged.
- AC-06 `backup_records_image_source` (FR-12): Given a finished backup, When its manifest is read, Then source kind is 3, stored streams have consistency 4 And the statistics equal the report.

**Incremental runs**
- AC-07 `unchanged_image_stores_nothing_new` (FR-06): Given a backed-up image, When backed up again, Then 0 new data blobs and 0 new map blobs are stored And both backups have the full content.
- AC-08 `changed_chunks_bound_new_data` (FR-06, property): Given k used chunks changed at random, When backed up again, Then at most k new data blobs and at most k new map blobs are stored And the first backup still has its old content.
- AC-09 `changes_in_free_space_store_nothing` (FR-05): Given only unused clusters changed, When backed up again, Then 0 new data blobs are stored.
- AC-10 `result_is_independent_of_thread_count` (FR-07): Given 1, 2 and 16 workers and separate repositories, When the same image is backed up, Then all map ids are equal And no data blob is stored twice.

**Refusals and interruption**
- AC-11 `refuses_source_that_is_not_a_regular_file` (FR-02): Given `/dev/zero`, a FIFO without a writer, a socket and a directory, When backed up, Then each returns `InvalidArgument` within 1 s And no session was started.
- AC-12 `changed_source_creates_no_backup` (FR-08): Given an image that is written to during the run, and one that is truncated, When the run ends, Then `Source` is returned And the backup list is unchanged.
- AC-13 `encrypted_partition_is_refused` (FR-09): Given an image with a BitLocker partition, When backed up, Then `EncryptedVolume` names the partition And no pack was written.
- AC-14 `cancelled_backup_leaves_no_trace_in_list` (FR-10): Given a cancel at 20 random progress points, When the call returns, Then the result is `Cancelled`, all its threads have ended And the backup list is unchanged.
- AC-15 `failed_backup_joins_threads_and_keeps_earlier_backups` (FR-01): Given a source read error, a full repository and a vanished one, each in the middle of the run, When backed up, Then the matching error is returned within 10 s And the earlier backup has its full content.
- AC-16 `progress_is_monotonic_and_rate_limited` (FR-11): Given a run of at least 1 s, When progress is recorded, Then bytes done never decrease, the last value equals the total And no second has more than 10 events besides the final one of each phase.
- AC-17 `reports_bytes_outside_partitions` (FR-13): Given an image with 3 MiB between partitions, When backed up, Then the report counts them.

**CLI** (each runs the built program)
- AC-18 `cli_init_backup_list` (FR-14, FR-15, FR-17): Given an empty directory and an image, When `init`, `backup` and `list` run, Then each exits with 0 And `list` shows the id that `backup` printed.
- AC-19 `cli_says_reused_chunks_were_not_read` (FR-16): Given a second backup of the same image, When it finishes, Then the output has the number of reused chunks, the statement that they were not read again and `skugga verify` And the first backup into a new repository prints no such statement.
- AC-20 `cli_exit_codes` (FR-18): Given a success, a missing image, an unknown option, a damaged manifest at `list` and a locked repository, When run, Then the codes are 0, 1, 2, 3 and 4.
- AC-21 `cli_escapes_control_characters` (FR-19): Given a label with escape sequences and a line break, When listed, Then no byte below 0x20 other than the line ends of the list, and neither 0x7F nor U+0080 to U+009F, is printed.
- AC-22 `cli_refuses_damaged_image` (FR-18): Given an image with a damaged primary table, one that is cut off, and an MBR disk, When backed up, Then the exit code is 1, standard error names the table or the kind of disk, or, for an image whose length is no multiple of the sector size, says that the image is not supported, And no pack was written.

### Non-Functional Requirements
- NFR-01: A backup uses at most 512 MiB plus 64 bytes per indexed blob of heap memory, measured with a synthetic 4 GiB image of distinct chunks at chunk sizes 256 KiB and 4 MiB, and 16 workers.
- NFR-02: All tests pass on macOS arm64 and Linux. All M2 tests except fuzzing finish within 10 minutes on the development Mac.
- NFR-03: For each chunk size of FR-20, the measurement gives index bytes, stored bytes and run time for a first run and after 1 % random 4 KiB changes. It uses a synthetic image and is repeated on a real volume in M3 before the format freezes.
- NFR-04: Source files are opened in one module only, always read-only.

### Verification
| Requirement | Method |
|---|---|
| FR-01 to FR-19 | Test: the AC naming that FR |
| FR-20, NFR-03 | Demonstration: table in the docs |
| NFR-01 | Test with a counting allocator |
| NFR-02 | Test run on both systems; a system that was not used is NOT VERIFIED |
| NFR-04 | Inspection (search for file opening in `skugga-engine`) |

### Required document changes
- **architecture.md** section 3: the fake `SnapshotProvider` moves from M2 to M3, since nothing in M2 uses it. Section 6: `InvalidArgument` covers sources that are not regular files; exit codes are added. Section 11: a BitLocker partition in an image is refused.
- **format.md**: only the changes listed in [disk-layout](disk-layout.md). Section 2 gets the measured figures.

### Out of Scope
- Restore - [image-restore](image-restore.md). Verify, forget, prune - [repository-maintenance](repository-maintenance.md).
- Reading physical disks, volumes or snapshots - M3.
- Skipping reads of unchanged data (changed block tracking) - not planned for part 1.
- Leaving out page and hibernation files - M4.
- Excluding partitions, among them encrypted ones - M3, together with BitLocker handling.
- Resuming an interrupted backup inside its first 8 GiB - it starts over; its packs are removed by prune.
- Catching Ctrl-C - see A-02. Machine-readable output - when a caller needs it.

### Risks
- Prerequisite, not a requirement: the one-day throwaway VSS and bitmap-on-snapshot spike in the Windows x86_64 KVM VM. It checks whether `BlockSource` and `Allocation` fit Windows. If it runs after these traits are built, they may change in M3. It needs approval for the tools in the VM.
- A mounted image can change without a new modification time until it is flushed. FR-08 then misses it.
- NFR-01 can fail at 4 MiB chunks if the buffer pool is counted in chunks and not in bytes.

### Assumptions
- A-01: `host` stays empty in the manifest: the machine that reads an image is not the one it came from, and `std` offers no host name.
- A-02: Ctrl-C ends the process as usual. That is as safe as a crash, which M1 tests, and needs no signal crate.
- A-03: Losing the bytes outside partitions is acceptable if reported. On GPT disks no boot code is expected there.

### Open Questions
- [x] Q4 Where do the Linux tests run? In a local arm64 Linux VM on the Mac, and in CI for x86_64. The first answer, the user's Linux host over SSH, was withdrawn on 2026-12-28 (Q13 of [windows-storage](windows-storage.md)): that is a production system. - owner: user
- [x] Q5 Does verify stay a separate step after a backup? Yes, see [repository-maintenance](repository-maintenance.md). - owner: user
