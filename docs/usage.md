# Usage

## Back up

```bash
skugga backup disk.img --repo repo --label laptop
```

- The image is a regular file with a GPT disk, outside the repository, and must not change during the run.
- Every backup is complete on its own: there are no chains. Only chunks that are not there yet are stored.
- Free space is left out for NTFS partitions (Basic Data and Windows Recovery) that were closed cleanly.
  An NTFS partition that cannot be read that way is stored whole and a warning says why.
- The Microsoft reserved partition and space outside partitions are not stored. Other partitions, such as
  EFI or Linux ones, are stored whole.
- An image with a BitLocker partition is refused.
- Reused chunks are not read again. Run `verify` to check them.
- Ctrl-C ends the process. No partial backup appears. The next run reuses only what an index already lists
  (one is written for every 8 GiB of new data) and stores the rest again. `prune` can free the leftovers.

## Back up a disk of a running Windows

> Experimental: tested on virtual disks on Windows Server only
> ([test plan](test-plan.md), section 12). Do not rely on it.

Run as administrator.

```bash
skugga disks
```

```bash
skugga backup --disk 1 --repo D:\repo --exclude 3
```

- The disk is a GPT disk that is online. It can be in use during the backup.
- The NTFS volumes of its Basic Data partitions are stored, used clusters only, all from snapshots of the
  same moment. The Microsoft reserved partition is not stored.
- Every other partition, such as EFI, Recovery or FAT32, stops the backup before a snapshot is taken. Leave
  it out with `--exclude`; it is recorded without content and restores as zeros.
- The repository must not be on a volume that is stored. This is refused, also through a drive letter, a
  junction, a virtual disk or a share of this computer, with one exception: a path through a share name that
  this computer does not have, such as a DFS path that leads back to it, is accepted. Do not use one. A
  repository on Storage Spaces is refused.
- An unlocked BitLocker volume is stored **decrypted**, with a warning. A locked one, or one being encrypted or
  decrypted, stops the backup unless excluded. Not tried on a real BitLocker volume.
- If an application (VSS writer) fails to prepare twice, the backup succeeds with a warning: its files may be
  as a power cut would leave them. The file system is consistent.
- Snapshots are removed before the command ends. After Ctrl-C or a crash, Windows removes them itself after
  some minutes; a new run does not have to wait and deletes no snapshot that it did not create.
- The clusters of VSS's own shadow storage are stored too. Whether restore points and Previous Versions work
  after a restore is not tested.

## Restore to an image file

```bash
skugga restore 52889a6e restored.img --repo repo
```

- The target is a regular file. Devices and links are refused.
- An existing file is only replaced with `--overwrite`, and its content is lost even if the restore fails.
- The backup is checked before the target is touched.
- After an error that says the target is incomplete, repeat with `--overwrite`.

## Restore to a disk

> Experimental, and **not usable on your own disks**: the write guard accepts only virtual disks that the test
> harness recorded, and refuses every other disk ([architecture](architecture.md), section 9). Tested on a Windows
> Server runner only ([test plan](test-plan.md), section 13).

On Windows, as administrator:

```bash
skugga disks
```

```bash
skugga restore 52889a6e --disk 2 --repo D:\repo --overwrite --read-back
```

- The disk needs exactly the size and the logical sector size of the original disk.
- `--overwrite` is needed for every disk. Without it, the command says what it found on the disk and changes
  nothing.
- The guard refuses, among others, the disk with Windows, a page file or the repository.
- Before the disk is changed, its number, size, model, serial number and partitions are printed. There is no
  question to confirm.
- `--read-back` reads what was written from the disk again and compares it before the partition tables are
  written. The tables are not read back.
- The disk is taken offline before it is written, and stays offline from the first write on, also if the restore
  fails. If it ends before, a disk that was online is brought online again.
- Only one restore at a time can have a disk.
- Ctrl-C ends the process. Before the first write, the content is unchanged, but the disk can be left offline.
  Later, the disk has no primary partition table, or is complete. Repeat with `--overwrite`.

### After the restore

- The disk is offline. Bring it online in Disk Management of Windows.
- If the original disk is attached to the same Windows, disconnect one of the two first. Windows changes the
  identity of a duplicate disk.
- Space that was unused in the backup, and partitions without content, can still hold old data of the disk.
  The first and last MiB of such a partition are cleared.
- A backup of an unlocked BitLocker volume is restored **unencrypted**.

## Verify

```bash
skugga verify --repo repo
```

| Variant | Effect |
|---|---|
| `verify` | Reads all backups |
| `verify <id>...` | Reads these backups |
| `verify --quick` | Checks that everything is there, without reading the data |
| `verify --retire-damaged` | Also marks packs with damaged content, so that the next backup stores it again. No backup may run meanwhile |

## Free space

Freeing space takes two steps. `forget` deletes backups, `prune` reclaims what no backup needs.

```bash
skugga forget 52889a6e --repo repo
```

`forget` asks before it deletes; without a terminal it needs `--yes`.

```bash
skugga prune --repo repo --dry-run
```

```bash
skugga prune --repo repo
```

`prune` first only marks packs. A later `prune`, at least 72 hours afterwards, deletes them. There is no
option to shorten this. Without any backup in the repository, it deletes nothing.

## Repair the index

```bash
skugga rebuild-index --repo repo
```

Writes a new index from the packs, for example after an index file was lost or damaged.

## One writer at a time

Only one backup, forget, prune or rebuild can work on a repository at a time. The others fail at once with
exit status 4.
