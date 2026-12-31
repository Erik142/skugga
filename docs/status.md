# Project status

**skugga is experimental. It is in no way stable enough for everyday use.** Keep another backup of
anything that matters. There is no stable release; [releases](https://github.com/Erik142/skugga/releases) are
experimental pre-releases.

## Milestones

| Milestone | Content | State |
|---|---|---|
| 1 | Repository: format, crash-safe storing and reading | Done |
| 2 | Engine and CLI on raw disk image files: backup, restore, verify, forget, prune | Done |
| 3 | Windows: durability and locks on Windows and SMB, write guard, VSS backup, disk restore, format freeze | In progress. Done, with [open checks](test-plan.md): keeping a repository safe on Windows and over SMB, and the disk write guard, which no command uses yet |
| 4 | Full GPT system disk with boot test | Not started |
| 5 | Direct and repeat clone | Not started |
| 6 | WinPE restore medium | Not started |

## What you can do

- Back up a raw image of a GPT disk, and restore it to an image file.
- List, verify, forget and prune backups, and rebuild the index.
- Build and run on Linux and Windows. CI runs the tests on both (Windows Server, not Windows 11).
  macOS is the development machine: it is not covered by CI or releases.

## What you cannot do

- Back up a physical disk, a volume or a running system. There is no VSS support.
- Restore to a physical disk, or boot a restored system.
- Back up an MBR disk, or an image with a BitLocker partition.
- Encrypt or sign a repository.
- Schedule backups, or use a graphical interface.

## Not verified

- Windows 11.
- The write guard without administrator rights, and with real storage pools or dynamic disks ([list](test-plan.md)).
- A real NAS, Samba, or one repository shared between Windows and macOS or Linux.
- Interrupted network connections and power loss.
- Real hardware: 4K-sector disks, failing sectors, real TPM and firmware.
- Performance on real volumes.

## Format

The [repository format](format.md) is not frozen. It is meant to be frozen at the end of milestone 3.
Until then, a newer version may not read an older repository.
