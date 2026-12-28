## Feature: Keep a repository safe on Windows and over SMB
status:            ready
priority:          must
version:           1.0

### Problem Statement
The repository protocol was built and tested on macOS and Linux. On Windows three of its foundations are missing: names are not made durable, a virus scanner that opens a new file can make a backup fail, and files cannot be told apart by identity, so restoring to a file is switched off. The usual place for a repository is a NAS, reached over SMB, where nothing about flushes, locks or a lost connection was ever checked. This feature closes these gaps, so that a backup reported as successful from Windows is as safe as one from macOS.

Milestone 3, part 1 of 5. Needs the milestone 2 features. Followed by [write-guard](write-guard.md), [vss-backup](vss-backup.md), [disk-restore](disk-restore.md) and [format-freeze](format-freeze.md).

Constraints: protocol per [architecture sections 7 to 9](../docs/architecture.md) and [format.md section 13](../docs/format.md). SMB is reached only through the operating system's client, as a UNC path. No disk or volume is opened here. AC-17 uses the VHDX harness (FR-11 and FR-12 of write-guard), which is therefore built first.

Terms: *name is durable* = it survives a power cut. *Blocked by another program* = Windows answers a rename or a deletion with error 5 (access denied), 32 (sharing violation) or 33 (lock violation). *Loopback share* = an SMB share of the test machine that the same machine opens as `\\localhost\...`. *File identity* on Windows = volume serial number and 128-bit file id, read from the open handle.

Test environments, used in all milestone 3 files:

| Tag | Where | State |
|---|---|---|
| [P] | Every system: macOS, Linux, Windows, with fakes or files. Linux runs in a local arm64 VM on the Mac and, for x86_64, in CI | macOS and CI available; local Linux VM to be made |
| [R] | GitHub `windows-latest` runner: administrator, Windows Server, VHDX and loopback share | Available; the loopback share is not tried yet |
| [VM] | Windows 11 x86_64 VM under KVM on the rented host (below) | Not rented (Q13) |
| [VM+S] | The same VM, plus Samba and a firewall on the rented host | Not rented (Q13) |

A criterion that did not run in its environment is reported as NOT VERIFIED.

*Rented host* = an x86_64 Linux machine with KVM (dedicated, or with nested virtualization), rented for a test run. The Mac is arm64 and cannot run Windows 11 x86_64 with hardware virtualization. Rules for it:
- Renting it, with provider and cost, needs the user's approval each time. Until then [VM] and [VM+S] are NOT VERIFIED.
- It is made by a script, so that a run can be repeated, and deleted after the run, once the logs were copied to the Mac.
- It holds test data only: no real backup, no credentials beyond those of the run.
- Samba, the VM and its remote access are reachable through SSH only, never from the internet.
- The user's own Linux machines are production systems. No test runs there and nothing is installed there.

### Actors
| Actor | Human/System | Description |
|---|---|---|
| User | Human | Backs up a Windows PC to a local disk or a NAS |
| Virus scanner, search indexer | System | Opens new files for a moment, without letting others rename or delete them |
| SMB server | System | Windows or Samba; can close a session, vanish, fill up, or ignore flushes |
| Other client | System | Uses the same repository, possibly from another operating system |

### Functional Requirements
**Publishing and deleting**
- FR-01 [Must]: If publishing a file is blocked by another program, then the system shall repeat the rename until it succeeds or 10 s have passed.
- FR-02 [Must]: If deleting a repository file is blocked by another program, then the system shall repeat the deletion within the limits of BR-01.
- FR-03 [Must]: On Windows, when a protocol step requires durable names, the system shall flush every directory above the names, up to and including the repository directory, before the next step starts.
- FR-04 [Must]: If the file system does not offer flushing a directory (BR-02), then the system shall go on and warn once per run. (Q11)
- FR-05 [Must]: If flushing a directory fails for any other reason, then the system shall stop with `Storage`.
- FR-06 [Must]: If a directory of the repository is a symbolic link, a junction or a mount point, then the system shall refuse it as on Unix.

**Locks**
- FR-07 [Must]: While a process on Windows holds a repository lock, the system shall refuse a conflicting lock of another process with `Locked`, on NTFS and over SMB.
- FR-08 [Must]: When a process that holds a lock has ended, the system shall give the lock to the next run within 5 s.
- FR-09 [Must]: If the SMB session that held the writer lock was closed, then the system shall refuse to commit.
- FR-10 [Must]: While a Windows client holds a lock on a Samba share, the system shall refuse a conflicting lock of a macOS or Linux client, and the reverse.
- FR-22 [Must]: Before each deletion in forget and prune, the system shall check both locks (BR-03) and, if one is lost, stop with `Storage` without deleting anything more.
- FR-23 [Must]: Right before a restore first modifies its target, the system shall check the readers lock (BR-03) and, if it is lost, return `Storage` with the target unchanged.
- FR-24 [Must]: If the readers lock is lost after the target was first modified, then the system shall go on with the restore. Each chunk is checked before it is written, and a missing one ends the restore as incomplete.

**Lost and full storage**
- FR-11 [Must]: If a share vanishes during a session, then the system shall fail with `Storage` without creating a backup.
- FR-12 [Must]: If a share vanishes during listing, then the system shall fail with `Storage` instead of returning fewer backups.
- FR-13 [Must]: If the volume or the quota of the storage is exhausted, then the system shall return `StorageFull`.
- FR-14 [Should]: When cancelled while a storage call is blocked, the system shall return `Cancelled` within 10 s.
- FR-15 [Must]: The system shall take the age of a tombstone from file times that the SMB server set.

**Files outside the repository**
- FR-16 [Must]: On Windows, the system shall restore a backup to an image file under all rules of [image-restore](image-restore.md) that are not limited to Unix.
- FR-17 [Must]: If a target or image path names a device, a reserved device name or an alternate data stream, then the system shall refuse it with `InvalidArgument`.
- FR-18 [Must]: If the file system gives no file identity, then the system shall refuse to restore to a file there, with `Unsupported`.
- FR-19 [Must]: On Windows, the system shall refuse a source image that is a file of the repository, judged by file identity.
- FR-20 [Should]: On NTFS, the system shall not allocate space in the target for unused or zero chunks.
- FR-21 [Won't, milestone 3]: Setting access control lists on a repository. Those of the directory or share decide.

### Business Rules
- BR-01: One blocked deletion is repeated for at most 10 s. All repetitions of one command together take at most 60 s; after that, each blocked deletion gets one attempt. What then happens to the file is defined by [repository-maintenance](repository-maintenance.md).
- BR-02: "Not offered" means that Windows answers the flush of the directory with error 1 (invalid function) or 50 (not supported), or on a share also with 87 (invalid parameter). On a local NTFS volume nothing counts as "not offered": there, each of these errors is a defect or a failure, and FR-05 applies. Every other error is a failure everywhere.
- BR-03: A lock is checked by a request through the handle that holds it, which the server has to answer and not a cache of the client. For the writer lock this is the write that format.md section 13 defines. For `locks/readers`, nothing is written: the request asks for a property of the open file. An error means that the lock is lost. A server gives up the lock together with the open file, so a handle that still works, also after a reconnection, has held its lock all the time **[U]** (AC-29). A lost lock is never taken again within the same operation. On a read-only file system, where a reader has no lock, there is no check.
- BR-04: After the time limits of FR-01 and BR-01, the error names the file and says that another program has it open.
- BR-05: Opening a file for reading never prevents others from renaming or deleting it.

### Inputs
| Name | Type | Required | Constraints |
|---|---|---|---|
| Repository (`--repo`) | path | yes | Local path, mapped drive or UNC path |
| Target, source image | path | as in milestone 2 | FR-17 |

### Outputs
| Name | Type | Constraints |
|---|---|---|
| Warning "names not durable" | entry in the report; text in the CLI | At most once per run |
| Exit code | 0 to 4 | As in [image-backup](image-backup.md) |

### Error Cases
| Condition | Expected behaviour |
|---|---|
| New file blocked for longer than 10 s | `Storage` naming the file; no backup; earlier ones intact |
| Pack blocked during prune | Reported as not deleted; the next prune tries again |
| Directory flush not offered | Success with a warning (FR-04) |
| Directory flush fails | `Storage` |
| Second writer, local or over SMB | `Locked` within 1 s, exit code 4 |
| SMB session closed by the server before the commit | `Storage`; no manifest |
| A lock lost during forget or prune | `Storage`; nothing more is deleted; all backups intact |
| Readers lock lost during a restore | Before the first change: `Storage`, target unchanged. After it: the restore goes on (FR-24) |
| Share vanishes, during a run or a listing | `Storage`; the next run after its return succeeds |
| Storage full | `StorageFull`; earlier backups intact |
| Target path of a device, such as `\\.\PhysicalDrive<n>` or `NUL`, or `disk.img:stream` | `InvalidArgument` within 1 s; nothing opened for writing |
| Power cut of the client | Earlier backups intact |

### Acceptance Criteria
One criterion = one test.

**Publishing and deleting**
- AC-01 `publish_waits_for_a_blocking_program` [R] (FR-01): Given a finished file that another process opened without sharing for 2 s, When it is published, Then it has its final name And the content is unchanged.
- AC-02 `publish_gives_up_after_ten_seconds` [R] (FR-01): Given the same for 30 s, When it is published, Then `Storage` names the file after 10 to 12 s And no backup is listed.
- AC-03 `delete_waits_for_a_blocking_program` [R] (FR-02): Given an aged dead pack that another process holds for 2 s, When pruned, Then the pack is gone.
- AC-04 `blocked_deletions_share_one_minute` [R] (FR-02): Given ten aged dead packs that another process holds all the time, When pruned, Then prune ends within 90 s, names all ten And every backup has its full content.
- AC-05 `names_are_flushed_on_windows` [R] (FR-03): Given a record of all flushes, When a backup, a forget and a prune run, Then each directory above a published or removed name was flushed before the next step of the protocol And the last of them is the repository directory.
- AC-06 `power_cut_keeps_earlier_backups` [VM] (FR-03): Given a repository on a disk of the VM that the host writes without a cache, When the QEMU process is killed at 20 random moments of a backup and 20 of a prune, Then after each restart every backup that was reported as successful has its full content.
- AC-07 `missing_directory_flush_is_a_warning` [P] (FR-04): Given a storage on a share that answers a directory flush with each error of BR-02, When a backup runs, Then it succeeds And its report has the warning once.
- AC-08 `failed_directory_flush_stops_the_run` [P] (FR-05): Given a storage whose directory flush fails with an input/output error, and one on local NTFS that answers with 1, 50 and 87, When a backup, a forget and a prune run, Then each returns `Storage` And nothing is deleted.
- AC-09 `linked_directories_are_refused_on_windows` [R] (FR-06): Given a symbolic link, a junction and a mount point in place of `packs/`, When a session starts, Then each fails with `Storage` And nothing changed where the link leads.

**Locks**
- AC-10 `second_windows_writer_is_refused` [R] (FR-07): Given a session in another process, once on NTFS and once on a loopback share, When a second one starts, Then `Locked` is returned within 1 s And the first commits.
- AC-11 `killed_writer_frees_the_lock` [R] (FR-08): Given a writer killed with `TerminateProcess` at 20 random moments, once on NTFS and once on a loopback share, When the next run starts within 5 s, Then it succeeds And earlier backups have their full content.
- AC-12 `closed_session_prevents_commit` [R] (FR-09): Given a writer on a loopback share whose session the server closes, and a second writer that then takes the lock, When the first reaches its commit, Then it returns an error And only the second creates a backup.
- AC-13 `locks_exclude_other_systems` [VM+S] (FR-10): Given each lock of the table in format.md section 13 held from Windows, When macOS and Linux clients of the same share take a conflicting one, Then `Locked` is returned And the same holds with the roles swapped.
- AC-26 `lost_lock_stops_deletions` [R] (FR-22): Given a forget of three backups and a prune with ten aged dead packs on a loopback share, When the server closes the open file of the writer lock, or that of the readers lock, after the second deletion, Then `Storage` is returned, no further file is deleted, every remaining backup has its full content And a repeated run succeeds.
- AC-27 `lost_readers_lock_stops_a_restore_in_time` [R] (FR-23): Given a restore over an existing image file from a loopback share, When the server closes the open file of the readers lock during the checks in advance, Then `Storage` is returned And the target is unchanged.
- AC-28 `restore_goes_on_after_a_lost_lock` [R] (FR-24): Given the same after the target was first modified, and a prune by another process that then deletes aged dead packs, When the restore ends, Then it succeeds And the image equals the source.
- AC-29 `interrupted_lock_is_never_held_twice` [VM+S] (FR-09, FR-22): Given a writer whose connection is cut for 5 s and for 300 s, and a second client that asks for the lock all the time, When the connection is back and the first reaches its commit, Then either the second always got `Locked` and the first committed, or the first is refused.

**Lost and full storage**
- AC-14 `lost_share_creates_no_backup` [R] (FR-11): Given a loopback share that is removed in the middle of a run, When the run ends, Then `Storage` is returned within 120 s, no manifest exists And after the share is back the next run succeeds.
- AC-15 `lost_share_is_not_listed_as_empty` [R] (FR-12): Given a share that is removed between two steps of a listing, for each step, When listed, Then `Storage` is returned, Or the complete listing if only the read of an already open file was left.
- AC-16 `interrupted_network_creates_no_partial_backup` [VM+S] (FR-11): Given a firewall rule that drops all packets for 5 s, and one for 300 s, in the middle of a run, When the run ends, Then it either created a backup with its full content or returned `Storage` without one.
- AC-17 `full_volume_is_reported` [R] (FR-13): Given a repository on a VHDX of 64 MiB, When a larger backup runs, Then `StorageFull` is returned And the earlier backup has its full content.
- AC-18 `full_quota_is_reported` [VM+S] (FR-13): Given a Samba share with a quota, When it is exhausted, Then the result is as in AC-17.
- AC-19 `cancel_interrupts_a_blocked_call` [VM+S] (FR-14): Given a write that is blocked by dropped packets, When cancelled, Then `Cancelled` is returned within 10 s.
- AC-20 `tombstone_age_uses_the_server_clock` [VM+S] (FR-15): Given a client clock that is 100 h ahead of the server, and one that is 100 h behind, When a pack with a new tombstone is pruned, Then the pack is kept.

**Files outside the repository**
- AC-21 `image_restore_works_on_windows` [R] (FR-16): Given the criteria AC-01 to AC-04, AC-06, AC-07, AC-09 to AC-17 and AC-19 to AC-24 of image-restore, with junctions and links of Windows, When their tests run on Windows, Then all pass.
- AC-22 `refuses_device_and_stream_paths` [R] (FR-17): Given paths of devices that do not exist (`\\.\PhysicalDrive9999`, `\\?\Volume{00000000-0000-0000-0000-000000000000}`, `\\.\X:` with a letter that the test found unused), and `\\?\GLOBALROOT\Device\Null`, `NUL`, `CON` and `disk.img:stream`, as restore target and as source image, When run, Then each returns `InvalidArgument` that calls it a device or a stream, not a missing file, within 1 s, nothing was opened And no file or stream was created. No test names a device that exists, other than `NUL` and `CON`.
- AC-23 `target_without_identity_is_refused` [P] (FR-18): Given a file system that reports no file id, When restored to a file there, Then `Unsupported` is returned And nothing was created.
- AC-24 `source_image_in_repository_is_refused_on_windows` [R] (FR-19): Given an image that is a hard link to a file in `tmp/`, and one named through a second share of the same directory, When backed up, Then both are refused And both files still exist.
- AC-25 `restored_image_is_sparse_on_ntfs` [R] (FR-20): Given a 1 GiB image with 1 MiB of used data, When restored on NTFS, Then the target occupies at most 64 MiB.

### Non-Functional Requirements
- NFR-01: Every test that is limited to Unix today either runs on Windows, or is listed in the test plan with the reason why it cannot.
- NFR-02: The CI job of each system ends within 90 minutes. Tests with the tag [R] run in CI on every push to `main`.
- NFR-03: `unsafe` code is only in `skugga-os` and `skugga-windows`.
- NFR-04: Without a blocking program, FR-01 and FR-02 add no wait.

### Verification
| Requirement | Method |
|---|---|
| FR-01 to FR-09, FR-11 to FR-13, FR-16 to FR-20, FR-22 to FR-24 | Test: the AC naming that FR |
| FR-10, FR-14, FR-15 | Test in [VM+S] only; otherwise NOT VERIFIED |
| NFR-01, NFR-03 | Inspection by search |
| NFR-02 | CI log |
| NFR-04 | Test: AC-01 without the blocking process measures 0 repetitions |

Not verified here: power loss of a real NAS, and a server that ignores flushes.

### Required document changes
- **architecture.md** section 3: `sync_names` on Windows. Section 6: cancelling blocked calls; file identity on Windows. Section 7: retries, FR-04, and what was found out about flushes, renames and locks over SMB, with the tags [U] resolved. Section 9: restoring to a file on Windows; device and stream paths.
- **format.md** section 13: "Behaviour over SMB is not verified yet" is replaced by the findings. New: when locks are checked (FR-22, FR-23) and how (BR-03). Nothing is written to `locks/readers`, as before.
- **test-plan.md** section 1: runners as an additional tier, with the tags above; T3 is the local arm64 Linux VM and CI, T4 and T5 are on the rented host. Section 2: the harness controls the rented host, with the rules above; the prerequisites apply to it. Sections 5 and 6: "Linux host" means the rented host.
- **architecture.md** sections 1 and 14: the table of machines and the approvals name the rented host instead of the user's Linux host.
- **User documentation** (does not exist yet): the Samba and ZFS settings that ignore flushes (architecture section 7).

### Out of Scope
- An SMB client of its own - not planned; the system's client is enough.
- Waiting for a lock - part 2, with the scheduler.
- Continuing a run after the share came back - the next run reuses what was indexed.
- NFS and cloud folders such as OneDrive - not tested, and not refused.

### Risks
- That flushing a directory handle makes names durable on NTFS, and that SMB servers accept it, is **[U]**. AC-06 is the only criterion that shows an effect. The plan starts with a check on the runner.
- A loopback share can behave differently from a real network, for example when a session is closed. AC-16 and AC-20 need the VM.
- `flock` on macOS and Linux may not exclude `LockFileEx` on Samba **[U]**. If AC-13 fails, the lock protocol of format.md section 13 has to change, and the format is not frozen before AC-13 passes ([format-freeze](format-freeze.md) BR-03).
- A lock can still be lost between the check of FR-22 and the deletion. At most one file is concerned, and the rules of prune (kept copies, 72 h) allow its deletion anyway.
- Repeating a rename after error 5 delays the report of missing permissions by 10 s.

### Assumptions
- A-01: 10 s and 60 s are enough for a virus scanner on a 64 MiB pack. **[U]**
- A-02: The SMB protocol version is 3.0 or higher.
- A-03: The Mac reaches the Samba share of the rented host through an SSH tunnel for AC-13. **[U]** If that fails, another way has to be found, because the freeze needs AC-13 for macOS too.

### Open Questions
- [x] Q11 What happens on a share that offers no directory flush? The run goes on and warns once, for backup, forget and prune. - owner: user
- [x] Q13 Where do the Windows 11 VM and Samba run? On a rented x86_64 host with KVM that is deleted after the run, because the user's Linux machines are production systems. Linux-only tests run in a local arm64 VM on the Mac and in CI. The provider is chosen, and the cost approved, when the first [VM] criterion is due. This replaces the answer to Q4 of image-backup. - owner: user
- [x] Q17 Is there a test directory on the real TrueNAS for one final manual run? No; TrueNAS is reported as NOT VERIFIED. - owner: user
