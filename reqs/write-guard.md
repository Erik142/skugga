## Feature: Refuse every disk that may not be written
status:            ready
priority:          must
version:           1.0

### Problem Statement
Milestone 3 adds the first code that writes to disks. One wrong disk number would destroy a developer's PC, a test machine or a user's data, and no test can undo that. Whether a disk may be written must therefore be decided in one place, from facts that the operating system reports about the open disk, and any doubt must mean no. During development, only virtual disks that a test created itself may be written.

Milestone 3, part 2 of 5. Used by [disk-restore](disk-restore.md). The test environments [P], [R] and [VM] are defined in [windows-storage](windows-storage.md).

Constraints: [architecture section 9](../docs/architecture.md). No test, tool or program of this project writes to a physical disk. Virtual disks are made with the Windows virtual disk API or `diskpart`, not with Hyper-V. The search for writes covers code; the harness is the only other code that changes disks, under BR-06.

Terms: *guard* = the only code that decides whether a disk may be written. *Authorised disk* = a writable disk handle that the guard returned. *Ledger* = the list of the VHDX files that the test harness created on this machine. *Backing file* = the VHDX file behind a virtual disk. *Marker* = the file `%ProgramData%\skugga\NO-PHYSICAL-WRITES`. *Identity* = bus type, size, sector size, serial number, disk GUID and backing file of a disk.

### Actors
| Actor | Human/System | Description |
|---|---|---|
| Engine | System | Asks for an authorised disk before a restore |
| Test harness | System | Creates VHDX files and writes the ledger |
| Developer | Human | Can mistype a disk number |
| Windows | System | Reports the identity; can answer with errors or incomplete data |

### Functional Requirements
- FR-01 [Must]: The guard shall authorise a disk only if all conditions of BR-01 hold.
- FR-02 [Must]: If a query about the disk fails, or two answers disagree as BR-09 defines, then the guard shall refuse the disk.
- FR-03 [Must]: The guard shall refuse a disk that BR-02 protects, in every build.
- FR-04 [Must]: When it refuses a disk, the guard shall return `GuardRefused` with the disk number and the first condition that failed.
- FR-05 [Must]: The `skugga` program shall offer no way to write to a disk or volume other than through an authorised disk.
- FR-06 [Must]: The guard shall examine the same open handle that is written afterwards.
- FR-07 [Must]: Before a disk is authorised, the system shall not write to it, lock it, take it offline or change its attributes.
- FR-08 [Must]: If the identity of an authorised disk differs from the one that was authorised, right before it is taken offline or right before the first write, then the system shall refuse it without writing.
- FR-09 [Must]: The guard shall decide by a function without input or output of its own, so that every rule is tested on every system.
- FR-10 [Must]: The rules for physical disks (BR-03) shall be implemented in that function and tested, while no program built in milestone 3 can write to a physical disk. (Q12)
- FR-11 [Must]: The test harness shall create VHDX files only in its own directory and record each one in the ledger before attaching it. Only a test of the guard itself may leave the entry out; cleanup covers that file too.
- FR-12 [Must]: When a test ends, also by a failure, the harness shall detach and delete its VHDX files and remove them from the ledger.
- FR-13 [Must]: CI shall fail if the source search of BR-07 finds a violation.
- FR-14 [Won't, milestone 3]: Writing to physical disks, and the typed confirmation of the serial number.
- FR-15 [Must]: The harness shall partition, format, flag, encrypt or otherwise change a disk or volume only under the conditions of BR-06, also when another program does it on its behalf.

### Business Rules
- BR-01: A disk may be written only if **all** of this holds:
  1. Its bus type is "file-backed virtual".
  2. Windows names exactly one backing file for it, and that file has no parent (no differencing disk).
  3. The ledger has an entry with the path **and** the file identity of the backing file. The path alone is not enough, because a file can be replaced.
  4. BR-02 does not protect it.
- BR-02: Protected is a disk that holds one of the following. If it cannot be found out where one of them is, every disk is protected.
  - The volume with the running Windows, its boot or EFI partition, or a page file.
  - The repository, by BR-08.
  - A disk that the same operation reads as its source. That concerns the clone (M5). A restore reads only the repository, so it has no other source: the disk that a backup was made of is an allowed target, and [disk-restore](disk-restore.md) FR-16 names it as such.
- BR-03: A physical disk may be written only if all of this holds: the program was built for it; the marker is absent; BR-02 does not protect the disk; the user typed its serial number, or size and model if it has none; the identity still equals the one that the user confirmed.
- BR-04: The ledger is a regular file in a fixed place that only administrators can write to. A missing, damaged or linked ledger counts as empty.
- BR-05: There is no option, environment variable or setting that weakens a rule.
- BR-06: Before **each** change, the harness checks with the function of the guard that BR-01 holds for the disk. The disk comes from the VHDX that the same test attached, as an object, never as a number or letter written in a test. A volume is named by its volume GUID path; where a criterion needs a drive letter, the harness assigns it and checks right before each use that it leads to that volume. One module starts all programs that can change disks (`diskpart`, `format.com`, `fsutil`, `vssadmin`, `manage-bde`, `chkdsk`, `mountvol`, `powershell` and `pwsh`). It takes only such objects, apart from fixed queries that change nothing, such as `vssadmin list shadows`. Snapshots are deleted only by the id of one that the test created.
- BR-07: The source search reads all files in git except `*.md`. It has a list of allowed files, each with one purpose: *guard*, *read*, *harness* or *refusal test*. It reports:
  - outside the list: the names `CreateFile`, `CreateFile2`, `NtCreateFile`, `DeviceIoControl`, `CreateVirtualDisk` and `AttachVirtualDisk`, and text with `\\.\`, `\\?\Volume`, `GLOBALROOT` or `PhysicalDrive`;
  - in a file with the purpose *read* or *refusal test*: a request for write access (`GENERIC_WRITE`, `GENERIC_ALL`, `FILE_WRITE_DATA`, `write(true)`, `append(true)`);
  - outside *harness*: the name of a program of BR-06 as text, or `Command::new("format")`;
  - more than one file with the purpose *guard*.

  Device paths that a user types are not found by a search; [windows-storage](windows-storage.md) FR-17 refuses them.
- BR-08: The repository lies on every disk that is found this way, starting from its path with all links, mount points and mapped drives resolved:
  - a local path: all disks that hold a part of its volume;
  - such a disk is itself a VHDX: also the disks that hold its backing file, repeated until a disk is no VHDX;
  - a UNC path, whatever server it names: if this computer has a share of the same name (administrative ones such as `E$` included), and the same path below the shared folder holds a repository with the same repository id, then that folder counts as the place of the repository. If the folder cannot be examined, it counts too.
- BR-09: Two answers disagree if: the bus type is "file-backed virtual" and there is no backing file, or the reverse; two queries give different sizes or sector sizes; or the open handle reports another disk number than the one requested.

### Inputs
| Name | Type | Required | Constraints |
|---|---|---|---|
| Disk number | integer | yes | An existing disk |
| Repository, and source of a clone | path, disks | yes | For BR-02 |
| Ledger | file | no | BR-04 |

### Outputs
| Name | Type | Constraints |
|---|---|---|
| Authorised disk | handle | Created only by the guard |
| `GuardRefused{reason}` | error | Exit code 1 |

### Error Cases
| Condition | Expected behaviour |
|---|---|
| Disk does not exist | `InvalidArgument` |
| No administrator rights | `Target` saying that they are needed; nothing changed |
| Any condition of BR-01 not met | `GuardRefused` naming it |
| Query fails, times out, or answers disagree (BR-09) | `GuardRefused` naming the query |
| Ledger missing, damaged or a link | `GuardRefused`: not in the ledger |
| Disk detached or replaced after it was authorised | `GuardRefused`; nothing written |

### Acceptance Criteria
One criterion = one test.

- AC-01 `each_condition_alone_refuses` [P] (FR-01, FR-04, FR-09): Given an identity that meets BR-01, and variants that each break one condition, When decided, Then only the first is authorised And each refusal names its condition.
- AC-02 `unknown_answers_refuse` [P] (FR-02): Given an identity in which each answer in turn is missing or failed, and one for each case of BR-09, When decided, Then every one is refused.
- AC-03 `protected_disks_are_refused` [P] (FR-03): Given a ledger disk that also holds the running Windows, an EFI partition in use, a page file, the repository or the source of a clone, and one for each of them where its place is unknown, When decided, Then each is refused.
- AC-04 `physical_disk_rules` [P] (FR-10): Given a physical disk that meets BR-03, and variants that each break one item, When decided for a program that was built for physical disks, Then only the first is authorised.
- AC-05 `this_program_cannot_write_physical_disks` [P] (FR-10): Given the physical disk of AC-04 that meets BR-03, When decided by the program as it is built here, Then it is refused.
- AC-06 `refuses_every_disk_of_the_machine` [R] (FR-01, FR-07): Given all disks that the test machine had before the test, When each is requested, Then each returns `GuardRefused` And its attributes and first and last MiB are unchanged.
- AC-07 `refuses_vhdx_that_is_not_in_the_ledger` [R] (FR-01): Given an attached VHDX without a ledger entry, When requested, Then `GuardRefused` is returned And its content is unchanged.
- AC-08 `writes_to_a_ledger_vhdx` [R] (FR-01, FR-06): Given a VHDX of the harness, When it is authorised and one sector is written, Then that sector reads back And all others are unchanged.
- AC-09 `refuses_replaced_backing_file` [R] (FR-01): Given a VHDX that was detached, deleted and made again under the same path without the harness, When requested, Then `GuardRefused` is returned.
- AC-10 `refuses_differencing_disk` [R] (FR-01): Given a differencing VHDX whose parent is in the ledger, When requested, Then `GuardRefused` is returned.
- AC-11 `changed_identity_stops_before_the_first_write` [P] (FR-08): Given a disk whose size, serial number or backing file changes after it was authorised, once before it is taken offline and once after, When a restore starts, Then `GuardRefused` is returned And the recorded number of writes is 0.
- AC-12 `ledger_must_be_a_real_file` [R] (FR-02): Given a missing ledger, a damaged one and a link to a valid one, When a VHDX of the harness is requested, Then each time `GuardRefused` is returned.
- AC-13 `harness_cleans_up_after_a_failure` [R] (FR-11, FR-12): Given a test that panics while its VHDX is attached, When it has ended, Then no disk of the harness is attached, its file is gone And the ledger has no entry for it.
- AC-14 `source_search_finds_violations` [P] (FR-05, FR-13): Given the source tree, When searched by BR-07, Then nothing is reported And in a sample tree with one violation of each kind, each one is reported with file and line.
- AC-15 `repository_on_the_target_is_refused` [R] (FR-03): Given a ledger VHDX with a repository, named by drive letter, volume GUID path, a mount point on another volume, a junction, a mapped drive, a loopback share and the administrative share of its volume, and a repository in a second VHDX whose file lies on the first, When the first disk is requested, Then each time `GuardRefused` names the repository And the content is unchanged.
- AC-16 `repository_elsewhere_does_not_protect_the_target` [R] (FR-03): Given a repository on another ledger VHDX, once by its path and once through a loopback share, and a share of the same name on the target with another repository, When the target is requested, Then it is authorised.
- AC-17 `system_places_equal_those_of_windows` [R] (FR-03): Given the running system, When the facts for BR-02 are collected, Then the disks of Windows, of the EFI partition and of each page file equal those that PowerShell reports, read by the test.
- AC-18 `harness_changes_only_its_own_disks` [R] (FR-15): Given an attached VHDX without a ledger entry, a harness disk that was detached, and a drive letter that was moved to another volume, When the harness is asked for each kind of change, Then each is refused And no program was started.

### Non-Functional Requirements
- NFR-01: The deciding function has a test for each row of BR-01, BR-02 and BR-03, on macOS, Linux and Windows.
- NFR-02: A decision takes at most 5 s on the runner. A query that takes longer counts as failed.

### Verification
| Requirement | Method |
|---|---|
| FR-01 to FR-04, FR-07 to FR-13, FR-15 | Test: the AC naming that FR |
| FR-05, FR-06 | AC-14, AC-08 and inspection: private constructor, one handle |
| NFR-01 | Inspection |
| NFR-02 | Test: AC-06 measures it |

A security review of the guard module and of the harness module is required before [disk-restore](disk-restore.md) starts to use them.

### Required document changes
- **architecture.md** section 9: the protection of source and repository applies to every build, not only to the one for physical disks. The ledger holds file identities. Differencing disks are refused. The build feature `physical-writes` moves to M6 (Q12).
- **test-plan.md** section 2: ledger, place and cleanup of the harness. Runners get the marker too. BR-06 applies to all setup scripts.
- **Contract change** to [image-restore](image-restore.md) NFR-02 ("exactly one module opens a file for writing outside the repository; no crate source names a disk or volume device path"): the second half is replaced by BR-07. The first half stays for files; disks are written only through the guard.

### Out of Scope
- Writing to physical disks - M6, where the restore medium needs it, with its own approval.
- Writing to a single volume or partition - not planned for part 1.
- Protection against an administrator who edits the ledger on purpose - the guard prevents mistakes, not intent.

### Risks
- Windows may report another bus type or no backing file for a VHDX on Windows 11 than on Windows Server **[U]**. That can only make the guard refuse too much.
- A share that leads back to this computer under another share name, for example through a DFS namespace, is not recognised by BR-08.
- Between AC-11's check and the write, a disk could still be swapped. The open handle keeps leading to the disk that was examined, so a swap makes the write fail and not hit another disk. **[U]**, checked by detaching a VHDX in [disk-restore](disk-restore.md) AC-13.

### Assumptions
- A-01: The disks of a runner and of the VM count as physical disks, although they are virtual, and are refused.

### Open Questions
- [x] Q12 Is the build feature `physical-writes` left out of M3, so that no M3 program can write to a physical disk? Yes; M3 has only the tested rules, and the feature comes with M6. - owner: user
