# skugga user guide

skugga is experimental: the repository format may still change ([format.md](format.md)).

## Keeping a repository on a NAS

A backup is reported as successful after skugga asked the storage to write it to disk. A NAS that is told to ignore such flushes answers "done" anyway. After a power cut, a backup that was reported as successful can then be damaged, and skugga cannot detect the setting.

Check the share and the dataset that hold the repository:

| Where | Keep | Ignores flushes |
|---|---|---|
| Samba (`smb.conf`) | `strict sync = yes` (default) | `strict sync = no` ([smb.conf](https://www.samba.org/samba/docs/current/man-html/smb.conf.5.html)) |
| ZFS dataset | `sync=standard` | `sync=disabled` ([zfsprops](https://openzfs.github.io/openzfs-docs/man/master/7/zfsprops.7.html)) |

On TrueNAS, do not assume that the SMB share and its dataset have the defaults; check them. A drive that reports data as written while it is still in its cache has the same effect.

With the settings that honour flushes, a power cut on the NAS is expected to cost at most the newest backup. This has not been tested, on a NAS or elsewhere.

`verify` reads the stored data and reports damage.

## Using Windows

| You see | Meaning |
|---|---|
| `warning: names not durable: ...` | The storage does not let skugga flush directories, so a power cut can undo what was just done. In tests, a share that a Windows Server machine opened on itself answered like this |
| Restore to an image file on a share fails | Not supported from Windows. Restore to a file on a local NTFS disk. The existing file, if any, is unchanged |
| `another program has it open` | A virus scanner or another program held a repository file for too long (10 s for one file). The text also appears for missing permissions, with "access denied" |
| Restore or backup refuses a path | Devices (`\\.\...`, `NUL`, `CON`, `COM1`, ...) and alternate data streams (`file:name`) are not accepted as image or target |
| `Unsupported` for a restore target | Its file system does not identify files. Use NTFS |
| A storage error for a restore to an image file with a repository on FAT or exFAT, or for a backup of an image that is on FAT or exFAT too | Expected from how files are identified, not tried. Use NTFS. An image on NTFS can be backed up to such a repository |

skugga does not set access control lists: those of the repository directory or share decide who can read your backups. Backups are not encrypted, and write access to a repository amounts to administrator rights on every machine restored from it ([format.md](format.md) section 11).

## Not verified

Real NAS devices, Samba, sharing one repository between Windows and macOS or Linux, interrupted network connections, Windows 11, and power loss. See the [test plan](test-plan.md) sections 8 to 10.
