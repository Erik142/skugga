## Feature: Read disk layout and used space from raw images
status:            ready
priority:          must
version:           1.0

### Problem Statement
A backup must know which partitions a disk has and which parts of them hold data. If it takes used space for free, data is lost and nobody notices until a restore. This feature reads GPT tables and NTFS allocation from untrusted image bytes, and falls back to "everything is used" whenever the answer is in doubt. It also closes the first M2 gate: a manifest whose partition data contradicts itself is rejected before anything can be restored from it.

Milestone 2, part 1 of 4. Followed by [image-backup](image-backup.md), [image-restore](image-restore.md) and [repository-maintenance](repository-maintenance.md).

Constraints: pure Rust, no `unsafe`; no dependency beyond [architecture section 13](../docs/architecture.md). [format.md section 8](../docs/format.md) makes contradicting partition data a reason to reject the *manifest*, so the check belongs to manifest parsing itself, where no caller can skip it. The GPT parser must therefore be usable from `imgtool-format`. Where the NTFS parser lives is left to the plan.

Terms: *cluster* = NTFS allocation unit. *Used* = must be stored. *Fallback* = the whole partition is treated as used and the reason is reported. *Table* = protective MBR, GPT header and entries.

### Actors
| Actor | Human/System | Description |
|---|---|---|
| Engine | System | Asks for partitions and used ranges during backup |
| Manifest parser | System | Compares stored tables with the streams |
| Image author | Human/System | Supplies the image; may be damaged or hostile |

### Functional Requirements
**Partition table**
- FR-01 [Must]: When given a GPT disk image, the system shall return the disk GUID and, for each used entry, its number, type, GUID, attributes, first LBA, length and name.
- FR-02 [Must]: The system shall determine the logical sector size (512 or 4096) from the position of the GPT header.
- FR-03 [Must]: If a valid header exists for both sector sizes, then the system shall require the caller to state the size.
- FR-04 [Must]: If the tables break a rule of BR-01, then the system shall refuse the image with the error that BR-05 defines.
- FR-05 [Must]: If the image has neither a GPT signature for a possible sector size nor an MBR entry of type 0xEE, then the system shall refuse it with `Unsupported`.
- FR-06 [Must]: The system shall return the bytes of both tables unchanged, for storage as raw extents.

**NTFS**
- FR-07 [Must]: When a partition starts with an NTFS boot sector, the system shall return its cluster size and serial number.
- FR-08 [Must]: The system shall return the used clusters recorded in `$Bitmap`.
- FR-09 [Must]: The system shall treat everything after the last whole cluster of the volume as used.
- FR-10 [Must]: If the NTFS metadata breaks a rule of BR-02, then the system shall use the fallback.
- FR-11 [Must]: If the volume was not closed cleanly by the rules of BR-03, which includes hibernation and fast startup, then the system shall use the fallback.
- FR-12 [Must]: If reading the image fails, then the system shall return an error and not the fallback.
- FR-13 [Must]: When a partition has a BitLocker boot sector, the system shall report it as encrypted.

**Manifest**
- FR-14 [Must]: The system shall record in the manifest that the source was an image file.
- FR-15 [Must]: If a manifest of a GPT disk breaks a rule of BR-04, then the system shall reject it, both when writing and when reading.
- FR-16 [Must]: If a region map of an "all sectors" stream has an unused unit, then the system shall reject it.
- FR-17 [Must]: If parsed input is malformed, then the system shall return a typed result without panicking.

### Business Rules
- BR-01: The tables are accepted only if all of this holds:
  - The image length is a multiple of the sector size. The MBR has its signature and an entry of type 0xEE.
  - Both headers have the right signature, revision 1.0, a size from 92 to the sector size, and correct own position and checksums. The entry size is 128 x 2^n, at most 4096.
  - The backup header is where the primary says, inside the image but not necessarily at its end. Both agree on disk GUID, usable range, entry count, entry size and entry checksum.
  - Entry arrays overlap neither headers nor partitions. Partitions lie in the usable range and do not overlap. 1 to 128 entries are used.
  - Each table fits a 1 MiB raw extent.
- BR-02: The allocation data is trusted only if all of this holds:
  - Bytes per sector equal the disk's sector size. The cluster size is a power of two from the sector size to 2 MiB. The volume fits its partition.
  - Record 6 (`$Bitmap`), found through the run list of `$MFT`, is in use and passes its fixup check.
  - Its unnamed data attribute is non-resident and not compressed, sparse or encrypted. Its runs lie inside the volume. Its valid length covers every cluster.
  - The clusters of the boot sector, the first `$MFT` record and `$Bitmap` itself are marked used.
  - Valid structures outside these rules, such as an attribute list on `$Bitmap`, also lead to the fallback.
  - The partition carries no label of a volume set: no Linux md superblock at byte 4096 (metadata 1.2) and no LVM `LABELONE` at the start of one of the first four 512-byte sectors. Such a label survives beside an older, intact NTFS volume.
  - When a disk is backed up, its partition type is Basic Data (EBD0A0A2-B9E5-4433-87C0-68B6B72699C7) or Windows Recovery (DE94BBA4-06D1-4D40-A16A-BFD50179D6AC). Under any other type, such as a dynamic disk, the volume can be one part of a larger structure whose other data `$Bitmap` does not show (BR-01 of image-backup).
- BR-03: A volume counts as clean only if the dirty flag (0x0001) and the "chkdsk underway" flag (0x4000) in `$Volume` are clear **and** `$LogFile` meets one of these conditions. Otherwise clusters may be in use that `$Bitmap` does not show yet.
  - It was emptied: every byte is 0xFF.
  - Both restart pages, at offset 0 and at the system page size, are valid: signature `RSTR`, correct fixups, and all offsets and lengths inside the page. Of these, the page with the higher `current_lsn` (both pages if equal) has log version 1.1, and either no client in use (0xFFFF) or the clean flag (0x0002).

  It follows that one invalid page, a page changed by chkdsk (`CHKD`) or another log version means "not clean". That is stricter than ntfs-3g, which uses the remaining valid page.
- BR-06: Hibernation and fast startup leave the volume open. They are recognised by log version 2.0 or by the missing clean flag. `hiberfil.sys` is not examined.
- BR-04: A manifest with partition style GPT is accepted only if all of this holds:
  - Exactly one raw extent of each role; the primary starts at offset 0. Their bytes pass BR-01 for the recorded disk size and sector size.
  - The disk GUID equals the one in the tables.
  - Partition count = used entries = streams. Each stream has the number of a different entry and the same type, GUID, attributes, name, first LBA and length.
  - Raw extents and streams do not overlap each other.
  - Allocation units are not smaller than the logical sector size.
- BR-05: Which error a violation of BR-01 gives:

  | Violation | Error |
  |---|---|
  | No used partition, more than 128, a partition above 64 TiB, a table above 1 MiB, or an image length that is no multiple of the sector size | `Unsupported{what}` |
  | Any other, including a missing protective MBR, a primary header without signature, and a backup header beyond the end of the image | `InvalidTable{table, detail}`, with `table` = primary, backup, or both if they disagree. The MBR belongs to the primary |

  `InvalidTable` is a new variant of the engine error: `Corrupt` names repository files, and `Source` is for failed reads. Both errors above give exit code 1; code 3 stays reserved for damaged repository data.

### Inputs
| Name | Type | Required | Constraints |
|---|---|---|---|
| Image bytes | random-access source | yes | Untrusted |
| Sector size | integer | only for FR-03 | 512 or 4096 |
| Manifest, region map | bytes | yes | Untrusted; limits in format.md section 12 |

### Outputs
| Name | Type | Constraints |
|---|---|---|
| Disk layout | sector size, GUID, partitions, two raw extents | At most 128 partitions |
| Allocation | used ranges, or "all used" with a reason | Queried piecewise, see NFR-01 |
| File system | NTFS, BitLocker or unknown | Unknown is not an error |

### Error Cases
| Condition | Expected behaviour |
|---|---|
| MBR-only disk, bare volume, empty or short file | `Unsupported` naming what was found |
| GPT that the format cannot hold | `Unsupported` (BR-05) |
| One of the tables damaged, or cut off with the end of the image | `InvalidTable` naming it (BR-05). No repair |
| Headers for both sector sizes | `InvalidArgument` asking for the sector size |
| NTFS metadata damaged, unsupported or not clean | Fallback with reason; the backup goes on |
| Read error in the image | `Source{offset}` |
| Manifest contradicts its tables | `Corrupt` when reading, `InvalidArgument` when writing |

### Acceptance Criteria
One criterion = one test. Fixtures F1 to F6 are NTFS images from a separate tool: 512 B, 4 KiB and 64 KiB clusters, a fragmented volume, one at least 95 % full, and one with compressed files. The reference for the used clusters is the content of `$Bitmap` as printed by `ntfscat --inode 6` of ntfs-3g; cluster size and serial number are recorded when the volume is made. The script also runs `ntfsclone`, which compares `$Bitmap` with the clusters of all files. Other images are built by the tests.

- AC-01 `reads_partitions_of_gpt_image` (FR-01): Given an image with three partitions and an unused entry between them, When parsed, Then all fields of FR-01 equal the values it was built from And the entry numbers are kept.
- AC-02 `detects_sector_size_from_gpt_position` (FR-02): Given one image with 512-byte and one with 4096-byte sectors, When parsed without a hint, Then each sector size is returned.
- AC-03 `ambiguous_sector_size_needs_a_choice` (FR-03): Given an image with valid headers for both sizes, When parsed, Then `InvalidArgument` is returned And with an explicit size it is parsed.
- AC-04 `refuses_inconsistent_gpt` (FR-04): Given a table of images that each break one item of BR-01, with checksums corrected where the checksum is not the item, and an image cut off before its backup table, When parsed, Then each returns the error of BR-05 with the right `table`.
- AC-05 `accepts_backup_gpt_before_the_end` (FR-04): Given an image extended by 1 MiB after its backup table, When parsed, Then it is accepted.
- AC-06 `refuses_image_without_gpt` (FR-05): Given an MBR disk, a bare NTFS volume, an empty file and 100 bytes, When parsed, Then each returns `Unsupported`.
- AC-07 `returns_gpt_tables_verbatim` (FR-06): Given a table with non-zero reserved bytes, When parsed, Then both extents equal the image bytes at their offsets.
- AC-08 `ntfs_used_clusters_match_reference` (FR-07, FR-08): Given F1 to F6, When parsed, Then cluster size, serial number and used clusters equal the recorded ones.
- AC-09 `space_after_last_cluster_is_used` (FR-09): Given a partition longer than its volume by one sector, and one by 1 MiB, When parsed, Then everything after the last whole cluster is used.
- AC-10 `doubtful_ntfs_metadata_means_all_used` (FR-10): Given a table of volumes that each break one item of BR-02, When parsed, Then each returns "all used" with a reason.
- AC-11 `unclean_ntfs_volume_means_all_used` (FR-11): Given the cases below, When parsed, Then the first three return the clusters of `$Bitmap` And all others return "all used" with that reason.

  | `$LogFile` or flag | Result |
  |---|---|
  | All bytes 0xFF | clean |
  | Newer page (first, then second) with clean flag, older one without | clean |
  | Newer page without a client in use | clean |
  | Dirty flag or "chkdsk underway" flag in `$Volume` | not clean |
  | Newer page without clean flag, older one with it | not clean |
  | Clean page beside one with a broken fixup | not clean |
  | Log version 2.0 with clean flag (fast startup) | not clean |
  | Signature `CHKD`; no valid page; one byte that is not 0xFF in an empty log | not clean |

- AC-12 `read_error_is_not_a_fallback` (FR-12): Given a source that fails while `$Bitmap` is read, When parsed, Then `Source` with the offset is returned.
- AC-13 `bitlocker_volume_is_recognised` (FR-13): Given a partition with a `-FVE-FS-` boot sector, When examined, Then it is reported as encrypted and not as unknown.
- AC-14 `image_source_round_trips_in_manifest` (FR-14): Given a manifest with source kind 3 and consistency 4, When encoded and parsed, Then both are returned And consistency 4 with another source kind is rejected.
- AC-15 `rejects_manifest_that_contradicts_its_gpt` (FR-15): Given a table of manifests that each break one item of BR-04, with a correct trailer, When parsed, Then each returns `Corrupt` And building the same content returns `InvalidArgument`.
- AC-16 `rejects_unused_unit_in_all_sectors_stream` (FR-16): Given such a map, When a backup using it is committed or read, Then it is refused.
- AC-17 `arbitrary_disk_bytes_never_panic` (FR-17, property): Given arbitrary bytes, and valid images with random changes and corrected checksums, When GPT and NTFS are parsed, Then a layout, a fallback or a typed error is returned.

### Non-Functional Requirements
- NFR-01: Reading allocation needs at most 4 MiB of memory whatever the volume size, shown with a synthetic 64 TiB volume of 4 KiB clusters (its bitmap is 2 GiB, so it cannot be loaded whole).
- NFR-02: `fuzz_gpt`, `fuzz_ntfs_boot` and `fuzz_ntfs_bitmap` (also covering `$MFT`, `$Volume` and `$LogFile` records) each run 30 minutes without a finding, with a mode that corrects checksums. `fuzz_manifest` and `fuzz_region_map` are run again, because their parsers change.
- NFR-03: The parsers contain no `unsafe`, file access or OS-specific code.
- NFR-04: Committed fixtures total at most 5 MiB compressed. `cargo test` needs no container, network or NTFS tool.

### Verification
| Requirement | Method |
|---|---|
| FR-01 to FR-17 | Test: the AC naming that FR, on macOS and Linux |
| NFR-01 | Test with a counting allocator |
| NFR-02 | Fuzz log; otherwise NOT VERIFIED |
| NFR-03, NFR-04 | Inspection |

Not verified here: volumes formatted by Windows itself. The fixtures come from another NTFS implementation; Windows volumes follow in M3.

### Required document changes
**format.md** (experimental, so without migration; the version stays 1.0)

| Section | Change |
|---|---|
| 8 Backup info | Source kind gets `3 = disk image file`. It has partition style GPT and follows all rules of a disk. Only kind 2 has style "none" |
| 8 Stream, consistency | Gets `4 = image file whose size and modification time did not change during the backup`. Allowed only with source kind 3, and required there for stored streams. Content 3 (not stored) has consistency 0 for every source kind |
| 8 Disk | Physical sector size equals the logical one if unknown, as for image files. Partition count = number of used entries = number of streams |
| 8 Raw extent | Count "0 to 2" becomes "one of each role for GPT, else none". The primary starts at offset 0 and ends with the entries; the backup runs from its entries to the end of its header. "Disagrees" becomes the list in BR-04 |
| 8 Stream | The partition number is the position in the entry array, from 1, and unique. The allocation unit is at least the logical sector size |
| 9 | Bitmap length does not count padding (as implemented). In an "all sectors" stream every unit is used |

Source kind 3 was chosen over a separate "medium" byte because it leaves the layout alone and older readers already reject unknown kinds.

**architecture.md**: section 2 names the crate of each parser; section 6 gains the error `InvalidTable`; section 4 gains the fallback and the clean-volume rule. **test-plan.md**: the open item on fixtures is settled by Q1; `fuzz_ntfs_bitmap` covers the additional records of NFR-02.

**Effect on M1**: the golden repository holds placeholder table bytes that BR-04 rejects. It is regenerated once, with a real GPT. Test data with arbitrary raw extents in `conformance.rs`, `manifest_map.rs` and the manifest unit tests needs valid tables. This completes FR-18 of [repository-core](repository-core.md), left partial by assumption A2.

### Out of Scope
- MBR disks, bare volume images, VHDX or qcow2 containers - refused; volumes and VHDX follow in M3.
- Repairing a table from its backup - a backup tool must not decide which one is right.
- Moving the backup GPT for another disk size - M4.
- Replaying `$LogFile` - the fallback is safe, only larger.
- Other file systems, including FAT - stored in full. ext4 and LVM are not planned.

### Risks
- A misread `$Bitmap` loses data silently. Countered by the fallback, by references from another tool, and by the self-check in BR-02.
- Test builders can share a misunderstanding with the parser. Only F1 to F6 are independent, so AC-08 must not use test-built images.
- Prerequisite: the 30-minute M1 fuzz runs predate the last parser change and have to be rerun.

- BR-03 was checked on 2026-12-23 against the source of [ntfs-3g](https://github.com/tuxera/ntfs-3g/blob/edge/libntfs-3g/logfile.c) (`logfile.c`, `logfile.h`, `volume.c`, `layout.h`) **[V]**. It names the dirty flag and the pages above, defines the "chkdsk underway" flag, and takes version 2.0 as metadata cached by Windows. That Windows always leaves one of these signs is **[U]**, to be checked in M3. ntfs-3g also looks into `hiberfil.sys`; leaving that out saves a directory parser and is a residual risk.

### Assumptions
- A-01: `$Bitmap` with an attribute list is so rare that the fallback is acceptable. **[U]**
- A-02: Images hold whole disks and are not mounted during a backup.
- A-03: Both GPT copies must be valid. An image with one damaged copy has to be repaired with another tool first.

### Open Questions
- [x] Q1 How are F1 to F6 made? Once, in a throwaway `debian:bookworm` container on the Mac, with `ntfs-3g` installed inside the container only. The script goes to `tools/`, the compressed images are committed. - owner: user
- [x] Q2 Is a volume that was not closed cleanly, including hibernation and fast startup, stored in full with a warning, or refused? Stored in full with a warning. - owner: user
- [x] Q3 Are GPT disk images enough for M2? Yes. - owner: user
