# Troubleshooting

| Message or symptom | What it means and what to do |
|---|---|
| `the directory does not contain a repository` | Check `--repo`. An unmounted share looks like this too |
| `the target exists` | Choose another name, or pass `--overwrite` to lose the old content |
| `no backup has an id that starts like this` | Run `list` |
| `deleting backups needs a confirmation` | There is no terminal. Pass `--yes` to `forget` |
| Exit status 4 | Another run holds the repository. Wait for it to end |
| `verify` reports `damaged` | Run `verify --retire-damaged` first, then back up again from a source that still has the data |
| An index file is damaged or lost | `rebuild-index` |
| `prune` frees nothing | Packs are deleted by a second run at least 72 hours after they were marked |
| The restored image differs from the source | Expected: free space, space outside partitions and the reserved partition are not stored and read as zeros |
| `warning: names not durable: ...` (Windows) | The storage does not let skugga flush directories, so a power cut can undo what was just done. In tests, a share that a Windows Server machine opened on itself answered like this |
| Restore to an image file on a share fails (Windows) | Not supported. Restore to a file on a local NTFS disk. An existing file is unchanged |
| `another program has it open` (Windows) | A virus scanner or another program held a repository file for too long. The text also appears for missing permissions, with "access denied" |
| A path is refused (Windows) | Devices (`\\.\...`, `NUL`, `CON`, `COM1`, ...) and alternate data streams (`file:name`) are not accepted as image or target |
| `not supported by this version: restoring to a file system that does not identify its files` (Windows) | Use NTFS for the target |
| Storage errors with FAT or exFAT (Windows) | A restore to a file with the repository there, or a backup of an image there into a repository there, is expected to fail (not tried). Use NTFS |

Anything else: [open an issue](https://github.com/Erik142/skugga/issues). Do not attach repositories or
images; they hold your data.
