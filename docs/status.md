# Project status

**skugga is experimental. It is in no way stable enough for everyday use.** Keep another backup of
anything that matters. There is no stable release; [releases](https://github.com/Erik142/skugga/releases) are
experimental pre-releases.

## Milestones

| Milestone | Content | State |
|---|---|---|
| 1 | Repository: format, crash-safe storing and reading | Done |
| 2 | Engine and CLI on raw disk image files: backup, restore, verify, forget, prune | Done |
| 3 | Windows: durability and locks on Windows and SMB, write guard, VSS backup, disk restore, format freeze | In progress. Done, with [open checks](test-plan.md): keeping a repository safe on Windows and over SMB, and the disk write guard, which no command writes through yet. VSS backup is built, but some of its content tests failed now and then, and have not run since they were changed ([list](test-plan.md#12-milestone-3-part-3-vss-backup-not-verified)). Disk restore and the format freeze are not built |
| 4 | Full GPT system disk with boot test | Not started |
| 5 | Direct and repeat clone | Not started |
| 6 | WinPE restore medium | Not started |

## What you can do

- Back up a raw image of a GPT disk, and restore it to an image file.
- On Windows, as administrator: list the disks, and back up the NTFS data volumes of a GPT disk that is in
  use, through VSS snapshots ([usage](usage.md#back-up-a-disk-of-a-running-windows)). Restore goes to an
  image file. Tried on virtual disks on Windows Server only.
- List, verify, forget and prune backups, and rebuild the index.
- Build and run on Linux and Windows. CI runs the tests on both (Windows Server, not Windows 11).
  macOS is the development machine: it is not covered by CI or releases.

## What you cannot do

- Back up a whole Windows system disk: EFI, Recovery and other partitions that are not NTFS data volumes
  have to be excluded, so the result cannot boot.
- Back up a single volume without its disk, or a disk on another system than Windows.
- Restore to a physical disk, or boot a restored system.
- Back up an MBR disk, an image with a BitLocker partition, or a locked BitLocker volume.
- Encrypt or sign a repository.
- Schedule backups, or use a graphical interface.

## Not verified

- Windows 11.
- That a backup of a running disk always equals its snapshot: the tests for this failed now and then. They now
  skip the content of VSS's own shadow storage files, which is not stable, and have not run since.
- Whether restore points and Previous Versions work after a restore.
- Backing up real disks, BitLocker volumes, the volume that Windows runs from, and databases in use.
- `--disk` without administrator rights.
- The write guard without administrator rights, and with real storage pools or dynamic disks ([list](test-plan.md)).
- A real NAS, Samba, or one repository shared between Windows and macOS or Linux.
- Interrupted network connections and power loss.
- Real hardware: 4K-sector disks, failing sectors, real TPM and firmware.
- Performance on real volumes.

## Format

The [repository format](format.md) is not frozen. It is meant to be frozen at the end of milestone 3.
Until then, a newer version may not read an older repository.
