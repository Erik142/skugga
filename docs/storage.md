# Storage and Windows

skugga is experimental: the repository format may still change ([format](format.md)).

## Keeping a repository on a NAS

A backup is reported as successful after skugga asked the storage to write it to disk. A NAS that is told
to ignore such flushes answers "done" anyway. After a power cut, a backup that was reported as successful
can then be damaged, and skugga cannot detect the setting.

Check the share and the dataset that hold the repository:

| Where | Keep | Ignores flushes |
|---|---|---|
| Samba (`smb.conf`) | `strict sync = yes` (default) | `strict sync = no` ([smb.conf](https://www.samba.org/samba/docs/current/man-html/smb.conf.5.html)) |
| ZFS dataset | `sync=standard` | `sync=disabled` ([zfsprops](https://openzfs.github.io/openzfs-docs/man/master/7/zfsprops.7.html)) |

On TrueNAS, do not assume that the SMB share and its dataset have the defaults; check them. A drive that
reports data as written while it is still in its cache has the same effect.

With the settings that honour flushes, a power cut on the NAS is expected to cost at most the newest
backup. This has not been tested, on a NAS or elsewhere.

`verify` reads the stored data and reports damage.

## Using Windows

- A share that does not let skugga flush directories gives the warning `names not durable`.
- Restoring to an image file on a share is not supported from Windows. Restore to a local NTFS disk.
- Use NTFS. File systems without file identities, such as FAT and exFAT, are expected to cause errors.
- skugga does not set access control lists.

See [troubleshooting](troubleshooting.md) for the messages. What was never tested is in
[project status](status.md).
