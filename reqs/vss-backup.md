## Feature: Back up the NTFS data volumes of a running Windows disk
status:            ready
priority:          must
version:           1.0

### Problem Statement
Until now a backup needs an image file that nobody changes. A Windows PC is in use while it is backed up, so its volumes change during every run, and a copy made that way is torn. Windows offers snapshots (VSS) for this. This feature reads the disk of a running Windows through such a snapshot, so that the user can go on working and still gets a backup of one moment. It must not lose data because of a wrong answer about free space, and must not leave anything behind on the source.

Milestone 3, part 3 of 5. Needs [windows-storage](windows-storage.md), which defines the test environments [P], [R], [VM], and the VHDX harness of [write-guard](write-guard.md).

Constraints: [architecture sections 4, 10 and 11](../docs/architecture.md), with the spike results: a C++ shim for VSS, reads aligned to sectors, and the ioctl for the volume bitmap on the snapshot device. New dependency: `windows`. x64 only. Administrator rights are required.

Terms: *data volume* = an NTFS volume in a partition of type Basic Data. *Snapshot set* = snapshots of several volumes at the same moment. *Writer* = an application part that VSS asks to bring its files into a consistent state. *Used*, *fallback* as in [disk-layout](disk-layout.md). *Reference reader* = a test tool that reads the snapshot device without the code of the backup. *Reference copy* = what it saved of one snapshot to a file: allocation data, used clusters and the hashes of all files. *Shadow storage file* = a file that Windows says is in `\System Volume Information` with `{3808876b-c176-4e48-b7ae-04046e6cc752}` in its name; VSS keeps old content there, and a snapshot can return something else for it at each read.

**Test seam.** The backup gets its snapshots only through the trait `SnapshotProvider`, which the caller passes in. The tests pass a wrapper around the real VSS provider that calls the test right after the snapshot was created and right before it is released. The reference reader makes its copy there, so every comparison with a snapshot, here and in [disk-restore](disk-restore.md), uses a reference copy and needs no snapshot afterwards. The CLI always passes the real provider and has no option for another one.

### Actors
| Actor | Human/System | Description |
|---|---|---|
| User | Human | Runs the CLI as administrator and keeps working meanwhile |
| Script | System | Reads the exit code |
| VSS and its writers | System | Create the snapshot; can fail, block or run out of space |
| Other programs | System | Write to the volume during the backup |

### Functional Requirements
**Source**
- FR-01 [Must]: When given a disk number, the system shall create one backup of that GPT disk with both tables and every used cluster of its data volumes at the moment of the snapshot. (Q8)
- FR-02 [Should]: `skugga disks` shall print for each disk its number, model, serial number, size, sector size and partitions, with the file system and BitLocker state of each.
- FR-03 [Must]: The system shall treat each partition as BR-01 defines.
- FR-04 [Must]: Where partitions are excluded by number, the system shall record them without their content and name them in the report.
- FR-05 [Must]: The system shall open source disks and volumes for reading only.
- FR-06 [Must]: If the repository lies on a volume that is to be stored, by BR-08 of [write-guard](write-guard.md) applied to volumes, then the system shall refuse the backup with `InvalidArgument`.
- FR-07 [Must]: If the partition table, or the place of a volume on the disk, differs at the end of the run from the start, then the system shall fail with `Source` without creating a backup.
- FR-25 [Must]: The disk source shall serve 4 calls of `read_at` at once, as [parallel-source-reads](parallel-source-reads.md) needs it. One synchronous handle is not enough, because Windows works through its requests one after the other.

**Snapshot**
- FR-08 [Must]: The system shall take the snapshots of all volumes that it stores in one snapshot set.
- FR-09 [Must]: The system shall create snapshots that leave the backup state of applications unchanged (VSS type *copy*).
- FR-10 [Must]: When the run ends for any reason but the death of the process, the system shall release its snapshots before it returns.
- FR-11 [Must]: If a step of the snapshot fails or takes longer than 120 s, then the system shall return `Snapshot{stage, code}` without creating a backup.
- FR-12 [Must]: If a writer reports a failure, then the system shall apply BR-02. (Q9)
- FR-13 [Must]: When snapshots of an earlier, killed run still exist, the system shall apply BR-03. (Q10)
- FR-14 [Must]: If Windows drops the snapshot during the run, for example because its storage is full, then the system shall fail with `Source` without creating a backup.

**Used space**
- FR-15 [Must]: The system shall take the used clusters of a data volume from its snapshot, never from the running volume.
- FR-16 [Must]: The system shall treat everything after the last whole cluster as used.
- FR-17 [Must]: If the allocation data is in doubt (BR-04), then the system shall store the whole partition and warn with the reason.
- FR-18 [Must]: If the query for the allocation data fails, then the system shall return `Source` and not use the fallback.

**BitLocker**
- FR-19 [Must]: When a stored volume is protected by BitLocker and unlocked, the system shall store it decrypted, say so before the snapshot and in the report, and record it in the manifest.
- FR-20 [Must]: If a volume is locked, or is being encrypted or decrypted, then the system shall fail with `EncryptedVolume` before storing anything, unless the partition is excluded.

**Run**
- FR-21 [Must]: When a chunk is already stored, the system shall reference it instead of storing it again.
- FR-22 [Must]: Progress, cancel and report shall follow FR-10 to FR-13 and FR-16 of [image-backup](image-backup.md).
- FR-23 [Should]: The system shall record the name of the computer in the manifest, and `list` shall print it.
- FR-24 [Won't, milestone 3]: Leaving out page, hibernation and swap files.

### Business Rules
- BR-01: By partition:

  | Partition | Treatment in M3 |
  |---|---|
  | Basic Data with NTFS | Used clusters from the snapshot; consistency "VSS" |
  | Microsoft reserved | Not stored; warnings as in image-backup BR-01 |
  | Excluded by the user | Not stored |
  | Anything else: EFI, Recovery, FAT, exFAT, ReFS, unknown, dynamic disk, storage pool, a volume over several disks, a partition without a volume | `Unsupported` naming the partition, before the snapshot. The message names the option to exclude it |

- BR-02: A writer that failed before or after the snapshot -> the snapshot is released and taken once more. If a writer fails again, the backup goes on, the report warns with the name and code of each failed writer, and the manifest records them ([format-freeze](format-freeze.md) FR-02). Exit code 0. The file system itself is consistent in either case; only the files of that application may be in the state of a power cut.
- BR-03: Snapshots that this run did not create are never deleted. The run takes its own. If VSS answers that another snapshot is being created (`0x80042316`), the run tries again every 5 s, for at most 120 s, and then returns `Snapshot`.
- BR-04: The allocation data is in doubt if the dirty flag of the volume is set, if cluster size or count differ from the boot sector of the snapshot, or if the clusters of the boot sector, of the first `$MFT` record or of the bitmap itself are marked unused.
- BR-05: The length of the snapshot device must equal the length of the partition. This is known only after the snapshot. If it differs, the snapshot is released, nothing is stored, and the backup is refused with `Unsupported` naming the partition.
- BR-06: A snapshot that Windows removes by itself after the process died is not an error. The spike saw this take between 61 s and 362 s.

### Inputs
| Name | Type | Required | Constraints |
|---|---|---|---|
| Source disk (`--disk`) | integer | yes, instead of an image path | Existing GPT disk that is online |
| Excluded partitions (`--exclude`) | integers | no | Numbers in the partition table; at least one stored partition has to remain |
| Repository (`--repo`) | path | yes | FR-06 |
| Label (`--label`) | text | no | At most 1 KiB; default: model of the disk |

### Outputs
| Name | Type | Constraints |
|---|---|---|
| Backup | manifest and blobs | Source kind 1, partition style GPT, consistency 1 for stored streams |
| Report | structure; text in the CLI | As in image-backup, plus excluded partitions, failed writers, BitLocker |
| Exit code | 0 to 4 | As in image-backup |

### Error Cases
| Condition | Expected behaviour |
|---|---|
| Not an administrator | `Snapshot` with stage "privileges"; the message says what is needed; within 5 s |
| Disk absent, offline or without GPT | `InvalidArgument` or `Unsupported`; no snapshot |
| Partition that M3 does not store | `Unsupported` naming it (BR-01) |
| VSS service disabled, too little shadow storage, timeout | `Snapshot{stage, code}`; no backup |
| Writer failed twice | Backup with a warning (BR-02) |
| Snapshot lost during the run | `Source`; no backup |
| Read error on the snapshot | `Source{offset}`; no backup |
| Partition table changed meanwhile | `Source`; no backup |
| BitLocker locked or converting | `EncryptedVolume`; nothing stored |
| Cancelled | `Cancelled`; snapshots released |
| Process killed | No backup; the next run succeeds at once |
| Repository fails | As in image-backup; snapshots released |

### Acceptance Criteria
One criterion = one test. Volumes are formatted by Windows on VHDX files of the harness: V1 with clusters of 512 B, V2 with 4 KiB, V3 with 64 KiB; V2 also fragmented, at least 95 % full, and with compressed files.

**Content**
- AC-01 `snapshot_backup_holds_all_used_clusters` [R] (FR-01, FR-15, FR-16): Given each volume of the list above, When its disk is backed up, Then every cluster that the reference reader finds used equals the snapshot, except for the content of shadow storage files, everything after the last whole cluster is stored And both tables equal those of the disk.
- AC-02 `files_match_the_moment_of_the_snapshot` [R] (FR-01, FR-15): Given a process that keeps creating, changing and deleting files on the volume, When the disk is backed up, Then an image rebuilt from the backup has the file hashes that the reference reader took from the snapshot.
- AC-03 `several_volumes_share_one_moment` [R] (FR-08): Given two data volumes on one disk and a program that writes a rising number to the first and then to the second, When backed up, Then the number on the second is never higher than on the first. Numbers in shadow storage files do not count.
- AC-04 `disk_with_4k_sectors_is_backed_up` [R] (FR-01): Given a VHDX with logical sectors of 4096 bytes, When backed up, Then the result is as in AC-01.
- AC-05 `portable_parser_agrees_with_windows` [R] (FR-15): Given each volume of the list, dismounted, When the raw bytes of the disk are read by the parser of disk-layout, Then its used clusters equal those that Windows reported, or it uses the fallback And at least one volume does not use the fallback.
- AC-06 `fast_startup_is_recognised` [VM] (FR-17): Given the raw bytes of a data volume after a shutdown with fast startup, and after hibernation, When read by the parser of disk-layout, Then it uses the fallback.
- AC-07 `source_opens_are_read_only` [R] (FR-05): Given a record of all opened devices, When a backup runs, Then none was opened with write access.
- AC-08 `backup_records_its_source` [R] (FR-22, FR-23): Given a finished backup, When its manifest is read, Then source kind is 1, stored streams have consistency 1, the physical sector size is that of the disk And the name of the computer is recorded and listed.

**Incremental runs**
- AC-09 `second_run_stores_only_changed_chunks` [R] (FR-21): Given a volume that was changed between two backups, and k chunks that differ between their two reference copies or have shadow storage files that were read differently, When backed up the second time, Then at most k new data blobs are stored And the first backup still has its content.
- AC-10 `run_without_changes_is_measured` [R] (FR-21): Given a backed-up volume that no test program writes to for 60 s, and k chunks as in AC-09, When backed up again, Then at most k new data blobs are stored And k and their number are printed in the CI log.

**Refusals**
- AC-11 `unsupported_partitions_are_refused` [P] (FR-03): Given a description of a disk for each case in the last row of BR-01, When planned, Then each returns `Unsupported` naming the partition And no snapshot was requested.
- AC-12 `excluded_partition_is_recorded_without_content` [R] (FR-04): Given a disk with a FAT32 and an NTFS partition, When backed up with the first excluded, Then the backup succeeds, the report names the first And its stream has no content. Without the option it is refused.
- AC-13 `repository_on_the_source_is_refused` [R] (FR-06): Given a repository on the volume to be stored, named by drive letter, by volume path, through a junction, through a loopback share and through the administrative share, and one in a VHDX whose file lies on that volume, When backed up, Then each returns `InvalidArgument` And no snapshot was taken.
- AC-14 `changed_partition_table_creates_no_backup` [R] (FR-07): Given a partition that is added during the run, When it ends, Then `Source` is returned And no backup is listed.
- AC-31 `disk_source_serves_four_reads_at_once` [R] (FR-25): Given an open disk source and 4 threads that each read other parts of a volume, When they run at once, Then every read returns the bytes of its range And 4 requests were in progress at the device at the same time.

**Snapshot**
- AC-15 `each_failed_stage_releases_the_snapshot` [P] (FR-10, FR-11): Given a fake provider that fails at each stage in turn, and one that never answers, When backed up, Then `Snapshot` names the stage, within 125 s for the last, no backup exists And everything that was created was released.
- AC-16 `no_snapshot_is_left` [R] (FR-10): Given a success, a cancel at 10 random moments, a read error and a full repository, When each call has returned, Then `vssadmin list shadows` shows none of its snapshots.
- AC-17 `failed_writer_is_retried_and_reported` [P] (FR-12): Given a fake provider with a writer that fails once, and one that fails always, When backed up, Then the first backup has no warning, the second has one with name and code of the writer And both exist.
- AC-18 `rerun_after_a_kill_succeeds_at_once` [R] (FR-13): Given a process killed while its snapshot exists, When the next run starts within 10 s, Then it succeeds And it did not delete the older snapshot.
- AC-19 `waits_for_another_snapshot` [P] (FR-13): Given a provider that answers `0x80042316` for 20 s, and one that always does, When backed up, Then the first succeeds And the second returns `Snapshot` after 120 to 130 s.
- AC-20 `lost_snapshot_creates_no_backup` [R] (FR-14): Given a snapshot that the test deletes by its id during the run, and one whose storage is limited to the smallest size and overflows, When the run ends, Then `Source` is returned And no backup is listed.
- AC-21 `snapshot_is_of_type_copy` [R] (FR-09): Given a record of the calls to VSS, When backed up, Then the backup type is *copy* And the context is the one for backups that are not persistent.
- AC-22 `needs_administrator_rights` [VM] (FR-11): Given a user without them, When backed up, Then the exit code is 1 within 5 s And the message says what is needed.
- AC-29 `snapshot_of_another_length_is_refused` [P] (FR-10, FR-11): Given a fake snapshot that is one sector longer than its partition, and one that is shorter, When backed up, Then `Unsupported` names the partition, nothing is stored And the snapshot was released.
- AC-30 `disk_backup_reports_like_an_image_backup` [R] (FR-22): Given a disk as the source, When the tests of AC-14 to AC-17 and AC-19 of image-backup run with it, Then all pass.

**Doubt**
- AC-23 `doubtful_allocation_means_all_used` [P] (FR-17): Given a fake volume for each item of BR-04, When planned, Then the whole partition is stored And the report has the reason.
- AC-24 `dirty_volume_is_stored_in_full` [R] (FR-17): Given a volume with the dirty flag set by `fsutil`, When backed up, Then all its sectors are stored And the report names partition and reason.
- AC-25 `failed_bitmap_query_is_an_error` [P] (FR-18): Given a query that fails at its second piece, When planned, Then `Source` is returned.

**BitLocker**
- AC-26 `unlocked_bitlocker_volume_is_stored_decrypted` [VM] (FR-19): Given an unlocked BitLocker volume, When backed up, Then the backup holds the readable files, the manifest has encryption 1 And the warning was printed before the snapshot and in the report.
- AC-27 `locked_or_converting_volume_is_refused` [VM] (FR-20): Given a locked volume and one that is being encrypted, When backed up, Then each returns `EncryptedVolume` and stores nothing And with the partition excluded the backup of the others succeeds.

**CLI**
- AC-28 `cli_lists_disks` [R] (FR-02): Given a VHDX with two partitions, When `skugga disks` runs, Then it prints the number, size and both partitions with their file systems And control characters are escaped.

### Non-Functional Requirements
- NFR-01: A backup uses at most 512 MiB plus 64 bytes per indexed blob of heap memory, measured as in image-backup.
- NFR-02: All criteria with the tag [R] also pass once in the VM before the format is frozen (Q14).
- NFR-03: Volume and disk devices are opened for reading in one module of `skugga-windows`.
- NFR-04: The time from the request of the snapshot to its creation is printed in the report. No limit but that of FR-11, because it depends on other programs.

### Verification
| Requirement | Method |
|---|---|
| FR-01 to FR-23 | Test: the AC naming that FR |
| BR-05 | Test: AC-29 |
| NFR-01 | Test with a counting allocator |
| NFR-02 | Test log of the VM; otherwise NOT VERIFIED |
| NFR-03, NFR-04 | Inspection |

Not verified here: real disks, vendor storage drivers, and applications such as databases during a snapshot.

### Required document changes
- **architecture.md** section 3: `SnapshotProvider`, passed in by the caller (test seam), and `Allocation` from the Windows bitmap. Section 4: the table of partitions says what M3 refuses. Section 6: errors `Snapshot` and `GuardRefused`; the stage "privileges". Section 10: BR-02 and BR-03; remaining **[U]** resolved. Section 11: findings.
- **test-plan.md** section 7: the "zero data chunks" rule holds for images only; on Windows AC-09 applies, because the snapshot itself changes the volume.
- **CLI**: `backup` takes either an image path or `--disk`; `--exclude` and `disks` are new.

### Out of Scope
- EFI, Recovery and unknown partitions, and the system disk as a whole - M4.
- Backing up one volume without its disk - not in part 1 (Q8); the format reserves it.
- Leaving out page, hibernation and swap files - M4.
- Several disks in one backup - not planned for part 1.
- Removing snapshots of other programs - never.

### Risks
- Only Windows Server has been tried. On Windows 11, defaults for shadow storage and the set of writers can differ **[U]**; NFR-02 covers this.
- The snapshot changes the volume (`$LogFile`, shadow storage), so a run without changes stores something. AC-10 measures how much.
- The spike saw one writer fail in one of two runs. With BR-02 such a run takes a second snapshot, which can add up to 120 s.
- The clusters of the shadow storage are stored although they are worthless, until M4 leaves them out.

### Assumptions
- A-01: A disk with a partition that M3 does not store is refused rather than backed up with gaps. The user can exclude partitions, so a gap is always a decision.
- A-02: Backing up into a repository on the same volume is refused, because it is lost together with the source.
- A-03: Trusting the bitmap of a snapshot without looking at `$LogFile` is safe, because the NTFS driver that answers has replayed the log **[U]**. AC-01 and AC-02 check it.

### Open Questions
- [x] Q8 Does M3 back up a disk with its partition table, or a single volume? A disk; backups of a single volume become a reserved value. - owner: user
- [x] Q9 What does a failed writer mean? BR-02: one new attempt, then a backup with a warning that the manifest records. - owner: user
- [x] Q10 What does a rerun do while snapshots of a killed run exist? BR-03: it takes its own and leaves the others alone. - owner: user
