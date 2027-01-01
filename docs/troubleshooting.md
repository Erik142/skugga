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
| `disk N has ...; it is overwritten only if that is requested` | Every disk needs `--overwrite`. Check the number first: the content of the disk is lost |
| `disk N may not be written: ...` | The write guard refused the disk; nothing was written. Today every disk that is not a virtual disk of the test harness is refused |
| `the disk has ... bytes, but that of the backup ...`, or `... sectors of ... bytes ...` | A restore to a disk needs the same size and logical sector size as the original |
| `another restore uses disk N` | Wait for the other restore to end |
| `opening disk N needs administrator rights` | Run `restore --disk` as administrator |
| `the target is incomplete` | The restore failed after it began to write. A disk stays offline and has no primary partition table, or only part of it. Remove the cause and repeat with `--overwrite` |
| `reading the target back at offset N failed` | The disk could not be read, or holds other content than what was written. No partition table was written. Check the disk |
| `nothing was written, but the disk could not be brought online again` | Bring the disk online in Disk Management. The cause of the failed restore follows the message |
| A restored disk is offline, or its volumes do not show | Expected. Bring it online in Disk Management. Disconnect the original disk first if it is attached to the same Windows, because Windows changes the identity of a duplicate |
| The restored image differs from the source | Expected: free space, space outside partitions and the reserved partition are not stored and read as zeros |
| `warning: names not durable: ...` (Windows) | The storage does not let skugga flush directories, so a power cut can undo what was just done. In tests, a share that a Windows Server machine opened on itself answered like this |
| `... stage privileges, which needs administrator rights` | Run `disks` and `backup --disk` as administrator |
| `partition N is not supported by this version: ...` | Only NTFS data volumes are stored. Leave the partition out with `--exclude N` |
| `partition N is encrypted with BitLocker` | Unlock the volume, wait until encryption or decryption has ended, or leave it out with `--exclude N` (`--disk` only) |
| `the repository is on a volume that is to be stored` | Use a repository on another volume |
| `Windows does not say on which volume the repository is` | Also the answer for a repository on Storage Spaces. Use another place |
| `the snapshot failed at stage ... (code ...)` | No backup was made. Check that the VSS service is not disabled and that there is room for shadow storage. `0x800705b4` means that a step took over 120 s |
| `the snapshot is gone` | Windows removed the snapshot during the run, for example because its storage was full. Make more room and run again |
| Restore to an image file on a share fails (Windows) | Not supported. Restore to a file on a local NTFS disk. An existing file is unchanged |
| `another program has it open` (Windows) | A virus scanner or another program held a repository file for too long. The text also appears for missing permissions, with "access denied" |
| A path is refused (Windows) | Devices (`\\.\...`, `NUL`, `CON`, `COM1`, ...) and alternate data streams (`file:name`) are not accepted as image or target |
| `not supported by this version: restoring to a file system that does not identify its files` (Windows) | Use NTFS for the target |
| Storage errors with FAT or exFAT (Windows) | A restore to a file with the repository there, or a backup of an image there into a repository there, is expected to fail (not tried). Use NTFS |

Anything else: [open an issue](https://github.com/Erik142/skugga/issues). Do not attach repositories or
images; they hold your data.
