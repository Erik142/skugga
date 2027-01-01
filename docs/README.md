# skugga

skugga backs up disks into a deduplicated, compressed repository and restores them. It is written in
Rust. Windows 11 is the first target.

> **Experimental. Not ready for everyday use.** It works on disk image files and, as a first and unreliably
> tested step, on the NTFS data volumes of a running Windows disk. The repository format may still change,
> and nothing is encrypted. Read [project status](status.md) before you use it.

## How it works

1. `init` creates a repository: a directory, local or on a mounted share.
2. `backup` reads a raw image of a GPT disk, or on Windows a disk through VSS snapshots, cuts the used parts into chunks, and stores each chunk that
   the repository does not have yet.
3. `restore` writes a backup into a new image file and checks every chunk on the way.
4. `verify`, `forget` and `prune` check the repository and free space.

## Where to go next

| You want to | Read |
|---|---|
| know whether it fits you | [Project status](status.md) |
| try it | [Getting started](getting-started.md) |
| look up a command or an exit status | [Command line](command-line.md) |
| keep a repository on a NAS | [Storage and Windows](storage.md) |
| know what it protects against | [Security](security.md) |
| change the code | [Building and testing](building.md) and [Contributing](contributing.md) |
