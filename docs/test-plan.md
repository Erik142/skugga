# imgtool test plan (part 1)

Status: approved. Rule for every milestone report: a check that did not run is listed as **NOT VERIFIED**, never as passed.

## 1. Where tests run

| Tier | Machine | Covers |
|---|---|---|
| T1 | Mac, `cargo test` | Format, repository, pipeline, GPT and NTFS parsing, raw-image backup and restore (M2), guard policy (M3), with fakes and image files. Every change |
| T2 | Mac or Linux host, cargo-fuzz (nightly) | Parsers |
| T3 | Linux host | Portable core on Linux (M2); Samba share tests and SMB fault injection (M3) |
| T4 | Windows 11 x86_64 VM under KVM, over SSH | VSS spike (M2); from M3, VSS, NTFS bitmap, disk ioctls, virtdisk, chkdsk, BitLocker |
| T5 | Second KVM VM on the Linux host | Boots restored and cloned disks; WinPE |
| Fallback | QEMU x86_64 emulation on the Mac (UTM or CLI) | T5 boot check only. Works in principle: the installed QEMU 11.1.2 has x86_64 OVMF firmware, `ich9-ahci` and `nvme`. `swtpm` is not installed. Expect it to be very slow |

No Hyper-V and no Hyper-V PowerShell cmdlets. VHDX files are created and attached with the virtdisk API (`CreateVirtualDisk`, `AttachVirtualDisk`), or `diskpart` in setup scripts. The tool itself never runs on the user's bare-metal Windows desktop.

## 2. VM harness

- **Base image**: Windows 11 x86_64, OVMF, swtpm, e1000e network, system disk on emulated AHCI or NVMe. No virtio drivers, so the restored system needs no special drivers. An edition with BitLocker (Pro or Enterprise) is needed for the BitLocker tests.
- **Clean start**: each run uses a throwaway qcow2 overlay on the read-only base image.
- **Control**: the Mac connects over SSH to the Linux host and through it to the VM. Sources are copied in and built there; test output is copied back.
- **Safety**: the image contains the guard's development marker. Tests write only to VHDX files in one directory, recorded in the guard's ledger.
- **Prerequisites to confirm** (host not inspected yet): x86_64 CPU with `/dev/kvm`, 16 GB RAM or more, about 200 GB free disk, QEMU, OVMF, swtpm, Samba. Nothing is installed without the user's approval.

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
| Killed process | Test starts a child process and kills it at random points (SIGKILL; `TerminateProcess` in T4) | T1, T4 | Same; the next run gets the lock |
| Full target | `FaultStorage` returns "no space" at byte *n*; a small VHDX in T4; a quota on the share in T3 | T1, T3, T4 | `StorageFull`; earlier backups intact |
| Lost share | Stop smbd or drop packets with a firewall rule during a run | T3 + T4 | Error, no manifest; the next run succeeds |
| Lost lock | Close the lock's SMB session on the server, then let the writer reach its commit | T3 + T4 | Commit refused |
| Corrupted chunk | Flip bytes in a pack, index or manifest | T1 | `Corrupt` naming the object; other backups still readable |
| Interrupted restore or clone | Kill during writing | T1 (restore to image, M2), T4 | Target has no valid GPT; rerun succeeds |
| Power loss of the VM host or NAS | Kill the QEMU process while it writes to its virtual disk | T5 | Earlier backups intact |
| Real NAS power loss | Not simulated | none | **NOT VERIFIED** |

Samba on the Linux host stands in for TrueNAS. A final manual run against the real TrueNAS share needs a dedicated test directory from the user.

## 6. Boot test (KVM, OVMF)

1. In the Windows VM: back up the VM's own running system disk to a share on the Linux host.
2. In the VM: restore to a new VHDX. The target is set offline before its GPT is written and is **never brought online on the source system**, because Windows may change a duplicate disk's identity and break booting.
3. Detach it, copy it to the Linux host, convert to qcow2 with `qemu-img` (reads VHDX).
4. Boot it in a second VM with **fresh OVMF variables**, a new swtpm and an isolated network. This proves the disk boots through the EFI partition alone, without saved firmware entries.
5. Pass, within 15 minutes: a startup task in the image writes a marker to the serial port, SSH answers, the marker-file hash list matches, and `chkdsk C: /scan` reports no problems.

| Variant | Purpose |
|---|---|
| Same controller type as the source (AHCI and NVMe each) | Required |
| Different controller type | Informational; may fail without driver changes |
| Secure Boot firmware | Required once. The Mac has a Secure Boot OVMF build; the Linux host is not checked |
| BitLocker-enabled source | Required: restored disk boots unencrypted and the warning was shown |
| Larger target disk | Required |

## 7. Per milestone

| Milestone | Tests | Tiers | Exit criteria |
|---|---|---|---|
| 1 Repository | [repository-core.md](../reqs/repository-core.md) | T1, T2 | All acceptance tests pass on the Mac; fuzz run clean |
| 2 Portable engine | Early throwaway VSS and bitmap-on-snapshot spike; GPT and NTFS parser tests and fuzzing; image round trips with 512 B, 4 KiB and 64 KiB clusters, fragmented, nearly full and compressed-file volumes; second run with no changes stores zero data chunks; *k* changed chunks store at most *k*; verify; prune crash at every step; prune stops if a manifest is unreadable; raw-image writer refuses device nodes and other non-regular files; chunk-size measurement | T1, T2, T3 (T4 for the spike only) | Used units equal; fuzz run clean; spike findings checked against the trait design |
| 3 Windows backend | Guard refusal table; NTFS data volume on VHDX: back up, restore, incremental; writes during backup; BitLocker assumptions; SMB faults, durability and lock behaviour on Windows | T1, T3, T4 | Used units equal, chkdsk clean, guard refuses the VM's own disk; format frozen; golden repository committed |
| 4 System disk | GPT unit tests, relocation to larger disk, refusals; section 6 | T1, T4, T5 | Required boot variants pass |
| 5 Clone | Round trip; second clone writes only differing chunks (counted); target altered between runs is repaired; interruption; boot | T1, T4, T5 | Clone boots; write count as expected |
| 6 WinPE | Boot the ISO in a VM with a blank second disk, restore from share and from local disk, boot the result; wrong serial typed; missing network | T5 | End-to-end recovery without Windows |

NTFS test images for M2 are committed under `crates/imgtool-engine/tests/data/ntfs`, each with its `$Bitmap` and a record of cluster size, cluster count and serial number. `tools/make-ntfs-fixtures.sh` made them with ntfs-3g in a throwaway Debian container; the tests need neither. Volumes formatted by Windows follow in M3.

## 8. What this plan cannot prove

- Behaviour on real hardware: 4Kn disks, failing sectors, vendor storage drivers, real TPM and OEM firmware.
- Durability across a real NAS or drive power loss.
- Performance figures: emulated disks are not representative. Measurements compare designs, nothing more.

These need a sacrificial PC and disk, and remain NOT VERIFIED until the user offers one.
