# Configuration

skugga has no configuration file and reads no environment variables of its own. Everything is an option of
a [command](command-line.md).

## Set when a repository is created

| Setting | Option | Values | Default |
|---|---|---|---|
| Chunk size | `init --chunk-size` | Bytes, a power of two from 65536 to 4194304 | 262144 (256 KiB) |

It cannot be changed later. Smaller chunks find more duplicates and make the index larger; the measurements
are in the [format](format.md), made on synthetic data.

`repo.cfg` in the repository holds these settings in binary form. Do not edit it.

## Set for each backup

| Setting | Option | Default |
|---|---|---|
| Label shown by `list` | `--label` | The file name of the image, or the model of the disk |
| Partitions to leave out of a disk backup | `--exclude` | None |
| Sector size of the image | `--sector-size 512` or `4096` | Detected; only needed if that fails |

## Where the repository is

Every command takes `--repo <directory>`. It can be a local directory or one on a share mounted by the
operating system (a UNC path on Windows). For a NAS, read [storage and Windows](storage.md).

## Who can read it

On macOS and Linux, skugga creates directories with mode 0700 and files with 0600. An existing empty
directory that you pass to `init` keeps its own permissions, so restrict it yourself. On
Windows and on a share, the access control lists of the directory or share decide; skugga does not set
them. See [security](security.md).
