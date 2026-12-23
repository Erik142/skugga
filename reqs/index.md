# Requirements index

**Milestone 1**
- [repository-core.md](repository-core.md): workspace, repository format, crash-safe storing and reading of chunks and backup manifests. Status: ready.

**Milestone 2**, portable engine on raw disk image files, in dependency order
1. [disk-layout.md](disk-layout.md): GPT and NTFS `$Bitmap` parsing, fuzzing, NTFS fixtures, format changes, and the check that a manifest agrees with its partition table. Status: ready.
2. [image-backup.md](image-backup.md): engine and pipeline, backup of an image, incremental runs, CLI `init`, `backup`, `list`. Status: ready.
3. [image-restore.md](image-restore.md): restore to a regular file with all checks in advance, CLI `restore`. Status: ready.
4. [repository-maintenance.md](repository-maintenance.md): verify, forget, prune, CLI for these and `rebuild-index`. Status: ready.

Question numbers (Q1 to Q7, all answered) are shared by the milestone 2 files. The VSS spike in the Windows VM is a throwaway activity without a spec; see the risks in image-backup.md.

Milestones 3 to 6 get their own files when each one starts. Design: [architecture](../docs/architecture.md), [format](../docs/format.md), [test plan](../docs/test-plan.md).
