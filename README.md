<div align="center">

# skugga

**Disk image backup, written in Rust, with Windows 11 as the first target.**<br>
Deduplicated, compressed and verifiable.

[![CI](https://github.com/Erik142/skugga/actions/workflows/build.yml/badge.svg?branch=main&event=push)](https://github.com/Erik142/skugga/actions/workflows/build.yml)
[![Docs](https://github.com/Erik142/skugga/actions/workflows/docs.yml/badge.svg?branch=main)](https://erik142.github.io/skugga/)
![Status: experimental](https://img.shields.io/badge/status-experimental-orange)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

**[Documentation](https://erik142.github.io/skugga/)** ·
[Getting started](docs/getting-started.md) ·
[Project status](docs/status.md) ·
[Contributing](docs/contributing.md)

</div>

> [!CAUTION]
> **skugga is not stable and not ready for everyday use. Do not trust it with data you cannot lose.**
> Backing up a disk of a running Windows is new: tried on virtual disks on Windows Server only. The repository format may
> still change, so a later version may not read what you store today. Nothing is encrypted. There is no stable
> release.

## What works today

- **Back up a raw image of a GPT disk** into a repository, and restore it to an image file.
- **Back up the NTFS data volumes of a running Windows disk** through VSS snapshots (`backup --disk`, `disks`,
  as administrator; see [usage](docs/usage.md#back-up-a-disk-of-a-running-windows) for the limits).
- **Restore to a disk** (`restore --disk`, Windows, administrator) is built, but accepts only virtual disks of
  the test harness, so it cannot write to your disks yet.
- **Only what is used.** For a cleanly closed NTFS partition, free space is not stored.
- **Deduplication and compression.** A chunk that the repository has is not stored again (BLAKE3, zstd).
- **Verification.** Every chunk is checked before it is restored; `verify` reads backups back.
- **Maintenance.** `list`, `forget`, `prune` (two-phase, 72 hours apart) and `rebuild-index`.
- **A documented [repository format](docs/format.md)**, stored in a local directory or on a share that the
  operating system mounts.

## What does not work yet

Backing up a whole Windows system disk so that it boots, writing to a physical disk, a bootable recovery medium,
encryption, scheduling and a graphical interface. See [project status](docs/status.md).

## Quick start

Needs Rust 1.91 or newer and a C compiler (on Windows MSVC, from the Visual Studio Build Tools with the C++
workload).

```bash
git clone https://github.com/Erik142/skugga.git
```

```bash
cd skugga && cargo build --release --locked
```

With a raw GPT disk image `disk.img` (the program is `target/release/skugga`):

```bash
skugga init --repo repo
skugga backup disk.img --repo repo
skugga list --repo repo
skugga restore <backup-id> restored.img --repo repo
```

## Documentation

Read it at **[erik142.github.io/skugga](https://erik142.github.io/skugga/)**, with search, or here:

| Page | Contents |
|---|---|
| [Project status](docs/status.md) | What works, what does not, what was never tested |
| [Getting started](docs/getting-started.md) | From a build to the first restore |
| [Installation](docs/installation.md) | Requirements, build and install, uninstall |
| [Configuration](docs/configuration.md) | The few settings there are |
| [Usage](docs/usage.md) | Backup, restore, verify and free space |
| [Command line](docs/command-line.md) | Every command, option and exit status |
| [Storage and Windows](docs/storage.md) | NAS settings that matter, Windows notes |
| [Security](docs/security.md) | What is and is not protected |
| [Troubleshooting](docs/troubleshooting.md) | Messages and what to do |
| [Building and testing](docs/building.md) | Workspace, checks, fuzzing |
| [Contributing](docs/contributing.md) | Branches, commits, pull requests |
| [Architecture](docs/architecture.md), [format](docs/format.md), [test plan](docs/test-plan.md) | Design documents, including parts not built yet |

## License

Licensed under either of Apache License 2.0 ([LICENSE-APACHE](LICENSE-APACHE)) or MIT license
([LICENSE-MIT](LICENSE-MIT)) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this work by
you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or
conditions.
