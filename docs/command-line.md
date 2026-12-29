# Command line

`skugga <command> --help` shows the same. Results go to standard output; progress, warnings and errors go
to standard error. `skugga --version` prints the version.

| Command | Purpose |
|---|---|
| `init --repo <dir> [--chunk-size <bytes>]` | Create a repository in an empty or absent directory |
| `backup <image> --repo <dir> [--label <text>] [--sector-size <512\|4096>]` | Back up a raw GPT disk image |
| `restore <backup> <target> --repo <dir> [--overwrite]` | Restore a backup to an image file |
| `list --repo <dir>` | List the backups |
| `forget <backup>... --repo <dir> [--yes]` | Delete backups; their data stays until pruned |
| `verify [<backup>...] --repo <dir> [--quick \| --retire-damaged]` | Read backups back and report damage |
| `prune --repo <dir> [--dry-run]` | Free the space that no backup needs |
| `rebuild-index --repo <dir>` | Write a new index from the packs |

`<backup>` is an id or its first digits, at least 4, that match one backup only. A damaged backup needs its
whole id. `--retire-damaged` takes no backup ids.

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
