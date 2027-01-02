# Command line

`skugga <command> --help` shows the same. Results go to standard output; progress, warnings and errors go
to standard error. `skugga --version` prints the version.

| Command | Purpose |
|---|---|
| `init --repo <dir> [--chunk-size <bytes>]` | Create a repository in an empty or absent directory |
| `backup <image> --repo <dir> [--label <text>] [--sector-size <512\|4096>]` | Back up a raw GPT disk image |
| `backup --disk <number> --repo <dir> [--exclude <numbers>] [--label <text>]` | Back up a disk of this computer (Windows, administrator) |
| `disks` | List the disks of this computer and their partitions (Windows, administrator) |
| `restore <backup> <target> --repo <dir> [--overwrite]` | Restore a backup to an image file |
| `restore <backup> --disk <number> --repo <dir> --overwrite [--read-back]` | Restore a backup to a disk of this computer (Windows, administrator). Today only virtual disks of the test harness are accepted |
| `list --repo <dir>` | List the backups |
| `forget <backup>... --repo <dir> [--yes]` | Delete backups; their data stays until pruned |
| `verify [<backup>...] --repo <dir> [--quick \| --retire-damaged]` | Read backups back and report damage |
| `prune --repo <dir> [--dry-run]` | Free the space that no backup needs |
| `rebuild-index --repo <dir>` | Write a new index from the packs |

`<backup>` is an id or its first digits, at least 4, that match one backup only. A damaged backup needs its
whole id. `--retire-damaged` takes no backup ids.

`backup` takes either `<image>` or `--disk`. `--sector-size` goes with an image only, `--exclude` with a disk
only. `<number>` and `--exclude <numbers>` are the numbers that `disks` shows; separate several partitions
with commas. The default label of a disk backup is the model of the disk.

`restore` takes either `<target>` or `--disk`. `<number>` is the one that `disks` shows. A disk needs the size and
the sector size of the original disk and stays offline afterwards. `--overwrite` is needed for every disk, also
one that looks empty. `--read-back` goes with `--disk` only: everything that was written is read again and
compared before the partition tables are written. Before the disk is changed, `restore` prints to standard error
its number, size, sector size, model, serial number, what was found on it, and whether it has the disk GUID of
the backup. See [usage](usage.md#restore-to-a-disk). On other systems than Windows, `restore --disk` fails with
status 1.

`disks` prints, for each disk, its number, size, sector size, model and serial number, and for each partition
its size, file system and BitLocker state. On other systems than Windows, `disks` and `backup --disk` fail
with status 1.

`list` also shows the computer name of a disk backup, and the number of applications that failed to prepare
for its snapshot.

## Exit status

| Status | Meaning |
|---|---|
| 0 | Success |
| 1 | Any other failure |
| 2 | Wrong usage or argument |
| 3 | Damaged or missing repository data, or no repository |
| 4 | The repository is locked |

`verify`, `prune` and `rebuild-index` finish their work and then report what they found through the status.
`prune` changes nothing if something that a backup needs cannot be used.
