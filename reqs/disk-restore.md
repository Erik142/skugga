## Feature: Restore a backup to a guarded disk
status:            ready
priority:          must
version:           1.1

### Problem Statement
A backup of a Windows disk proves its worth only when Windows accepts the restored disk: it mounts the volumes, `chkdsk` finds nothing, and the files are the same. An image file cannot show that. This feature writes a backup to a disk. A disk has no empty state and no owner to ask, so an interrupted restore must leave something that nobody can mistake for a complete disk, and a damaged backup must never cost the old content.

Milestone 3, part 4 of 5. Needs [write-guard](write-guard.md) and [vss-backup](vss-backup.md). The test environments [P], [R] and [VM] are defined in [windows-storage](windows-storage.md).

Constraints: order per [architecture section 4](../docs/architecture.md). The target is always an authorised disk of the guard, so in M3 a VHDX of the test harness and nothing else.

Terms: *target* = the disk being written. *Tables* and *checked in advance* as in [image-restore](image-restore.md). *Table areas* = the first and the last MiB of the target. *Valid primary table* = an MBR signature in sector 0, or a GPT header in sector 1 that passes its checks. *Valid backup table* = a GPT header in the last sector that passes its checks.

A restore has these phases:

| Phase | From | State after a failure, a cancel or a kill in it |
|---|---|---|
| 1 Checks | Start | Content unchanged; target as online as before |
| 2 Offline | The target is taken offline | Content unchanged; online again as before, except after a kill |
| 3 Content | The first write, which erases sectors 0 and 1 | No valid primary table; no valid backup table once the erasure was flushed; offline |
| 4 Tables | The first write of the backup table | No valid primary table, or complete; offline |

### Actors
| Actor | Human/System | Description |
|---|---|---|
| User | Human | Chooses backup and target |
| Repository | System | Source; may be damaged or forged |
| Target disk | System | Can fail, vanish, or hold old data |
| Windows | System | Mounts volumes and changes disks as soon as they are online |

### Functional Requirements
**Content**
- FR-01 [Must]: When asked to restore a backup to a disk, the system shall write every used unit and both tables as they were on the source.
- FR-02 [Must]: The system shall write a chunk only after its content matched its id.
- FR-03 [Must]: The system shall write zeros where the backup records a chunk of zeros.

**Checks in advance**
- FR-04 [Must]: The system shall make all checks of FR-06 and FR-07 of image-restore in phase 1.
- FR-05 [Must]: The system shall write only to a disk that the guard authorised.
- FR-06 [Must]: If the logical sector size or the size of the target differs from that of the source, then the system shall refuse it with `InvalidArgument`.
- FR-07 [Must]: If overwriting was not requested, then the system shall refuse every target, also one without a partition table and one that looks empty, because only reading the whole disk could show that it holds no data.

**Order and interruption**
- FR-08 [Must]: The system shall take the target offline before it writes to it.
- FR-09 [Must]: From the first write on, the system shall leave the target offline, whatever the result.
- FR-10 [Must]: The system shall overwrite the table areas with zeros, sectors 0 and 1 in the first write, and flush, before it writes other content.
- FR-11 [Must]: The system shall write the tables only after all other content was flushed, the backup table first and flushed before the primary one.
- FR-12 [Must]: If a restore fails or is cancelled in phase 1 or 2, then the system shall leave the content of the target unchanged, bring it back online if it was online before, and return the plain error.
- FR-13 [Must]: If a restore fails or is cancelled in phase 3, then the system shall leave the target without a valid primary table and return `IncompleteTarget`.
- FR-14 [Must]: When a restore is repeated with overwriting after an interruption, the system shall complete it.
- FR-15 [Should]: Where reading back is requested, the system shall read all written content from the disk past the cache of Windows and compare it, before it writes the tables.
- FR-19 [Must]: When phase 4 has begun, the system shall ignore a cancel, and return `IncompleteTarget` if a write or flush fails.
- FR-20 [Must]: The system shall overwrite the first and the last MiB of each partition that the backup records without content with zeros, or all of it if it is smaller than 2 MiB, so that no old file system is found there.
- FR-21 [Must]: If another restore uses the target, then the system shall refuse it with `InvalidArgument`, from the moment the other one was authorised until it ends.
- FR-22 [Must]: If a volume that holds the repository folder, or one of its `packs`, `index`, `manifests`, `tombstones` or `locks` folders, is a volume of this computer, then the system shall treat its disks as disks of the repository, whatever path leads to it. For a path on a server, the volume serial numbers are compared. A folder whose serial number cannot be read makes the place of the repository unknown.
- FR-23 [Must]: If the target is write-protected, then the system shall refuse it in phase 1, before it is taken offline.

**CLI**
- FR-16 [Must]: Before phase 2, the CLI shall print the number, model, serial number and size of the target, the partitions found on it, and whether it has the disk GUID that the backup records.
- FR-17 [Must]: After a success the CLI shall state BR-03.
- FR-18 [Must]: Progress and cancel shall follow [image-restore](image-restore.md) FR-20.

### Business Rules
- BR-01: Success is reported only after the primary table was written and flushed.
- BR-02: Unused chunks are not written, and neither is the middle of a partition without content (FR-20). Old content of the target stays there, which FR-17 says.
- BR-03: The closing message has these statements: the disk is offline and how to bring it online; one of the two disks has to be disconnected first if source and copy are attached to the same Windows, because Windows changes the identity of a duplicate; space that was unused in the backup, and partitions without content, can still hold old data of the target; the content is unencrypted, if the backup records BitLocker; partitions that were recorded without content, by name.
- BR-04: The volumes of a restored disk are in the state of the snapshot. Windows replays their log when it mounts them, so the comparison of bytes is made before the disk is first online, and `chkdsk` runs afterwards.
- BR-05: The readers lock is checked right before the first write, by FR-23 of [windows-storage](windows-storage.md). If it is lost, FR-12 applies; after the first write, FR-24 there applies.

### Inputs
| Name | Type | Required | Constraints |
|---|---|---|---|
| Repository (`--repo`), backup | as in image-restore | yes | |
| Target disk (`--disk`) | integer | yes, instead of a target path | Authorised by the guard |
| `--overwrite` | flag | yes, for every disk | FR-07 |
| `--read-back` | flag | no | FR-15 |

### Outputs
| Name | Type | Constraints |
|---|---|---|
| Restored disk | disk | Offline, with the tables of the source |
| Report | structure; text in the CLI | Bytes written, partitions without content, whether it was read back, duration |
| Exit code | 0 to 4 | As in [image-backup](image-backup.md) |

### Error Cases
| Condition | Expected behaviour |
|---|---|
| Manifest, map or index damaged, pack missing | `Corrupt` or `Missing`; target unchanged and still online |
| Guard refuses | `GuardRefused`; target unchanged |
| Serial number of a repository folder cannot be read | `GuardRefused`, place of the repository unknown; target unchanged |
| Target is write-protected, or this cannot be found out | `GuardRefused`; target unchanged and as online as before |
| Other size or sector size | `InvalidArgument` naming both values; target unchanged |
| No `--overwrite` | `InvalidArgument` saying what was found on the disk; target unchanged |
| Target cannot be taken offline | `Target`; nothing written; still online |
| Failure or cancel after it was taken offline, before the first write | The plain error; content unchanged; online again. If that fails, the message says that the disk is offline |
| Another restore uses the target | `InvalidArgument` within 1 s, exit code 2; nothing changed |
| Readers lock lost before the first write | `Storage`; as above |
| Chunk content damaged | `Corrupt` naming the pack; target incomplete |
| Write or flush error, target detached | `Target` with the offset; reported as incomplete |
| Read back differs | `Target` with the offset; no tables written; reported as incomplete |
| Cancelled or killed | As in the table of phases; a repeated restore succeeds |
| Prune is deleting packs | `Locked`; target unchanged |

### Acceptance Criteria
One criterion = one test. V1 to V3 as in vss-backup. The *comparison tool* compares the reference copy of the snapshot (vss-backup, test seam) with the target, without the code of the restore.

**Round trip**
- AC-01 `restored_disk_equals_the_snapshot` [R] (FR-01, FR-03): Given a target of the same size that is filled with 0xFF, and backups of V1 to V3, When restored, Then every used cluster equals the reference copy and both tables equal those of the backup, before the target is first online.
- AC-02 `windows_accepts_the_restored_volume` [R] (FR-01): Given AC-01 and the source detached, When the target is brought online, Then the volume mounts, all file hashes equal those of the snapshot And `chkdsk` without repair ends with exit code 0.
- AC-03 `each_incremental_backup_restores_its_own_moment` [R] (FR-01): Given three backups with changes in between, When each is restored, Then each has the file hashes of its snapshot And `chkdsk` ends with 0.
- AC-04 `windows_11_accepts_the_restored_volume` [VM] (FR-01): Given Windows 11, When AC-02 and AC-03 run there, Then both pass.
- AC-05 `restored_bitlocker_volume_is_readable` [VM] (FR-01, FR-17): Given a backup of an unlocked BitLocker volume, When restored and brought online, Then its files are readable without a key And the CLI said that the content is unencrypted.

**Checks in advance**
- AC-06 `damaged_backup_leaves_the_disk_untouched` [R] (FR-04, FR-12): Given a deleted pack, a damaged map and a contradicting manifest, When restored with overwriting, Then each returns its error, the content of the target is unchanged And its volume is still online.
- AC-07 `unsuitable_disk_is_never_changed` [P] (FR-05, FR-06): Given a target that the guard refuses, one that is a sector larger, one that is smaller and one with another sector size, When restored with overwriting, Then the matching error is returned And the target recorded no change.
- AC-08 `every_disk_needs_overwrite` [R] (FR-07): Given a disk with a GPT, one with an MBR, one with a damaged GPT, one with a file system in sector 0 and no table, one that is zero but for one sector in the middle, and one of only zeros, When restored without the flag, Then each is refused, unchanged and as online as before And with the flag each restore succeeds.

**Order and interruption**
- AC-09 `operations_have_the_required_order` [P] (FR-08, FR-10, FR-11, FR-15): Given a target that records operations, When restored with reading back, Then the order is: offline, zeros to sectors 0 and 1, zeros to the rest of the table areas, flush, content, flush, reading back, backup table, flush, primary table, flush.
- AC-10 `interrupted_disk_never_looks_complete` [P] (FR-13, FR-14, FR-19): Given a target with a valid old GPT and a restore with N operations, When it stops after operation n, for every n from 0 to N, with and without loss of what was not flushed, Then the state is the one that the table of phases gives for n, or, if the first write was lost, the content is unchanged And a repeated restore with overwriting succeeds.
- AC-11 `killed_disk_restore_can_be_repeated` [R] (FR-13, FR-14): Given a child process killed at 20 random moments, When examined, Then the content is unchanged, there is no valid primary table, or the disk is complete And a repeated restore with overwriting succeeds, also on a disk that was left offline.
- AC-12 `target_stays_offline_after_the_first_write` [R] (FR-08, FR-09): Given a success, a damaged chunk and a cancel in phase 3, When each call has returned, Then the target is offline And Windows has mounted no volume of it.
- AC-13 `detached_target_is_reported` [R] (FR-13): Given a target that is detached in the middle, When the call returns, Then `IncompleteTarget` with `Target` is returned within 60 s And no other disk was written.
- AC-14 `cancelled_disk_restore_is_incomplete` [P] (FR-13, FR-18): Given a cancel at 20 random moments of phase 3, When the call returns, Then the result is `Cancelled` inside `IncompleteTarget` And there is no valid primary table.
- AC-19 `failure_before_the_first_write_changes_nothing` [R] (FR-12): Given an online target with a volume, and a cancel and a lost readers lock, both between taking it offline and the first write (write-guard AC-11 covers a changed identity), When each call returns, Then the plain error is returned, the content is unchanged And the volume is online again.
- AC-20 `cancel_has_no_effect_on_the_tables` [P] (FR-19): Given a cancel after the first write of phase 4, When the call returns, Then the restore succeeded.
- AC-21 `old_file_system_is_not_found_in_unstored_partition` [R] (FR-20): Given a target with an NTFS volume exactly where the backup has an excluded partition, When restored and brought online, Then Windows finds no file system in that partition.
- AC-22 `disk_in_use_by_another_restore_is_refused` [R] (FR-21): Given a restore to a disk in another process, in phase 1 and in phase 3, When a second one starts to the same disk, Then it returns `InvalidArgument` within 1 s And the first succeeds.
- AC-15 `corrupt_chunk_is_not_written_to_disk` [P] (FR-02): Given one changed byte in a stored chunk, When restored, Then `Corrupt` names the pack And the recorded writes do not have that chunk.
- AC-16 `read_back_finds_a_difference` [P] (FR-15): Given a target that changes one byte after a write, When restored with reading back, Then `Target` with the offset is returned And no table was written.
- AC-17 `read_back_succeeds_on_a_disk` [R] (FR-15): Given an intact target, When restored with reading back, Then the restore succeeds And the report says that it was read back.

**Targets that must not be written**
- AC-23 `repository_behind_an_unknown_share_name_is_protected` [R] (FR-22): Given a repository on a VHDX, reached through a share of this computer, and a computer that does not know the share name, When that disk is to be authorised, Then `GuardRefused` says that it holds the repository And the disk is unchanged.
- AC-24 `write_protected_disk_is_refused_unchanged` [R] (FR-23): Given a target set read-only, and one attached read-only, When restored with overwriting, Then `GuardRefused` names the write protection, And the content is unchanged and the disk as online as before.
- AC-25 `linked_folder_behind_an_unknown_share_name_is_protected` [R] (FR-22): Given AC-23 with `packs` as a junction to a second VHDX, When that second disk is to be authorised, Then the same refusal.

**CLI**
- AC-18 `cli_names_the_target_and_what_to_do` [R] (FR-16, FR-17): Given a backup with a reserved partition, and as target once the disk it was made of, When restored, Then all items of FR-16 are printed before phase 2 And the closing message has each statement of BR-03 that applies.

### Non-Functional Requirements
- NFR-01: A restore uses at most 512 MiB plus 64 bytes per indexed blob of heap memory.
- NFR-02: The restore to a disk uses the same code for checks and content as the restore to a file; only the target differs.
- NFR-03: No test names a disk by a fixed number. The number comes from the harness that attached the disk.

### Verification
| Requirement | Method |
|---|---|
| FR-01 to FR-23 | Test: the AC naming that FR |
| NFR-01 | Test with a counting allocator |
| NFR-02, NFR-03 | Inspection |

Not verified here: that a restored system boots (M4), real disks, and power loss while writing.

### Required document changes
- **architecture.md** section 4: the phases; M3 refuses a target of another size; reading back comes before the tables; the target stays offline; partitions without content (FR-20). Section 9: the lock of a disk target (FR-21); `--overwrite` is needed for every disk. Section 6: `TargetOp` gains taking offline, erasing and reading back.
- **image-restore.md**: "Reading the target back" is settled here for disks. For image files it stays open.

### Out of Scope
- A larger target, and moving the backup table - M4. Resizing partitions - not planned.
- Restoring one partition of a backup - M4 or later.
- Erasing old data in unused space - not planned; it would multiply the time and wear, and other tools do it.
- Bringing the disk online - the user decides when, because of duplicate identities.
- Physical disks - M6.

### Risks
- Windows may write to a disk between attaching and taking it offline. Phase 3 overwrites every used cluster and both tables afterwards.
- On Windows Server, new disks can be offline by default, on Windows 11 online. AC-04 covers the difference.
- An error between the two table writes can leave a valid backup table without a primary one. Some tools then offer a repair. The report says "incomplete".

### Assumptions
- A-02: A serial number collision, or a repository on a share while the target holds a sector clone of its volume, only causes a refusal.
- A-03: AC-23 and AC-25 hide only the share name; SMB, disks and volumes are real. A real DFS namespace is not tested. A link at `packs\xx` or a single pack that the server follows is not seen by the guard.
- A-01: `chkdsk` without repair on a mounted volume can report errors that are none if something writes at the same time. The tests write nothing meanwhile.

### Open Questions
- None. Q8 ([vss-backup](vss-backup.md)) and Q12 ([write-guard](write-guard.md)), which decide what is restored and where to, are answered.
