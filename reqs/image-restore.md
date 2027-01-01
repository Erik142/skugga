## Feature: Restore a backup to a raw image file
status:            ready
priority:          must
version:           1.0

### Problem Statement
A backup is worth nothing until it was restored. This feature writes a backup into an image file that has the original partition table and all used data. Restoring is also the most dangerous operation of the tool: it writes to a path the user names, driven by repository content that may be forged. It must therefore be unable to touch anything but a regular file, and an interrupted restore must never look complete.

Milestone 2, part 3 of 4. Needs [disk-layout](disk-layout.md) and [image-backup](image-backup.md).

Constraints: write order per [architecture section 4](../docs/architecture.md), the same as for disks in M3; no code that can write to a device exists in M2.

Terms: *target* = the image file being written. *Tables* = the raw extents with the protective MBR and both GPT copies. *Checked in advance* = before the target is first modified. *First modified* = created, truncated or written.

### Actors
| Actor | Human/System | Description |
|---|---|---|
| User | Human | Chooses backup and target |
| Repository | System | Source; may be damaged or forged |
| Target file system | System | Can be full, or limit the file size |

### Functional Requirements
**Content**
- FR-01 [Must]: When asked to restore a backup, the system shall write an image file of the original disk size in which every used unit equals the source.
- FR-02 [Must]: The system shall make everything the backup does not hold read as zeros.
- FR-03 [Must]: The system shall write the tables byte for byte as they were.
- FR-04 [Must]: The system shall write a chunk only after its content matched its id.
- FR-05 [Should]: The system shall not allocate space in the target for unused or zero chunks, where the file system allows it.

**Checks in advance**
- FR-06 [Must]: The system shall check in advance that the manifest keeps all rules, including BR-04 of [disk-layout](disk-layout.md).
- FR-07 [Must]: The system shall check in advance that every region map is valid and that every blob is indexed in a pack that exists with the right length, with a raw length equal to that of its chunk.
- FR-08 [Must]: If the target is anything but a regular file, then the system shall refuse it.
- FR-09 [Must]: If the last part of the target path is a link, then the system shall refuse it.
- FR-10 [Must]: If the target exists, then the system shall refuse it unless overwriting was requested.
- FR-11 [Must]: If the target's directory is the repository directory or lies below it, judged by file identity and not by the spelling of the path, then the system shall refuse it.
- FR-21 [Must]: If an existing target has more than one hard link, then the system shall refuse it.
- FR-12 [Must]: If the backup is of a single volume (source kind 2), then the system shall refuse it with `Corrupt`, or with `Unsupported` if its minor version is higher than the one this program writes. (Changed by [format-freeze](format-freeze.md) BR-01.)

**Order and interruption**
- FR-13 [Must]: When overwriting, the system shall discard the old content of the target before writing new content.
- FR-14 [Must]: The system shall write the tables only after all other content was flushed.
- FR-15 [Must]: If a restore fails or is cancelled after the target was first modified and before the tables are written, then the system shall leave the target without a valid GPT and report it as incomplete.
- FR-22 [Must]: If a restore fails or is cancelled before the target was first modified, then the system shall leave an existing target unchanged and an absent one absent.
- FR-16 [Must]: When a restore is repeated with overwriting after an interruption, the system shall complete it.
- FR-17 [Must]: On Unix, the system shall create the target with access for its owner only.

**CLI**
- FR-18 [Must]: `skugga restore` shall accept a full backup id or a unique prefix of at least 4 hex digits.
- FR-19 [Must]: The report shall list partitions recorded without content.
- FR-20 [Must]: The system shall report progress and accept a cancel as a backup does.

### Business Rules
- BR-01: File type, link and hard link checks are made on the handle that is then written, so that nothing can be swapped in between.
- BR-02: The tool never deletes the target, not even after a failure: the path is the user's.
- BR-03: Success is reported only after the tables were written and flushed.
- BR-04: Tests never name a real disk. `/dev/null` stands for device nodes.
- BR-05: File identity on Unix is device and inode number. The resolved parent directory of the target and each directory above it are compared with the repository directory.

### Inputs
| Name | Type | Required | Constraints |
|---|---|---|---|
| Repository (`--repo`) | path | yes | Existing repository |
| Backup | hex text | yes | 32 digits, or a unique prefix of at least 4 |
| Target | path | yes | Absent, or a regular file with `--overwrite`; the parent directory exists |
| `--overwrite` | flag | no | Default off |

### Outputs
| Name | Type | Constraints |
|---|---|---|
| Image file | file | Length = sectors x logical sector size |
| Report | structure; text in the CLI | Bytes written, partitions without content, duration |
| Exit code | 0 to 4 | As in [image-backup](image-backup.md) |

### Error Cases
| Condition | Expected behaviour |
|---|---|
| Manifest, map or index damaged, blob or pack missing, data blob of the wrong length | `Corrupt` or `Missing`; the target is not created or changed |
| Chunk content damaged | `Corrupt` naming the pack; target incomplete (FR-15) |
| Target is a device, FIFO, socket, directory or link | `InvalidArgument` within 1 s; nothing written |
| Target inside the repository, or with several hard links | `InvalidArgument`; nothing changed |
| Target exists, no `--overwrite` | `InvalidArgument`; file unchanged |
| Target in use by another restore (locked) | `InvalidArgument`, exit 2; nothing changed |
| Target moved, replaced or given another name between opening it and the first change | `InvalidArgument`; nothing changed |
| Target or its directory cannot be flushed | `Target`; nothing changed |
| Another program changes the length of the target (it grows or shrinks), or moves or removes it, while it is written | `Target`, found at the next flush; reported as incomplete |
| Prefix unknown or ambiguous | `InvalidArgument`; an ambiguous one lists the matches |
| Target full, or file size not possible | `Target{offset}`; target incomplete |
| Prune is deleting packs | `Locked`; target not touched |
| Repository vanishes, or cancel | `Storage` or `Cancelled`; target untouched (FR-22) or incomplete (FR-15) |
| Writing or flushing the tables fails | `Target`; reported as incomplete, although all content was already flushed |

### Acceptance Criteria
One criterion = one test. Images are compared by a test helper that does not use the restore code.

**Content**
- AC-01 `restored_image_equals_source` (FR-01, FR-02, FR-03): Given the images of AC-01 in image-backup, When backed up and restored, Then length, both tables and every used unit are equal And everything else reads as zeros.
- AC-02 `random_images_round_trip` (FR-01, property): Given random layouts, bitmaps, sector and chunk sizes, When backed up and restored, Then used units are equal.
- AC-03 `every_incremental_backup_restores_its_own_state` (FR-01): Given three backups of an image changed in between, When each is restored, Then each equals the image at its time.
- AC-04 `corrupt_chunk_is_never_written` (FR-04, FR-15): Given one changed byte in a stored chunk, When restored, Then `Corrupt` names the pack, that chunk's place in the target reads as zeros And the target has no valid GPT.
- AC-05 `restored_image_is_sparse` (FR-05): Given a 1 GiB image with 1 MiB of used data, When restored on APFS or ext4, Then the target occupies at most 64 MiB.

**Checks in advance**
- AC-06 `contradicting_manifest_leaves_target_untouched` (FR-06): Given a manifest with a correct checksum whose stream position differs from its GPT, and an existing target, When restored with overwriting, Then `Corrupt` is returned And the target is unchanged.
- AC-07 `missing_data_leaves_target_untouched` (FR-07, FR-22): Given a deleted pack, a truncated pack, a damaged map, an id that no index lists and a data blob shorter than its chunk, When restored with overwriting, Then each returns an error naming the object And the target is unchanged.
- AC-08 `refuses_target_that_is_not_a_regular_file` (FR-08): Given `/dev/null`, a FIFO without a reader, a socket and a directory, When restored with overwriting, Then each returns `InvalidArgument` within 1 s And nothing was written.
- AC-09 `refuses_linked_target` (FR-09): Given links to a regular file, to `/dev/null` and to nothing, When restored with overwriting, Then each returns `InvalidArgument` And neither link nor destination changed or appeared.
- AC-10 `existing_target_needs_overwrite` (FR-10): Given an existing file, When restored without the flag, Then it is refused and unchanged And with the flag the restore succeeds.
- AC-11 `refuses_target_inside_repository` (FR-11): Given a pack file as target, a new name in the repository, and the same through `..` and through a linked parent directory, When restored with overwriting, Then each is refused And the repository is unchanged.
- AC-22 `refuses_repository_path_in_other_case` (FR-11): Given a file system that ignores case, as APFS does by default, and the repository path in other letter case, When a new name below it is the target, Then it is refused And the repository is unchanged. On a case-sensitive file system the test reports that it did not apply.
- AC-23 `refuses_target_with_several_hard_links` (FR-21): Given a file outside the repository that is a hard link to a pack, and one that is linked twice elsewhere, When restored with overwriting, Then both are refused And both are unchanged.
- AC-12 `volume_backup_is_refused` (FR-12): Given a backup of source kind 2, once with this minor version and once with a higher one, When restored, Then the first returns `Corrupt` and the second `Unsupported` And no target exists.

**Order and interruption**
- AC-13 `tables_are_written_after_flushed_content` (FR-13, FR-14): Given a target that records operations and holds an old image, When restored, Then the old content is discarded before the first write, a flush follows the last content write and precedes the first table write And another flush precedes the success report.
- AC-14 `interrupted_restore_never_looks_complete` (FR-15, FR-16): Given a target with an older valid image and a restore with N target operations, When it stops after operation n, for every n from 0 to N, Then the target is untouched, has no valid primary GPT, or is complete And a repeated restore succeeds.
- AC-15 `killed_restore_can_be_repeated` (FR-15, FR-16): Given a child process killed at 20 random moments, When examined, Then the target is untouched, has no valid primary GPT, or is complete And a repeated restore succeeds.
- AC-16 `full_target_is_reported_with_offset` (FR-15): Given a target that reports "no space" in the middle, When restored, Then `Target` with the offset is returned And the target has no valid GPT.
- AC-17 `cancelled_restore_is_incomplete` (FR-15, FR-20): Given a cancel at 20 random progress points after the target was first modified and before the tables are written, When the call returns, Then the result is `Cancelled` And the target exists without a valid GPT.
- AC-24 `cancel_during_checks_leaves_target_untouched` (FR-20, FR-22): Given a cancel at 20 random points of the checks in advance, once with an existing and once with an absent target, When the call returns, Then the result is `Cancelled` And the target is unchanged or still absent.
- AC-18 `restored_file_is_private` (FR-17): Given umask 022, When a new target is created, Then its mode is 0600 And an overwritten file keeps its mode.

**CLI**
- AC-19 `cli_restores_by_unique_prefix` (FR-18): Given two backups, When restored with a full id, a unique prefix, a prefix of 3 digits, an unknown one and an ambiguous one, Then the first two succeed And the others exit with 2 without a target.
- AC-20 `cli_reports_partitions_without_content` (FR-19): Given a backup with a reserved partition, When restored, Then the output names it.
- AC-21 `cli_says_target_is_incomplete` (FR-15): Given a damaged chunk, When restored, Then standard error names the target as incomplete and not usable And the exit code is 3.

### Non-Functional Requirements
- NFR-01: A restore uses at most 512 MiB plus 64 bytes per indexed blob of heap memory, measured as in image-backup.
- NFR-02: Exactly one module opens a file for writing outside the repository. Disks are written only through the guard, and the source search of [write-guard](write-guard.md) BR-07 finds no violation. (The second sentence replaced "No crate source names a disk or volume device path", see write-guard, "Required document changes".)
- NFR-03: All tests pass on macOS arm64 and Linux.

### Verification
| Requirement | Method |
|---|---|
| FR-01 to FR-22 | Test: the AC naming that FR |
| NFR-01 | Test with a counting allocator |
| NFR-02 | First sentence: inspection by search, repeated at milestone end. Second: [write-guard](write-guard.md) AC-14 |
| NFR-03 | Test run on both systems; otherwise NOT VERIFIED |

Not verified here: that a restored image boots or passes `chkdsk` (M3, M4), and real power loss while writing.

### Required document changes
- **architecture.md** section 4: the checks in advance (FR-06, FR-07) are added before the first write. Section 9: links, existing files, files with several hard links and paths inside the repository are refused.
- **format.md**: none beyond [disk-layout](disk-layout.md).

### Out of Scope
- Writing to disks or volumes, and the write guard - M3.
- Restoring to another size or sector size, single partitions or files - M4 or later.
- Rescuing what is readable from a damaged backup - deferred; it needs its own rules for marking gaps.
- Reading the target back after the restore - settled for disks by [disk-restore](disk-restore.md) FR-15 (on request, before the partition tables are written). Still open for image files.
- Restoring to standard output, VHDX or qcow2 - not needed; other tools convert raw images.

### Risks
- FR-11 does not recognise the repository if the same share is mounted a second time under another device number. File identity on Windows is an M3 item.
- FR-07 reads every map first, which delays the start on large backups. It is the price for never destroying an existing target because of a damaged backup.
- With `--overwrite`, the old target is lost as soon as writing starts, even if the restore then fails.

### Assumptions
- A-01: Users restore to a path on a local file system. Network file systems are not tested in M2.
- A-02: Leaving an incomplete file behind is better than deleting something at a path the user named.

### Open Questions
- [x] Q6 May a restore replace an existing file? Only with `--overwrite`, and never a link. - owner: user
