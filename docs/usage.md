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

## Restore

```bash
skugga restore 52889a6e restored.img --repo repo
```

- The target is a regular file. Devices and links are refused.
- An existing file is only replaced with `--overwrite`, and its content is lost even if the restore fails.
- The backup is checked before the target is touched.
- After an error that says the target is incomplete, repeat with `--overwrite`.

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
