# Requirements index

**Milestone 1**
- [repository-core.md](repository-core.md): workspace, repository format, crash-safe storing and reading of chunks and backup manifests. Status: ready.

**Milestone 2**, portable engine on raw disk image files, in dependency order
1. [disk-layout.md](disk-layout.md): GPT and NTFS `$Bitmap` parsing, fuzzing, NTFS fixtures, format changes, and the check that a manifest agrees with its partition table. Status: ready.
2. [image-backup.md](image-backup.md): engine and pipeline, backup of an image, incremental runs, CLI `init`, `backup`, `list`. Status: ready.
3. [image-restore.md](image-restore.md): restore to a regular file with all checks in advance, CLI `restore`. Status: ready.
4. [repository-maintenance.md](repository-maintenance.md): verify, forget, prune, CLI for these and `rebuild-index`. Status: ready.

Question numbers (Q1 to Q7, all answered) are shared by the milestone 2 files. The VSS spike in the Windows VM is a throwaway activity without a spec; see the risks in image-backup.md.

**Milestone 3**, Windows backend, in the order of implementation
1. [windows-storage.md](windows-storage.md): durable names, retries, locks and lost connections on Windows and over SMB, file identity, restore to an image file on Windows. Defines the test environments of milestone 3. Status: ready.
2. [write-guard.md](write-guard.md): which disks may be written, the VHDX test harness and its ledger. Status: ready.
3. [vss-backup.md](vss-backup.md): backup of the NTFS data volumes of a running disk from a VSS snapshot, incremental runs, BitLocker, CLI `disks` and `backup --disk`. Status: ready.
4. [disk-restore.md](disk-restore.md): restore to a guarded disk, `chkdsk`, interruption, CLI `restore --disk`. Status: ready.
5. [format-freeze.md](format-freeze.md): gaps in the format, measurement on real volumes, golden repository, conditions for the freeze. Status: ready.

**Speed**, portable engine, before the disk source of [vss-backup.md](vss-backup.md) is built
- [parallel-source-reads.md](parallel-source-reads.md): reading the source with four requests in flight, position of errors, cancel, image files read by several threads. Status: ready.

Questions Q8 to Q17 are shared by the milestone 3 files and all answered. The Windows 11 VM runs on a rented host, which needs the user's approval before each run (windows-storage.md).

Speed, independent of the milestones: [restore-in-pack-order.md](restore-in-pack-order.md): a restore reads the packs front to back in few large requests instead of once per chunk. Status: ready.

[verify-with-read-ahead.md](verify-with-read-ahead.md): verify reads ahead in the same way and checks on several threads. Status: ready.

Milestones 4 to 6 get their own files when each one starts. Design: [architecture](../docs/architecture.md), [format](../docs/format.md), [test plan](../docs/test-plan.md).
