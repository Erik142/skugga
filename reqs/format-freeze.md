## Feature: Freeze repository format 1.0
status:            ready
priority:          must
version:           1.0

### Problem Statement
Until now the repository format may change without migration, so nobody can rely on a backup being readable by the next version. From the end of milestone 3 on, every version must read every repository written since. A gap in the rules that is closed later would make existing backups invalid, so all known gaps are closed first, and the format is tried on real Windows volumes before it becomes a promise.

Milestone 3, part 5 of 5. It is the last part, because the other four can still find a reason to change the format.

Constraints: [format.md](../docs/format.md), whose section 10 has the rules that apply after the freeze. The version stays 1.0.

Terms: *freeze* = the commit in which format.md loses the word "experimental". *Golden repository* = a small repository in the source tree whose files never change after the freeze. *Stored stream* = a stream with content 1 or 2.

### Actors
| Actor | Human/System | Description |
|---|---|---|
| User | Human | Has backups that later versions must read; decides about the freeze |
| Later version | System | Reads repositories of version 1.0 |
| Other implementation | System | Has only format.md to go by |

### Functional Requirements
**Gaps in the rules**
- FR-01 [Must]: The system shall reject a manifest that breaks a rule of BR-01 or BR-04, when writing and when reading.
- FR-02 [Must]: When writers failed during the snapshot (BR-02 of [vss-backup](vss-backup.md)), the system shall record them in the manifest as BR-04 defines, and `list` shall mark such a backup with their number. (Q9)
- FR-03 [Must]: If the checksum of a file is wrong, then the system shall report it as damaged, whatever repository id its header has. (Q16)
- FR-04 [Must]: If any manifest, index file or tombstone has a newer major version, then forget, prune and `--retire-damaged` shall refuse with `Unsupported` and change nothing. (Q15)
- FR-05 [Must]: Each rule of format.md that makes a file invalid shall have an id of its own there, and a test that takes a valid file, breaks only this rule, and expects the error of this rule.
- FR-13 [Must]: For each field of each layout in format.md, the document shall say which values are valid, or that every value is, and the parser shall accept and reject accordingly.
- FR-14 [Must]: If a region map has the right id but its own bytes break a rule for maps, and the manifest that refers to it has a higher minor version than the reader's, then the system shall report `Unsupported`; otherwise `Corrupt`. `verify` shall print `unsupported` instead of `damaged` for every finding of that kind.
- FR-15 [Must]: The system shall read, check and write the manifest section of BR-06, which records the parts of a source that could not be read.
- FR-16 [Must]: If a backup has such parts, then `list` shall mark it with their total size, and `restore` shall complete and warn once for each partition concerned, with its name or number and its size.
- FR-17 [Won't, milestone 3]: Making a backup of a source with unreadable sectors. Until then such a backup fails as before, and no program writes the section.

**Evidence**
- FR-06 [Must]: The project shall repeat the chunk size measurement of format.md section 2 on real Windows volumes (BR-02) and record it there.
- FR-07 [Must]: The source tree shall hold a golden repository that the final code wrote, with a backup of an image file, one of a Windows disk from a snapshot, and one made by the tests that has each section, each valid enum value and a tombstone.
- FR-08 [Must]: The system shall read the golden repository on macOS, Linux and Windows with the recorded content.
- FR-09 [Must]: After the freeze, CI shall fail if a file of the golden repository differs from the one in the git tag `format-1.0`, or is missing.

**Freeze**
- FR-10 [Must]: The freeze shall take place only when every item of BR-03 is met.
- FR-11 [Must]: format.md shall say from the freeze on that section 10 applies, and that repositories written before the freeze have to be created again.
- FR-12 [Won't, milestone 3]: Reading or converting repositories from before the freeze.

### Business Rules
- BR-01: Rules that are missing today, found by comparing format.md with the parser on 2026-12-28:

  | Gap | Rule from now on |
  |---|---|
  | Backup of a single volume (source kind 2, partition style 0) has almost no rules, and no program writes it | Both values become reserved and are rejected. A later minor version can define them (Q8) |
  | A stored stream of a disk (source kind 1) may have consistency 0 (n/a) | With source kind 1 a stored stream has consistency 1, 2 or 3. With source kind 3 it keeps consistency 4 |
  | The fields of a stream without content (content 3) are not defined, except consistency 0 | File system 0, allocation unit 4096, volume serial number 0, no region maps. Encryption is 0 if the type is Microsoft reserved, whether or not the user also excluded it, and 255 for every other type. What was known about an excluded partition is not recorded |
  | The physical sector size may have any value | A power of two, from the logical sector size to 1 MiB. If Windows reports another value or none, the writer records the logical sector size |
  | Omitted ranges may overlap and have any order, and format.md does not say what their offset counts from | The offset counts from the start of the stream, as the parser has it. Each range is not empty and lies inside the stream. It starts at a multiple of the allocation unit, and ends at one or at the end of the stream. Ranges are ascending without overlap, and only for streams with content 2 |
  | An omitted range may be marked used in the region map | Checked where the map is read (restore and full verify): omitted units are unused |

  The gaps that the milestone 1 plan listed (bitmap length, partition count, raw extents, partition numbers, allocation unit, "all sectors" content, repeated index entries) are closed for disks and image files. With the first row they are closed for all backups.
- BR-02: The measurement uses 64 KiB, 256 KiB and 1 MiB, a first run and a run after changes, and gives new data chunks, index bytes, stored bytes and run time. Volumes: the system volume of the runner before and after installing a package of at least 1 GB, read through a snapshot with the other partitions excluded; and the system volume of the VM before and after a cumulative Windows update. The default stays 256 KiB unless the user decides otherwise after seeing the table. The chunk size is stored in each repository, so its default can also change after the freeze.
- BR-03: Conditions for the freeze:
  1. All criteria with the tags [P] and [R] that belong to a [Must] requirement of the five milestone 3 files pass, and their non-functional requirements are met.
  2. The criteria with the tags [VM] and [VM+S] ran, and those that belong to a [Must] requirement passed. (Q14) That includes the lock protocol between Windows, macOS and Linux (windows-storage AC-13 and AC-29): format.md section 13 is frozen with the rest, so it must not hold anything unproven.
  3. All [R] criteria of vss-backup also passed in the VM (its NFR-02).
  4. The table of BR-02 is in format.md.
  5. All fuzz targets ran 30 minutes without a finding since the last change to a parser.
  6. The user approved the freeze and set the tag `format-1.0`.
- BR-04: Section with tag 7, "Failed writers": not critical, 0 to 1, only with source kind 1, absent if no writer failed. Integers and text as in format.md.

  | Off | Size | Field |
  |---|---|---|
  | 0 | 4 | Entry count n, 1 to 64 |
  | 4 | 4 | Number of writers that failed, at least n; greater than n only if n = 64 |
  | 8 | | n entries, one directly after the other |

  | Off in entry | Size | Field |
  |---|---|---|
  | 0 | 16 | Class id of the writer, a GUID |
  | 16 | 4 | Failure code (HRESULT), not 0 |
  | 20 | 2 | Length m of the name in bytes, 0 to 1024 |
  | 22 | 2 | Reserved |
  | 24 | m | Name, UTF-8 |

  Entries are ascending by class id (as bytes), then name (as bytes), then code; equal entries are allowed, because a writer can have several instances. The last entry ends with the body. If more than 64 writers failed, the first 64 in this order are recorded. A longer name is cut at the last whole character that fits. A body that breaks a rule makes the manifest invalid.
- BR-05: What a minor version may change:
  - A region map has no version of its own. For each manifest that refers to it, it is judged by the minor version of that manifest, also if several manifests share it. A data blob whose raw length is not that of its chunk is damage in either case. A writer gives a manifest at least the minor version that its maps need (not checked by readers), and changes maps only so that older readers reject them.
  - Packs and directory entries never change with a minor version: no new blob type or encoding, and no use of a reserved field in a blob record, a directory entry or the footer. Such a change needs an incompatible flag, set in each pack concerned and in each index file that lists one. Reserved fields of the footer stay zero even then, unless the end marker changes too.
  - Consequence, accepted: a reader without that flag refuses the whole repository, including older backups in it, because it cannot do without an index file.
- BR-06: Section with tag 8, "Unreadable ranges": critical, 0 to 1 per stream, ascending by stream index, absent if everything was read. In the file, tag 7 follows the statistics, and tag 8 follows tag 7.

  | Off | Size | Field |
  |---|---|---|
  | 0 | 4 | Stream index, of a stream with content 1 or 2 |
  | 4 | 4 | Range count n, at least 1 |
  | 8 | 16 x n | Ranges of {offset u64, length u64}, in bytes from the start of the stream |

  Offset and length are multiples of the logical sector size, and the length is not 0. Each range lies inside the stream. Ranges are ascending and neither overlap nor touch, so that equal losses have one encoding. The last range ends with the body. A manifest that breaks a rule is invalid.

  Rules for writers, which readers do not check: all bytes of a range are stored as zeros; a range may be larger than what was unreadable, but holds only used units. The units stay marked used in the region map, because a restore writes the stored bytes, which are the zeros.

  The section is critical although a restore needs nothing from it: a program that skipped it would present a disk with holes as complete.

### Inputs
| Name | Type | Required | Constraints |
|---|---|---|---|
| Repository files | bytes | yes | Untrusted |
| Findings of the other four files | documents | yes | Listed in their "Required document changes" |

### Outputs
| Name | Type | Constraints |
|---|---|---|
| format.md 1.0 | document | Without "experimental" |
| Golden repository | files | At most 5 MiB |
| Measurement | table in format.md | BR-02 |

### Error Cases
| Condition | Expected behaviour |
|---|---|
| Manifest breaks a rule of BR-01 | `Corrupt` when reading, `InvalidArgument` when writing |
| Reserved value in a manifest of a higher minor version | `Unsupported` |
| Region map with the right id that breaks a rule, manifest of a higher minor version | `Unsupported`; exit code 1, not 3 |
| The same with a manifest of the reader's minor version | `Corrupt`, as before |
| Listed pack with an unknown incompatible flag and a right footer hash | `Unsupported`; exit code 1; no tombstone because of it |
| Pack with an unknown incompatible flag and a wrong footer hash | `Corrupt`, as before |
| Section of BR-06 breaks a rule | `Corrupt` when reading; `InvalidArgument` when writing, for the rules that typed content can break |
| Own file with a damaged repository id | `Corrupt`; forget can delete such a manifest by its full id |
| Intact file of another repository | `Foreign`, as before |
| File of a newer major version beside a forget or prune | `Unsupported`; nothing deleted |
| A freeze condition is not met | No freeze; the milestone stays open, and the missing items are listed as NOT VERIFIED |

### Acceptance Criteria
One criterion = one test. The tags are defined in [windows-storage](windows-storage.md).

- AC-01 `rejects_manifests_with_closed_gaps` [P] (FR-01): Given one manifest for each rule in the right column of BR-01 but the last row, and for each rule of BR-04, with a correct checksum, When parsed, Then each returns `Corrupt` And writing the same content returns `InvalidArgument`.
- AC-02 `omitted_units_must_be_unused` [P] (FR-01): Given a manifest whose omitted range is marked used in its map, When verified and when restored, Then both report `Corrupt` And the target is unchanged.
- AC-03 `reserved_source_kind_of_a_newer_version_is_unsupported` [P] (FR-01): Given a manifest of minor version 1 with source kind 2, When listed, Then it is reported as unsupported and not as damaged.
- AC-04 `failed_writers_round_trip_in_manifest` [P] (FR-02): Given 0, 1, 64, 65 and 300 failed writers, one of them with a name of 2000 bytes, When written and read, Then there is no section for 0, at most 64 entries and the full number otherwise, the bytes equal a committed example And a reader that does not know the section reads the rest.
- AC-05 `damaged_repository_id_is_damage` [P] (FR-03): Given a manifest, an index file, a tombstone and a pack of this repository, each with one changed bit in its repository id, When verified, Then each is reported as damaged And forget with the full id deletes that manifest.
- AC-06 `intact_foreign_file_stays_foreign` [P] (FR-03): Given intact files of another repository, When verified, pruned and forgotten, Then each is reported as foreign And none is deleted.
- AC-07 `newer_major_version_stops_deletions` [P] (FR-04): Given a manifest, an index file and a tombstone of major version 2, each beside intact backups, When forget, prune and `--retire-damaged` run, Then each returns `Unsupported`, for prune also as the cause of `PruneStopped`, And no file is deleted or added outside `tmp/` and `locks/`.
- AC-08 `rules_and_tests_match` [P] (FR-05): Given the rule ids in format.md and those in the table of tests, When compared, Then both sets are equal, each valid file is accepted before the change, each changed one gives the error of its rule And no sentence or table row of format.md with "reject", "refuse" or "must" is without an id or a mark that it does not concern files.
- AC-11 `every_field_has_defined_values` [P] (FR-13): Given a list of all fields of all layouts, with the valid values that format.md gives, When each field in turn is set to the values at, below and above each limit, to each undefined enum value and to a set reserved bit, with corrected checksums, Then the parser accepts exactly the valid ones And the list has each byte of each layout exactly once.
- AC-12 `newer_region_map_is_unsupported` [P] (FR-14): Given one map with chunk kind 3, referred to by a manifest of minor version 1 and by one of minor version 0, When both are verified in one run and each is restored, Then the first gives `Unsupported` and the second `Corrupt`, in either order And no target was created.
- AC-13 `pack_with_unknown_flag_is_not_damaged` [P] (FR-14): Given a pack listed by an index of this version, whose header has an unknown incompatible flag and whose footer hash is right, and the same pack with one more changed bit in its directory, When verified and when `--retire-damaged` runs, Then the first is printed as `unsupported`, the exit code is 1 and it gets no tombstone And the second is printed as `damaged`, the exit code is 3 and it gets one.
- AC-14 `unreadable_ranges_round_trip_in_manifest` [P] (FR-15): Given no range, one range of one sector, a range up to the end of the stream, and ranges in two streams, When written and read, Then the content is equal, there is no section for none, And the bytes equal a committed example.
- AC-15 `rejects_invalid_unreadable_ranges` [P] (FR-15): Given one manifest for each rule of BR-06 that readers check, with a correct checksum, When parsed, Then each returns `Corrupt` And writing returns `InvalidArgument` for each rule that typed content can break.
- AC-16 `restore_warns_of_unreadable_ranges` [P] (FR-16): Given a backup of three partitions, with stored zeros and ranges of 512 and 4096 bytes in the first and 1024 bytes in the second, When listed and restored, Then the list shows 5632 bytes, the restore exits with 0 and the target equals the stored content And there are two warnings, for the first partition with 4608 bytes and for the second with 1024.
- AC-09 `golden_repository_is_readable_everywhere` [P] (FR-07, FR-08): Given the golden repository, When read, verified and restored, Then all content equals the record And its metadata re-encodes to identical bytes.
- AC-10 `changed_golden_file_fails_even_with_its_record` [P] (FR-09): Given a sample git repository with the tag, and commits that change a golden file, change it together with the recorded content, delete it, and add a new directory for a later version, When the CI check runs on each, Then the first three fail And the last passes.

### Non-Functional Requirements
- NFR-01: All ten fuzz targets run 30 minutes each without a finding after the last change to a parser. `fuzz_manifest` covers the sections of FR-02 and FR-15.
- NFR-02: The CI check of FR-09 reads the tag itself and fails if the tag is missing after the freeze. The tag is protected against moving and deleting, if the GitHub plan of the repository offers that.
- NFR-03: The golden repository totals at most 5 MiB.

### Verification
| Requirement | Method |
|---|---|
| FR-01 to FR-05, FR-07 to FR-09, FR-13 to FR-16 | Test: the AC naming that FR |
| FR-06 | Demonstration: table in format.md, with the program and the machine |
| FR-10, FR-11 | Inspection of a checklist with the evidence for each item of BR-03 |
| NFR-01 | Fuzz log |
| NFR-02, NFR-03 | Test |

### Required document changes
**format.md**

| Section | Change |
|---|---|
| Head | "Experimental" goes; FR-11 |
| 2 | Measurement on real volumes |
| All | Ids of the rules (FR-05); valid values of each field (FR-13) |
| 6, 7 | No changes by a minor version (BR-05) |
| 8 | BR-01. New sections with tag 7 (BR-04) and tag 8 (BR-06) |
| 9 | Version of a region map (BR-05) |
| 10 | Newer major version and deletions (FR-04); region maps (FR-14), packs (BR-05); the tag `format-1.0` |
| 13 | Findings and lock checks of [windows-storage](windows-storage.md) |

**architecture.md** section 7 "Files of another repository": "whatever its checksum says" goes (FR-03). Section 8 "Forget": FR-04. Section 14: the freeze.

**Contract changes to earlier files**, to be made with the implementation:
- [repository-maintenance](repository-maintenance.md) AC-10 forgets a damaged manifest beside one of a newer major version. With FR-04 that is refused, so the criterion is split.
- [image-restore](image-restore.md) NFR-02, on device paths in the source: see [write-guard](write-guard.md), "Required document changes".
- [image-restore](image-restore.md) FR-12 and AC-12: a manifest with source kind 2 is `Corrupt` instead of `Unsupported`, unless its minor version is higher.
- The golden repository of milestone 1 has a volume backup, which goes. It is made again.

### Out of Scope
- Encryption - reserved in format.md section 11; it needs no change of 1.0.
- A new major version, and rules for migration - when one is needed.
- MBR disks - the format reserves a value.
- Signing backups - until there is encryption, access to the share protects them.
- Reading around bad sectors, and restoring what is left of a damaged backup - they need no further format change and get their own spec.
- Losses in the partition tables themselves - such a source is refused, because BR-06 covers streams only.

### Risks
- Something that M4 to M6 need may be missing in the format. Known needs were checked: omitted ranges, consistency 2 and 3, and other target sizes are covered. Optional sections can be added later by a minor version.
- The freeze needs the rented host (Q13, Q14). Without approval for it, milestone 3 cannot close, and the format stays experimental.
- An installed package on a runner is only a stand-in for weeks of use. The figures compare chunk sizes and predict nothing.
- Repositories from before the freeze also say version 1.0. A program cannot tell them apart, and may report them as damaged.

### Assumptions
- A-01: No repository that matters exists yet, so nothing has to be migrated.
- A-02: A file of another repository with a wrong checksum is useless to its owner too, so calling it damaged does no harm.

### Open Questions
- [x] Q14 Does the freeze wait for the criteria that need the Windows 11 VM? Yes. - owner: user
- [x] Q15 Does forget refuse beside a file of a newer major version? Yes, as it does for a newer minor version. - owner: user
- [x] Q16 Is an own file with a damaged repository id "damaged" or "foreign"? Damaged, as format.md says; architecture.md is corrected. - owner: user
- [x] Q18 Do a version rule for region maps and packs and the section for unreadable ranges go into 1.0? Yes, both (2026-12-30). - owner: user
