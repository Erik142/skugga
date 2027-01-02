# skugga test plan (part 1)

See [project status](status.md) for what is built.

Status: approved. Rule for every milestone report: a check that did not run is listed as **NOT VERIFIED**, never as passed.

## 1. Where tests run

| Tier | Machine | Covers |
|---|---|---|
| T1 | Mac, `cargo test` | Format, repository, pipeline, GPT and NTFS parsing, raw-image backup and restore (M2), guard policy (M3), with fakes and image files. Every change |
| T2 | Mac, cargo-fuzz (nightly) | Parsers |
| T3 | Local arm64 Linux VM on the Mac (to be made) and CI (x86_64) | Portable core on Linux |
| CI | GitHub runners `windows-latest` (Windows Server) and `ubuntu-latest`, on every pull request and every push to `main` | Format, lint and tests on each system (on Windows the tests in 8 nextest shards; the tests with snapshots, binaries `vss_*`, in 5 jobs and those that restore to a disk, binaries `restore_disk_*`, in 7 jobs of their own); on Windows also loopback shares and VHDX files. The VSS spike ran on a runner |
| T4 | Windows 11 x86_64 VM under KVM on the rented host, over SSH | From M3, VSS, NTFS bitmap, disk ioctls, virtdisk, chkdsk, BitLocker; with Samba and a firewall on the host, SMB tests and fault injection |
| T5 | Second KVM VM on the rented host | Boots restored and cloned disks; WinPE |
| Fallback | QEMU x86_64 emulation on the Mac (UTM or CLI) | T5 boot check only. Works in principle: the installed QEMU 11.1.2 has x86_64 OVMF firmware, `ich9-ahci` and `nvme`. `swtpm` is not installed. Expect it to be very slow |

No Hyper-V and no Hyper-V PowerShell cmdlets. VHDX files are created and attached with the virtdisk API (`CreateVirtualDisk`, `AttachVirtualDisk`), or `diskpart` in setup scripts. The tool itself never runs on a bare-metal Windows desktop.

The milestone 3 specs tag each criterion with where it runs. One that did not run there is NOT VERIFIED.

| Tag | Where | State |
|---|---|---|
| [P] | Every system, with fakes or files | CI and Mac; the local Linux VM is not made |
| [R] | `windows-latest` runner: administrator, VHDX, loopback share | Runs in CI |
| [VM] | Windows 11 VM on the rented host | Host not rented |
| [VM+S] | The same VM, with Samba and a firewall on the host | Host not rented |

A loopback share (`\\localhost\...`) says nothing about a real network, a NAS or power loss.

## 2. VM harness

**On the runner.** The VHDX harness and the share helper (`crates/skugga-repo/tests/common`) refuse to run anywhere but on a GitHub-hosted runner.

- **Changes.** The harness creates, attaches and detaches images, and partitions, formats (NTFS), mounts and assigns or removes drive letters; for the backup tests it also adds several volumes (NTFS and FAT32), sets the dirty flag, dismounts, limits shadow storage and can delete a snapshot by its id. A change takes only objects made from an image that the same test attached, and right before it the write guard's `check` has to accept the disk. All programs that can change disks are started by one module (`programs.rs`). It also deletes snapshots, through a function of the VSS shim, because `vssadmin` refuses this type: one at a time, by the id it was created with, and only of a volume that the harness made. That function exists only with the feature `delete-snapshots` of `skugga-windows`, which its tests enable and a release build refuses. This rule (write-guard BR-06) holds for every setup script, also in a VM.
- **Ledger.** `%ProgramData%\skugga\test-vhdx\ledger.txt`, in folders and a file that only Administrators and SYSTEM can change. Images lie in the same folder, and each is recorded before it is attached; only tests of the guard leave the entry out. One harness at a time holds the ledger.
- **Marker.** The harness creates `%ProgramData%\skugga\NO-PHYSICAL-WRITES` on the runner.
- **Cleanup.** Images are detached, deleted and removed from the ledger when the test ends, also after a panic. The next start removes what a killed run left in the ledger. An unrecorded image of a killed run stays.

**Rented host.** The harness controls an x86_64 Linux machine with KVM, rented for a test run. No script for it exists yet.
- Renting it, with provider and cost, needs the user's approval each time.
- A script makes it, so that a run can be repeated; it is deleted after the run, once the logs are on the Mac.
- It holds test data only: no real backup, no credentials beyond those of the run.
- Samba, the VM and its remote access are reachable through SSH only, never from the internet.

- **Base image**: Windows 11 x86_64, OVMF, swtpm, e1000e network, system disk on emulated AHCI or NVMe. No virtio drivers, so the restored system needs no special drivers. An edition with BitLocker (Pro or Enterprise) is needed for the BitLocker tests.
- **Clean start**: each run uses a throwaway qcow2 overlay on the read-only base image.
- **Control**: the Mac connects over SSH to the rented host and through it to the VM. Sources are copied in and built there; test output is copied back.
- **Safety**: the image contains the guard's development marker. Tests write only to VHDX files in one directory, recorded in the guard's ledger.
- **Prerequisites of the rented host** (none rented yet): x86_64 CPU with `/dev/kvm`, 16 GB RAM or more, about 200 GB free disk, QEMU, OVMF, swtpm, Samba. Nothing is installed without the user's approval.

## 3. Test levels

| Level | Method |
|---|---|
| Unit | Tables for each layout: exact bytes, each limit at, below and above its boundary |
| Golden | Small repositories committed to the tree. The bytes are the contract |
| Property (proptest) | `parse(encode(x)) == x`; a single-byte change never yields wrong data; random source and bitmap -> backup -> restore gives equal used units; result is independent of thread count; random crash points keep earlier backups intact |
| Fuzz | Section 4 |
| Fault injection | Section 5 |
| Integration | Raw disk image files (M2, T1 and T3); real NTFS volumes on VHDX (M3 onwards, T4) |
| Boot | Section 6 |

**Comparing disks.** Compare used units, not whole disks: free space is deliberately not preserved. The comparison tool reads the source snapshot and restored target independently of the restore code. It also checks GPT content and a file-level hash list, and from M3 `chkdsk` (read-only) exit code 0. In M2 the source is the raw image file.

## 4. Fuzz targets

| Target | Input |
|---|---|
| `fuzz_config`, `fuzz_index`, `fuzz_manifest`, `fuzz_tombstone` | Raw file bytes; a second mode fixes the trailer hash so the fuzzer gets past the checksum. `fuzz_manifest` has a mode that also corrects the GPT CRCs in the raw extents |
| `fuzz_pack` | Footer, directory and record walk |
| `fuzz_region_map` | Map blob plus stream parameters |
| `fuzz_blob_decode` | Zstd bytes with arbitrary declared lengths |
| `fuzz_gpt` (M2) | Sector 0 onwards; a second mode corrects the GPT CRCs |
| `fuzz_ntfs_boot` (M2) | Boot sector; a second mode adds the NTFS name and signature |
| `fuzz_ntfs_bitmap` (M2) | Boot sector, `$MFT`, `$LogFile`, `$Volume` and `$Bitmap` records, restart pages and bitmap data; a second mode corrects the fixups |

Pass: no panic, no sanitizer report, no allocation above the format limits, and accepted input re-encodes to identical bytes (files without unknown sections). Run each target for 30 minutes before a milestone closes. Every crash becomes a regression test. If fuzzing cannot run, proptest mutation tests run instead and fuzzing is reported as NOT VERIFIED.

## 5. Fault injection

| Fault | Mechanism | Tier | Expected |
|---|---|---|---|
| Crash at any step | `FaultStorage` stops all operations after step *n*; the test repeats for **every** *n* | T1 | Earlier backups restore exactly; no partial backup listed |
| Lost unflushed data | `FaultStorage` drops or truncates writes not followed by a flush | T1 | Same |
| Killed process | Test starts a child process and kills it at random points (SIGKILL; `TerminateProcess` on Windows) | T1, CI, T4 | Same; the next run gets the lock |
| Full target | `FaultStorage` returns "no space" at byte *n*; a small VHDX in T4; a quota on the Samba share of the rented host | T1, T4 | `StorageFull`; earlier backups intact |
| Lost share | Remove a loopback share (CI); stop smbd or drop packets with a firewall rule (T4) | CI, T4 | Error, no manifest; the next run succeeds |
| Lost lock | Close the lock's open file on the server (`net file /close` on a loopback share; SMB session on Samba), then let the writer reach its commit, a deletion or a restore | CI, T4 | Commit and deletion refused; a restore that already changed its target goes on |
| Corrupted chunk | Flip bytes in a pack, index or manifest | T1 | `Corrupt` naming the object; other backups still readable |
| Interrupted restore or clone | Kill during writing | T1 (restore to image, M2), T4 | Target has no valid GPT; rerun succeeds |
| Power loss of the VM host or NAS | Kill the QEMU process while it writes to its virtual disk | T5 | Earlier backups intact |
| Real NAS power loss | Not simulated | none | **NOT VERIFIED** |

Samba on the rented host stands in for TrueNAS. A final manual run against a real NAS needs a dedicated test directory.

## 6. Boot test (KVM, OVMF)

1. In the Windows VM: back up the VM's own running system disk to a share on the rented host.
2. In the VM: restore to a new VHDX. The target is set offline before its GPT is written and is **never brought online on the source system**, because Windows may change a duplicate disk's identity and break booting.
3. Detach it, copy it to the rented host, convert to qcow2 with `qemu-img` (reads VHDX).
4. Boot it in a second VM with **fresh OVMF variables**, a new swtpm and an isolated network. This proves the disk boots through the EFI partition alone, without saved firmware entries.
5. Pass, within 15 minutes: a startup task in the image writes a marker to the serial port, SSH answers, the marker-file hash list matches, and `chkdsk C: /scan` reports no problems.

| Variant | Purpose |
|---|---|
| Same controller type as the source (AHCI and NVMe each) | Required |
| Different controller type | Informational; may fail without driver changes |
| Secure Boot firmware | Required once. The Mac has a Secure Boot OVMF build; the rented host is not checked |
| BitLocker-enabled source | Required: restored disk boots unencrypted and the warning was shown |
| Larger target disk | Required |

## 7. Per milestone

| Milestone | Tests | Tiers | Exit criteria |
|---|---|---|---|
| 1 Repository | [repository-core.md](https://github.com/Erik142/skugga/blob/main/reqs/repository-core.md) | T1, T2 | All acceptance tests pass on the Mac; fuzz run clean |
| 2 Portable engine | Early throwaway VSS and bitmap-on-snapshot spike; GPT and NTFS parser tests and fuzzing; image round trips with 512 B, 4 KiB and 64 KiB clusters, fragmented, nearly full and compressed-file volumes; second run with no changes stores zero data chunks; *k* changed chunks store at most *k*; verify; prune crash at every step; prune stops if a manifest is unreadable; raw-image writer refuses device nodes and other non-regular files; chunk-size measurement | T1, T2, T3 (T4 for the spike only) | Used units equal; fuzz run clean; spike findings checked against the trait design |
| 3 Windows backend | Guard refusal table; NTFS data volume on VHDX: back up, restore, incremental; writes during backup; BitLocker assumptions; SMB faults, durability and lock behaviour on Windows | T1, T3, T4 | Used units equal, chkdsk clean, guard refuses the VM's own disk; format frozen; golden repository committed |
| 4 System disk | GPT unit tests, relocation to larger disk, refusals; section 6 | T1, T4, T5 | Required boot variants pass |
| 5 Clone | Round trip; second clone writes only differing chunks (counted); target altered between runs is repaired; interruption; boot | T1, T4, T5 | Clone boots; write count as expected |
| 6 WinPE | Boot the ISO in a VM with a blank second disk, restore from share and from local disk, boot the result; wrong serial typed; missing network; medium built from the VM's WinRE, and with WinRE disabled. Not provable in a VM: Wi-Fi, 802.1X, captive portals, copied drivers on real hardware | T5 | End-to-end recovery without Windows |

The rule "a second run with no changes stores zero data chunks" holds for images only. On Windows, taking the snapshot itself changes the volume, so vss-backup AC-09 applies instead: at most as many new blobs as chunks differ between the two snapshots or have shadow storage files that were read differently. AC-10 measures and prints these numbers for a volume that no test writes to.

NTFS test images for M2 are committed under `crates/skugga-engine/tests/data/ntfs`, each with its `$Bitmap` and a record of cluster size, cluster count and serial number. `tools/make-ntfs-fixtures.sh` made them with ntfs-3g in a throwaway Debian container; the tests need neither. Volumes formatted by Windows follow in M3.

## 8. What this plan cannot prove

- Behaviour on real hardware: 4Kn disks, failing sectors, vendor storage drivers, real TPM and OEM firmware.
- Durability across a real NAS or drive power loss.
- Performance figures: emulated disks are not representative. Measurements compare designs, nothing more.

These need a sacrificial PC and disk, and remain NOT VERIFIED until the user offers one.

## 9. Tests that do not run on Windows

CI has no macOS runner: the tests marked macOS run only on the development Mac.

Engine and CLI, 11 tests:

| Test | Runs on | Reason |
|---|---|---|
| `restored_file_is_private` | Unix | Unix modes |
| `path_to_an_open_file_is_refused` | Unix | `/dev/fd` |
| `new_target_needs_a_directory_that_can_be_flushed` | Unix | Uses a mode that denies reading the directory |
| `restored_file_has_no_inherited_access_control_entry` | macOS | macOS access control lists |
| `refuses_repository_path_through_the_data_volume` | macOS | macOS data volume |
| `cli_refuses_an_image_in_the_repository_under_another_path` | macOS | macOS data volume |
| `restored_image_is_sparse` | Unix | Windows has `restored_image_is_sparse_on_ntfs` |
| `cli_refuses_an_open_image_from_the_repository` | Unix | `/dev/stdin` |
| `late_failure_does_not_hide_damage` | Unix | Modes make `tombstones/` refuse new files; Windows would need an ACL change |
| `late_failure_of_prune_says_what_was_deleted` | Unix | The same |
| `fifo_that_appeared_is_refused_without_waiting` | Unix | FIFO |

Repository and OS calls, 13 tests:

| Test | Runs on | Reason |
|---|---|---|
| `vanished_repository_is_not_listed_as_empty`, `vanished_repository_is_not_searched_as_empty` (`list_vanished.rs`) | Unix | Windows refuses to rename a directory with open files; `lost_share.rs` covers listing there |
| `vanished_storage_is_not_reported_as_missing`, `empty_directory_in_place_of_the_repository_is_a_storage_failure`, `repository_that_vanishes_while_a_session_starts_is_noticed`, `commit_is_refused_after_the_repository_vanished`, `repository_that_was_replaced_after_the_mark_is_left_alone`, `packs_of_a_lost_share_do_not_count_as_deleted` | Unix | Windows refuses to rename a directory with open files |
| `only_the_owner_has_access_by_default`, `the_umask_decides_if_requested` | Unix | Unix modes |
| `inherited_access_control_entries_are_removed`, `an_inherited_entry_is_removed`, `only_an_unsupported_full_flush_falls_back` | macOS | macOS calls |

Some tests that run on Windows leave out cases there: special files (FIFO, socket, `/dev`), `name/..` paths, permission-denied cases, and control characters in file names.

**Limits of the runner.** Deny ACLs do not bind the runner's account for listing, creating and deleting. Tests of denied rights therefore hold files open with restricted share modes, and `stays_readable_when_write_access_is_removed` shows only that nothing needs to open a file for writing.

## 10. Milestone 3 part 1: criteria not verified

Criteria of [windows-storage.md](https://github.com/Erik142/skugga/blob/main/reqs/windows-storage.md) that have not run as written. AC-17 and the mount-point case of AC-09 ran on a runner (run 52970973444) and are no longer pending.

| Criterion | Environment | State |
|---|---|---|
| AC-06 `power_cut_keeps_earlier_backups` | [VM] | PENDING, NOT VERIFIED |
| AC-12 `closed_session_prevents_commit` | [VM+S] | PENDING. On loopback the lock stays with the client's handle, so the second writer cannot take it first; the test runs the rest: the first commit fails |
| AC-13 `locks_exclude_other_systems` (the format freeze needs it) | [VM+S] | PENDING, NOT VERIFIED |
| AC-16 `interrupted_network_creates_no_partial_backup` | [VM+S] | PENDING, NOT VERIFIED |
| AC-18 `full_quota_is_reported` | [VM+S] | PENDING, NOT VERIFIED |
| AC-19 `cancel_interrupts_a_blocked_call` | [VM+S] | PENDING, NOT BUILT (FR-14) |
| AC-20 `tombstone_age_uses_the_server_clock` | [VM+S] | PENDING, NOT VERIFIED; the code exists |
| AC-28 `restore_goes_on_after_a_lost_lock` | [VM+S] | PENDING as written, for the reason of AC-12; the test runs the rest: the restore goes on and the image is right |
| AC-29 `interrupted_lock_is_never_held_twice` | [VM+S] | PENDING, NOT VERIFIED |

## 11. Milestone 3 part 2: write guard, not verified

The [R] criteria of [write-guard.md](https://github.com/Erik142/skugga/blob/main/reqs/write-guard.md) passed on a Windows Server runner (run 53008800097).

| Item | State |
|---|---|
| Every [R] criterion on Windows 11 [VM] | PENDING, NOT VERIFIED (no rented host) |
| Marker and BR-06 setup scripts in a development VM | PENDING; no script exists |
| Refusal without administrator rights | NOT VERIFIED (fake only; the runner is administrator) |
| Real Storage Spaces and dynamic disks | NOT VERIFIED |
| DFS and other routes that lead back to this computer | NOT VERIFIED; another share name is not recognised |
| Disk swapped between the last check and the write | Before the first write: refused by the identity check (write-guard AC-11). Between two writes: disk-restore AC-13 passed (run 53199338472), no write reached the other disk |
| Exit code 1 of `GuardRefused` | Mapping tested [P]; NOT VERIFIED with a refusal by a real guard through the CLI |

Known gaps, found in review and not fixed (low):

- A share of this computer under the same name whose repository has another id than the open one counts as elsewhere (`find_here` in `repository.rs`).
- The source search does not report `fs::write(` or `File::create` in files that are listed as not writing.
- The source search does not know `New-Volume`, `Reset-PhysicalDisk`, the `*-StoragePool` and `*-VirtualDisk` cmdlets, the CIM method `Format`, a plain `format D:`, `NtDeviceIoControlFile`, `NtFsControlFile`, `NtWriteFile`, `SetVolumeMountPoint` or `\\?\STORAGE#`.
- Each lookup of a share leaks the answer of `NetShareGetInfo`: freeing it needs a `windows-sys` feature that is not approved.

## 12. Milestone 3 part 3: VSS backup, not verified

Criteria of [vss-backup.md](https://github.com/Erik142/skugga/blob/main/reqs/vss-backup.md). Everything with the tag [R] ran on a Windows Server runner only, on VHDX files.

### Content checks and shadow storage

AC-01, AC-03, AC-04, AC-09, AC-10 and a test that repeated backups failed now and then on clusters of VSS's shadow storage files, for which a snapshot can return something else at each read. Decided: the checks skip the content of these clusters, and only these, if Windows names such a file as their owner. Each test prints how many it skipped. AC-09 and AC-10 count chunks with such clusters as differing. For AC-03, run 53131299255 showed that each second block with a number is in such a file. Since the change these tests passed in the four runs 53131299255 to 53136098668.

### Not verified

| Item | Environment | State |
|---|---|---|
| AC-06 `fast_startup_is_recognised` | [VM] | PENDING, NOT VERIFIED (no rented host) |
| AC-22 `needs_administrator_rights` | [VM] | PENDING, NOT VERIFIED (a [P] test of the error mapping only) |
| AC-26 `unlocked_bitlocker_volume_is_stored_decrypted` | [VM] | PENDING, NOT VERIFIED (FR-19 not shown on a real volume) |
| AC-27 `locked_or_converting_volume_is_refused` | [VM] | PENDING, NOT VERIFIED (FR-20 not shown on a real volume) |
| NFR-02: every [R] criterion once in the VM (needed for the format freeze) | [VM] | PENDING, NOT VERIFIED |
| Windows 11 | [VM] | NOT VERIFIED (shadow storage defaults and writers can differ) |
| Real disks, vendor storage drivers, databases during a snapshot | - | NOT VERIFIED |
| The volume that Windows itself runs from | - | NOT VERIFIED |
| Restore points and Previous Versions work after a restore (the stored shadow storage files may not be usable) | [VM] | NOT VERIFIED |
| A repository on Storage Spaces is refused | - | NOT VERIFIED on a real pool (fake only) |
| 30-minute run of `fuzz_manifest` with failed writers | T2 | PENDING; it ran for 10 minutes |

Known gaps, found in review and not fixed (low):

- A repository path that leads back to this computer through a share name that this computer does not have, for example a DFS path, is accepted as another computer. A repository on a volume that is stored is then not refused.
- The place of the repository is checked before the run only.
- The questions about BitLocker have no time limit over all of them.
- COM in `skugga` accepts calls of any local caller, because VSS writers call back into the process.

The security review ran no secret scanner and no check of the dependencies for known vulnerabilities.


## 13. Milestone 3 part 4: disk restore, not verified

Criteria of [disk-restore.md](https://github.com/Erik142/skugga/blob/main/reqs/disk-restore.md). Everything with the tag [R] ran on a Windows Server runner only, on VHDX files; the last run of all of them is 53239191828, which includes the links to a target disk (`restore_disk_linked`).

### How two kinds of check compare

- AC-01 leaves the content of VSS's shadow storage clusters out of the comparison with the snapshot, and only of these, as in section 12. The criterion itself does not name this exception.
- AC-06 and AC-19 compare the whole disk with a FAT32 volume on it, not NTFS, because NTFS writes to its log on every mount.

### Not verified

| Item | Environment | State |
|---|---|---|
| AC-04 `windows_11_accepts_the_restored_volume` | [VM] | PENDING, NOT VERIFIED (no VM run) |
| AC-05 `restored_bitlocker_volume_is_readable` | [VM] | PENDING, NOT VERIFIED (the text of the statement is tested [P] only) |
| A restored system boots | - | NOT VERIFIED |
| Real disks | - | NOT VERIFIED (the guard refuses them) |
| Power loss while writing | - | NOT VERIFIED |
| Windows 11 | [VM] | NOT VERIFIED |
| BitLocker | [VM] | NOT VERIFIED on a real volume |
| Restore points and Previous Versions on a restored volume | [VM] | NOT VERIFIED |
| A pack that Windows reaches on the target in a way that neither the guard nor the check for links sees, such as a share name that this computer does not have: the second look for the packs is no protection, because Windows can still answer for files of a disk that was just taken offline (run 53218933986) | - | NOT VERIFIED |
| The check of every pack for a link, which asks the storage once for each, on a large repository on a slow NAS: how long it takes | - | NOT VERIFIED |
| The extra folder listings for the links, on a slow NAS, within the 5 s limit of the guard | - | NOT VERIFIED |
| Data of an open file that Windows had not written yet does not land on the restored disk after it was taken offline (`restore_disk_cached`) | [R] | Passed in run 53239191828: none of 32768 sectors that were only in memory reached the restored disk. Memory-mapped files are not covered |
