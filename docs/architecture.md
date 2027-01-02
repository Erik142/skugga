# skugga engine architecture (part 1)

This is a design document: parts of it are not built. See [project status](status.md).

Status: approved. Companions: [format.md](format.md), [test-plan.md](test-plan.md), [milestone 1 spec](https://github.com/Erik142/skugga/blob/main/reqs/repository-core.md).

Claims are tagged **[V]** (checked against the linked source on 2026-12-23, or shown by the CI run whose number follows) or **[U]** (believed, not verified; the test plan says where it gets proven). Untagged text is a design decision.

## 1. Scope and environment

Part 1 is a library, a minimal CLI and a WinPE restore medium. The service, scheduler and GUI are out; see [GUI design](gui.md).

The engine is built portable first, then given its Windows backend:

| Milestone | Content |
|---|---|
| M1 | Repository core |
| M2 | Portable engine on raw disk image files (macOS, Linux; no Windows): backup, restore, incremental runs, verify, prune, CLI, GPT and NTFS `$Bitmap` parsing in pure Rust. No ext4 or LVM. Early in M2, a throwaway VSS spike in the Windows VM |
| M3 | Windows backend: VSS, NTFS data volume on VHDX (back up, restore, incremental), chkdsk, write guard, Windows and SMB durability and lock behaviour. The format freezes at the end |
| M4 | Full GPT system disk with boot test |
| M5 | Direct and repeat clone |
| M6 | WinPE restore medium |

| Machine | Role |
|---|---|
| Mac (arm64, Rust 1.91.1) | Development, portable core, milestone 1 and 2 tests. macOS is not covered by CI or releases |
| GitHub runners | CI for Windows (Windows Server) and Linux x86_64; the VSS spike ran there |
| Linux arm64 VM on the Mac (to be made) | Linux tests |
| Rented x86_64 Linux host with KVM | Runs the Windows VM, the boot-test VMs (OVMF, swtpm, emulated AHCI/NVMe) and Samba, driven over SSH from the Mac. Rented for a test run and deleted after it; renting needs the user's approval each time. Not rented yet |
| Windows 11 x86_64 VM on the rented host | From M3, Windows tests that a runner cannot do, only on VHDX files created inside the VM |
| UTM/QEMU emulation on the Mac | Slow fallback for a boot check |

Boot tests use KVM, not Hyper-V. Windows is still the first target platform, but M2 needs no Windows apart from the spike. Windows never runs the tool on bare metal during development.

## 2. Workspace

```
crates/
  skugga-format     byte layouts, encode/parse, GPT parser. No I/O, no OS code, no unsafe
  skugga-os         the calls std does not offer (macOS fsync fallback and ACL removal; Windows
                    file identity, link count, change time, volume kind, sparse flag; disk, volume,
                    share and access-right queries, volume bitmap and dirty flag, computer name,
                    taking a disk offline or online, rereading its partition table, the lock of a disk
                    that is restored). With skugga-windows, the only unsafe in the product code
  skugga-guard      (M3) the only way to a disk that may be written: decision, ledger reader, facts
                    about disks and places (section 9). No unsafe; depends on skugga-os and thiserror
  skugga-repo       Storage trait, packs, index, commit, locks, (M2) prune
  skugga-engine     traits below, pipeline, backup/restore/clone/verify, raw image files, NTFS parser
  skugga-windows    (M3) the disks of a running Windows as the source of a backup: VSS and the
                    BitLocker state through a C++ shim (shim/, MSVC only), reading disks and
                    snapshots. Also the guarded disk as the target of a restore. Empty on other
                    systems
  skugga-cli        thin binary, no backup logic
fuzz/               cargo-fuzz targets
tools/              VM harness and recovery medium build scripts
```

Dependencies point one way: `cli -> windows -> engine -> repo -> format`; `cli` also uses `engine` directly, and depends on `windows` on Windows only. `windows` uses `os`, and `guard` to find the volumes that hold the repository and to authorise the target of a restore. Milestone 1 creates only `format`, `repo` and `fuzz`; M2 adds `engine` and `cli`; M3 adds `guard` and `windows`. `guard -> os`; it is not part of `engine`, because the VHDX harness of `skugga-repo` needs its function and ledger, and the engine depends on the repository. It also stays free of C code, and one small crate is what a security review has to cover. `skugga-repo` uses it in its tests only. The GPT and NTFS parsers are portable. The GPT parser is in `format`, because parsing a manifest compares the stored tables with the streams; the NTFS parser is in `engine`. A later Linux backend is a sibling of `skugga-windows`.

## 3. Traits (signatures are indicative)

| Trait | Operations | Implementations |
|---|---|---|
| `BlockSource` | `size`, `read_at(offset, buf)`, `check_unchanged`, `provenance`, `expect_outside` | memory, raw image file (M2); a disk whose volumes are read from their snapshots (M3) |
| `BlockTarget` | `expect_outside`, `reserve`, `release`, `prepare(geometry)`, `write_at`, `write_zeros`, `flush`, `keeps_old_content`, `erased_to_read_back`, `read_back` | raw image file (M2, regular files only); a disk, through the engine's adapter over `TargetDisk` |
| `TargetDisk` | `describe`, `take_offline`, `bring_online`, `read_at`, `write_at`, `flush` | fake, `WindowsTarget` (M3, guarded disk, section 9) |
| `SourceDisk` | `describe`, `read_at`, `expect_outside(volumes, repository)` | fake, `WindowsDisk` (M3) |
| `SnapshotProvider` | `session() -> Box<dyn SnapshotSession>` | fake, `VssSnapshots` (M3) |
| `SnapshotSession` | one method for each VSS step (`initialize` to `complete`); dropping it releases everything | fake, VSS (M3) |
| `SnapshotDevice` | `size`, `read_at`, `volume_state`, `bitmap(first_cluster, max_len)` | fake, snapshot device (M3) |
| `Clock` | `now`, `sleep`; limits the snapshot steps | `SystemClock`, fake |
| `Storage` | `start_operation`, `create_tmp`, `publish(tmp, final)`, `sync_published`, `sync_names`, `lacks_durable_names`, `open_read`, `list`, `list_irregular`, `is_irregular`, `has_manifest_directory`, `len`, `modified`, `remove`, `clear_tmp`, `lock` | local directory (also UNC paths), fault-injecting wrapper |

The caller of a disk backup passes the `SnapshotProvider` in (`DiskBackup::snapshots`). This is the test seam: tests use a fake, or wrap the real provider to act while the snapshot exists. The CLI always passes `VssSnapshots` and has no option for another one.

Which bytes of a partition are used is not a trait. For an image it is the type `Allocation`: everything, or what the NTFS `$Bitmap` says. A disk backup does not use that type: it asks the snapshot device for the Windows volume bitmap in pieces of 4 KiB (`SnapshotDevice::bitmap`) and refuses an answer that does not fit the question.

`BlockSource` is `Sync`: a backup calls `read_at` from several threads at once (section 5), and a source has to serve these calls in parallel to be read faster. Windows works through the requests on one synchronous handle one after the other, so a disk source needs a handle for each request or overlapped I/O (`skugga-windows` opens 4 handles for the disk and for each snapshot); an image file on Windows has one handle and gains nothing. `BlockSource` also says what a backup records about its origin and whether it changed; no method has a default. `backup` and `restore` themselves call `expect_outside` with the repository directory, so a caller cannot forget it.

`BlockTarget` is written from scratch, and read only to read back what was written. `prepare` gets the size and sector size of the disk, refuses a target that does not fit, and only then removes the old content or creates the target. An error from it means that the target is as it was, unless it is `IncompleteTarget`. A target can still hold old content afterwards, so zero chunks are passed to `write_zeros`. A file is made empty and then given its length, so it leaves them as holes, which take no space where the file system supports sparse files. Unused chunks are skipped. A disk keeps its old content (`keeps_old_content`): see section 4.

`sync_names` makes the names of published and removed files durable by flushing each directory above them, the inner ones first and the repository directory last. On Windows, a directory is opened with write access and backup semantics for this (section 7). `lacks_durable_names` tells that a flush was not offered. `modified` tells when a file was last written, by the clock of the storage. The handle of a lock has `confirm` (write and flush), `check` (a query that writes nothing) and `modified`, the last because the lock files have no name in this trait: right after a write to the writer lock file, its time is the time now.

`Storage` is deliberately small: SMB is reached through the operating system's own client as a UNC path, so no SMB library is needed.

## 4. Data flow

**Backup from a raw image (M2).** Parse the GPT, find used clusters of NTFS partitions by parsing `$Bitmap` from the image, and read other content in full. No snapshot or volume lock is involved, so the image must not change during the run. Both parsers treat their input as untrusted and are fuzzed.

`$Bitmap` is only used if nothing speaks against it. Otherwise the whole partition counts as used and the reason is reported (the *fallback*): the backup gets larger, but loses nothing. A failed read is an error, never a fallback. The fallback applies if:
- the partition type is not Basic Data or Windows Recovery, or the partition has the label of a Linux md (1.2) or LVM member, because NTFS metadata can then be intact while the partition holds other data too;
- the metadata that leads to `$Bitmap` is damaged, contradicts itself or uses a feature that the parser does not know, or `$Bitmap` marks clusters as unused that hold the boot sector, `$MFT` or itself;
- the volume was not closed cleanly, because `$Bitmap` can then lack clusters that are in use. A volume is clean only if its dirty flag and its "chkdsk underway" flag are clear and `$LogFile` is either empty (every byte 0xFF) or has two valid restart pages, of which the newer one (both, if neither is newer) has log version 1.1 and either no client in use or the clean flag. Hibernation and fast startup are recognised by log version 2.0 or by the missing clean flag; `hiberfil.sys` is not examined. This is stricter than ntfs-3g, which accepts one valid restart page. That Windows always leaves one of these signs is **[U]** (M3).

**Backup of a disk on Windows (M3, `backup --disk`).** The disk must be online and have a GPT. Its tables are read from the disk, and every partition is decided before there is a snapshot:

| Partition | What M3 does | Consistency recorded |
|---|---|---|
| Basic Data with NTFS, in a volume of exactly the place of the partition | One VSS snapshot set for all; bitmap read **from the snapshot device**, not the live volume | `vss` |
| Microsoft reserved | Recorded, content skipped; a warning if it is over 128 MiB or starts like a file system | n/a |
| Excluded with `--exclude` | Recorded, content skipped, named in the report | n/a |
| Anything else: EFI, Recovery, Linux, FAT, exFAT, ReFS, no volume, a dynamic disk, a storage pool, a volume over several disks | Refused, naming the partition and `--exclude`, without a snapshot | - |

A locked BitLocker volume, or one being encrypted or decrypted, is refused with `EncryptedVolume` unless excluded (section 11). An exclusion of a number that the table does not have, or that leaves nothing to store, is `InvalidArgument`. So are a disk that is offline and a repository on a volume that is to be stored.

Then: chunk, hash, skip known chunks, compress, pack, index. Before the manifest is committed, the partition tables and the places of the volumes must be as they were, each snapshot must still exist, and `BackupComplete` must succeed. The snapshots are released before the call returns. A snapshot of another length than its partition is refused (`Unsupported`), which is only known after the snapshot.

The repository check follows the repository path to all volumes that hold it, through links, mount points, drive letters, virtual disks (to the volume of the backing file) and shares that this computer has under the same name. It also follows the links inside the repository (section 9). A repository on a disk of Storage Spaces is refused, because Windows does not say there on which disks it lies. **Limit:** a path that leads back to this computer through a share name that this computer does not have, for example a DFS path, counts as another computer and is accepted. The check runs once, before the snapshot.

Design for M4, not built: Recovery (NTFS) is read with the volume locked (`locked`), EFI (FAT32) locked or read twice with both reads equal (`locked` or `stable-read`), and an unknown file system locked.

Details that are easy to miss:
- The bitmap is a point-in-time structure and can be stale immediately on a live volume **[V]** ([docs](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_get_volume_bitmap)), hence the snapshot device. The ioctl works on a snapshot device, and its bitmap stays as it was while the live volume is written to **[V]** (spike, below).
- NTFS keeps a backup boot sector in the last sector of the partition, outside the cluster range **[V]**. A snapshot device gives it only after `FSCTL_ALLOW_EXTENDED_DASD_IO` **[V]**. Everything after the last whole cluster is always treated as used.
- `pagefile.sys`, `hiberfil.sys`, `swapfile.sys` and VSS diff-area files are allocated clusters but worthless. Their extents are omitted (restored as zeros) and listed in the manifest. A zero-filled `hiberfil.sys` must not trigger a resume attempt **[U]** (M4 boot test). M2 and M3 store them; omission arrives in M4.

**Restore to a raw image (M2; Windows since M3).** The target is a regular file (section 9). The steps, in this order:

1. Open the target without changing it, lock it against other restores (section 9), and take the shared readers lock, which keeps packs from being removed until the end.
2. Check the backup: the manifest keeps all rules of the format, including that its tables describe its streams; every region map is valid; every blob is indexed with the length of its chunk, in a pack that exists with the right length. The content of data blobs is not read. After these checks, which can take long, the readers lock is checked (section 7); if it is lost, the restore returns `Storage` with the target unchanged.
3. Flush the directory, and an existing file too, so that a file system that cannot flush is refused before anything changes. Discard the old content or create the file, then set its length. After creating it, its directory is flushed again. On Windows, the file is marked sparse before its length is set.
4. Write the data chunks, each only after its content matched its id, and the zero chunks. Flush. For each part of the disk that is planned together (section 5), the zero chunks come first, then the data chunks in the order in which the packs hold them, not in disk order. A chunk that could not be read together with its neighbours, or is damaged, is read once more alone, with all copies of its blob. The first failure in this order ends the restore.
5. Write the backup table, flush, write the primary table, flush. Each flush also checks that the path still leads to the written file, and that the file has one name and the right length. Only then report success.

Up to the end of step 2, any failure or cancel leaves the target as it was, so a damaged backup never costs an existing file. After that, a failure is reported as `IncompleteTarget` (section 6), and the file stays: the tool never deletes a target. Until step 5 it has no valid table. An interruption between the two table writes can leave a valid backup table, but no primary one. Once step 5 has begun, a cancel has no effect. Repeating the restore with overwriting completes it.

**Restore to a disk (M3, `restore --disk`).** The content and the checks of the backup are the code of the restore to a file; only the target differs. The target has the size and the logical sector size of the original disk; any other disk is refused with `InvalidArgument`. The steps, in this order:

| Phase | Steps | State after a failure, a cancel or a kill in it |
|---|---|---|
| 1 Checks | Authorise the disk (guard and lock, section 9). Open the backup and take the readers lock. Compare size and sector size. Read what is on the disk. Refuse without `--overwrite`. Refuse if a pack is a link. Report the disk to the caller. Check the backup (step 2 above) | Content unchanged; disk as online as before |
| 2 Offline | Take the disk offline; look up each needed pack again; check the readers lock and for a cancel | Content unchanged. Online again if it was online, except after a kill |
| 3 Content | Zeros to sectors 0 and 1 in the first write, then to the rest of the first and last MiB; flush. Zeros to the ends of each partition without content. Data and zero chunks; flush. Read back, if requested | No valid primary table; no valid backup table once the erasure was flushed; offline |
| 4 Tables | Backup table, flush, primary table, flush | No valid primary table, or complete; offline |

- A link in place of a pack file is refused with `InvalidArgument`, which names the pack, wherever the link leads and whatever backup needs the pack. All packs that the index lists are checked, also those behind a linked directory. The guard does not see such a link (section 9), and the restore would overwrite the pack if it is on the target.
- The second look for the packs notices one that was deleted or changed, or whose link stopped leading to it, since the checks began, which can be long before. It then ends the restore before the first write. It does **not** protect packs on the target: right after the disk was taken offline, Windows can still answer for a file on it **[V]** (run 53218933986, where a restore overwrote a linked pack because of that).
- If taking the disk offline fails, it can be offline all the same. A disk that was online is then brought online again, or the error is `LeftOffline`. Not so if the guard refused, which leaves the disk as it was.
- From the first write on, the disk stays offline, whatever the result. Nothing brings a restored disk online; that is left to the user.
- A failure in phase 1 or 2 returns the plain error. If the disk then cannot be brought online again, it is `LeftOffline`, which wraps the error. From the first write on, a failure is `IncompleteTarget`, also one of the first write itself, unless the guard refused that write. Once phase 4 has begun, a cancel has no effect.
- A disk has no empty state, so old content stays where nothing is written: in unused chunks and in the middle of a partition without content. The first and last MiB of each partition without content (all of it if it is not longer than 2 MiB) are filled with zeros, so that no old file system is found there.
- Reading back (`--read-back`) reads past the cache of Windows and compares, before the tables are written: data chunks by their id, and zero chunks, the cleared ends and what of the first and last MiB lies in no stored partition against zeros. The tables themselves are written afterwards and are not read back. A difference ends the restore with `Target`, and no table is written.
- Repeating an interrupted restore with `--overwrite` completes it.

A larger target, with the backup table moved to the new end, is M4 and not built. Partitions are not resized.

**Clone.** The same source side, writing straight to the target with no repository.

**Repeat clone, no driver.** The target is the only trustworthy record of its own content: it may have been booted or modified since. For each used chunk: read source, read target, compare, write only on difference. Reads are full, writes are only the changes. This is a comparison rather than the hashing named in the brief; it needs no state and cannot be fooled by a stale hash map. A saved hash map that skips target reads is a possible later option if M5 measurements show the read cost matters. The target GPT is erased first and written last, so an interrupted repeat clone leaves the target unusable until rerun: **a clone is not a backup**.

**Disk identity.** The clone keeps all GPT GUIDs, because the boot configuration refers to the disk by identity. Microsoft documents that Windows rewrites the signature of a duplicate disk attached to the source system, and that the copy then fails to boot **[V]** for signatures ([Disk2vhd](https://learn.microsoft.com/en-us/sysinternals/downloads/disk2vhd)); the same for GPT disk GUIDs is **[U]**. So the engine sets the target offline *before* the GPT is written and leaves it offline, and the CLI tells the user to disconnect one disk before booting.

## 5. Pipeline

```
planner (1) -> [bounded] -> readers (4) -> [bounded] -> workers (N = cores) -> [bounded] -> pack writer (1) -> Storage
                            1 MiB requests             zero test, hash, dedup, zstd
```

- Plain threads and bounded `crossbeam-channel` queues; no async runtime. Work is CPU and blocking file I/O, and the service in part 2 can wrap it.
- The planner is the calling thread. It reads which units are used, cuts the used chunks into requests, and reports progress. A request covers consecutive chunks with used units in one region, up to 1 MiB, or one chunk if chunks are larger. Chunks without used units are never read. Both numbers are constants.
- Four requests are in flight because an SSD that gets one at a time waits most of the time. The repository still has one writer, so a mechanical disk there does not have to seek more.
- Buffers come from a fixed pool (two for each worker and one for each reader, as long as a request), so memory is `pool + index`. Target: at most 512 MiB plus 64 bytes per indexed chunk (256 MiB per TiB of unique data at 256 KiB chunks).
- Chunks finish out of order; each carries its (stream, region, slot), so results do not depend on thread timing. A shared "in flight" set stops two workers storing the same chunk.
- After an error of the source, no later request starts, but all earlier ones are still read: the error that comes first in the order of the source is returned, as if one thread had read everything. If a request of several chunks fails, its chunks are read again one by one, and `Source` has the start of the first that fails. If all of them can be read now, the backup fails all the same, with the first error and the start of the request.
- That makes a source error count only when all earlier requests are done. Of a source error, an error of the repository and a cancel, the first in time is returned. An error of the repository closes the queues. After it or a cancel, each reader starts at most one more read. All threads are joined before the call returns.

Backup of an image file of 6 GiB with 256 KiB chunks and 10 workers, median and range of 5 runs:

| Run | One read at a time (90d3d7e) | 4 requests in flight |
|---|---|---|
| First backup | 6.55 s (6.52 to 6.61) | 3.08 s (2.84 to 3.15) |
| Nothing changed | 5.43 s (5.32 to 5.69) | 1.23 s (1.22 to 1.25) |

Apple M1 Max (32 GiB, macOS 27.2.1), image and repository on the internal SSD, 2026-12-31. The image holds program files. The source was read past the page cache (`F_NOCACHE`, read-ahead off). Not measured: Windows, and a repository on a mechanical disk, where writing can be what limits a first backup.

A restore and a verification read with other threads (`read_ahead` in `skugga-repo`), because a repository on a hard disk is slow to seek and everything else is fast:

```
reader (1) -> decoders (at most 4) -> calling thread -> BlockTarget, or the findings of verify
              zstd, check of the id    in the order of the requests
```

- One read spans at most 4 MiB, with gaps of at most 1 MiB, and at most 16 MiB once decoded.
- What is read ahead takes at most 128 MiB, counted as the bytes read and those decoded from them.
- For a restore, more readers were measured and gained nothing.
- If a read fails, each of its records is read again alone, because a gap or a neighbour can be the cause.

A restore:

- It plans 16 region maps at a time (4 GiB of the disk with 256 KiB chunks), so the plan stays small whatever the size of the disk. The data chunks of these are sorted by pack and position. The calling thread reads the maps after everything planned before was written.
- A chunk that is needed several times is read once for each plan. One that cannot be used is looked for in all its copies.
- Only the calling thread uses the target and the progress sink, so `BlockTarget::write_at` can stay `&mut self`. More writers were measured and gained nothing.
- The calling thread counts the chunks that it wrote. Without all of them there are no partition tables, also if a thread panicked.

Restore of an image of 2 GiB, mean and range of 3 runs:

| Backup | One chunk at a time (90d3d7e) | In the order of the packs |
|---|---|---|
| First backup | 38.6 s (38.4 to 38.9) | 13.1 s (12.7 to 13.4) |
| After 30 incremental runs | 44.4 s (44.1 to 45.0) | 19.5 s (19.3 to 19.6) |

Windows PC with 16 threads, repository on a SATA hard disk, target image on an SSD, nothing cached, 2026-12-31. Only reading all packs takes 12.1 s and 18.9 s, so the hard disk is still the limit. Not measured: a repository on an SSD, and a disk as the target.

A verification:

- It follows the order of the index, which is that of the packs, and plans each request when it is due, so the plan does not grow with the repository. Everything before the data blobs, such as pack directories and region maps, is read by the calling thread alone.
- A record that was read, but is bad, is not read again, so that a disk or cable that returns wrong data now and then is noticed. A read that fails once and then succeeds is not reported.
- The copies to read are counted first. If not all were checked, it panics rather than give a report, because that would call them intact.

Verification of 1.03 GB as stored (4 GiB of program files, 256 KiB chunks), median and range of 5 runs:

| One blob at a time (eb74a99) | Read ahead |
|---|---|
| 5.39 s (5.35 to 5.45) | 1.38 s (1.38 to 1.44) |

Apple M1 Max, repository on the internal SSD and in the page cache, 2026-12-31. Not measured: a repository on a hard disk, which will be the limit there.

## 6. Public API: progress, cancel, errors

- Backup and restore take `&dyn ProgressSink` and `&CancelToken`; verify, prune and the rebuild of the index take a `CancelToken` only. Progress carries phase (a restore: check, write, and read back if requested), bytes done, bytes total and new bytes stored. Sinks must not block; events are rate-limited to 10 per second.
- A backup checks for a cancel before each request to the source and for each blob it stores, a restore for each chunk and before each read ahead. A verification checks for each blob and before each read ahead. Each returns `Error::Cancelled`, and a cancelled backup never creates a manifest. A cancel does not end a snapshot step that is running; it takes effect when the step returns or times out. A blocked SMB call can delay it. Cancelling the blocked call itself is not built yet ([windows-storage](https://github.com/Erik142/skugga/blob/main/reqs/windows-storage.md) FR-14).
- `Error` is a matchable enum: `InvalidArgument`, `NotEmpty`, `NotARepository`, `Cancelled`, `Locked`, `Unsupported{what}`, `UnsupportedPartition{partition, what}`, `InvalidTable{table, detail}` (the partition table of the source), `Corrupt{object, detail}`, `Foreign{object}` (the file belongs to another repository), `Missing{object}`, `StorageFull`, `Storage{op, source}`, `Source{offset, source}`, `Target{op, source}` (`op` names the step that failed: examining, opening, locking, creating, discarding, setting the length, writing, flushing, taking offline, erasing or reading back, with the offset for writing, erasing and reading back), `GuardRefused{disk, reason}` (the write guard refused the disk, which was not written), `LeftOffline{source}` (a restore wrote nothing, but could not bring the disk online again, also after taking it offline failed), `IncompleteTarget{source}`, `Snapshot{stage, code}`, `EncryptedVolume{partition}`, `Unverified{backup, source}` (the backup exists, but flushing it or reading it back failed), `PartlyForgotten{forgotten, source}` (deleting manifests failed after some were gone), `PruneStopped{object, backup, remedy, source}` (nothing was pruned, because this object cannot be used). No strings to parse, no panics on bad input.
- `Snapshot` has the stage `privileges`, `initialize`, `gather metadata`, `start set`, `add volumes`, `prepare`, `writer status`, `create`, `open`, `look for the snapshot` or `complete`, and the code of Windows. `privileges` is no step of VSS: it is what a denied open of the disk becomes, and its message says that administrator rights are needed. A snapshot that is gone at the end of a run is `Source`.
- The engine does not depend on the guard: `skugga-windows` turns a refusal of `skugga-guard` into `GuardRefused` with the reason as text. A disk that does not exist, or that another restore uses, is `InvalidArgument`. `InvalidArgument{detail}` holds a `Cow<'static, str>`, so that it can name values.
- `IncompleteTarget` wraps the cause of every failure of a restore after the target was first modified, also `Cancelled`. Any other error of a restore means that the content of the target is as it was; after `LeftOffline`, a disk that was online is offline. The exit code is that of the cause.
- `remedy` of `PruneStopped` depends on the cause: rebuild the index for an unusable index or a blob that no index lists; use a newer version for an object that needs one; restore access for a file that cannot be read; replace a link by what it leads to; move out a file of another repository; back up the source again, or else forget the backup, for a pack that is missing or has the wrong length; forget the backup otherwise. The last is not suggested for a manifest that may be intact, because forget would refuse it.
- `InvalidArgument` also covers a source that is not a regular file (device, FIFO, socket, directory). It is refused before anything is read from it. It also covers an image inside the repository directory, because starting a session empties `tmp/` and would delete an image there. The paths are compared with links resolved, and the open file is compared by identity, since a mount or `/dev/stdin` hides the real path: on Unix with the entries of `tmp/` by device and inode, on Windows with every file of the repository (below).
- A file identity on Windows is the volume serial number and the 128-bit file id, read from an open handle. A refused query (error 1, 50, 87 or 124) and an id of all zeros or all ones count as no identity. Two shares of one directory and its local path gave the same identity on NTFS **[V]** (run 52310072137).
- The Windows comparison of a source opens each file of the repository, and the CLI does it twice for one backup (before the session and in `backup`). Its cost over SMB is not measured. FAT and exFAT are believed to have no file ids **[U]**. If the repository is on such a file system: an image that has an id is taken for none of the files without one, so it can be backed up; an image without an id is refused with `Storage`, unless every file of the repository has one; and a restore to a file always fails with `Storage`, because it writes. Any other failure to examine a file of the repository, such as a lost share, is `Storage` for all of them. If one path to a file gave an id and another gave none, a source image could not be recognised by identity that way.
- CLI exit codes: 0 success; 1 other failure (also `GuardRefused`); 2 wrong usage or argument (also `init` on a directory that is not empty or on something else than a directory); 3 damaged or missing repository data; 4 repository locked. Errors that wrap another one have the code of the cause.
- `verify`, `prune` and `rebuild-index` finish their work and then exit with 3 if they reported damage, or with 1 if they only reported files that could not be read, could not be deleted, or need a newer version. Damage because of which no backup is incomplete is a warning and exits with 0: a bad copy of a blob that has an intact one, or a missing pack that no backup needs. A prune or `--retire-damaged` that fails after it found or deleted something prints its report first, and damage outranks the failure in the exit code. A skipped sweep, a prune without backups and a damaged index file that a rebuild replaced exit with 0 too.
- Verify, prune and the rebuild of the index report no progress. A full verify is silent until its report.
- `Report` contains warnings (unencrypted output, weaker consistency, omitted ranges) so the CLI and later the GUI cannot lose them. `RestoreReport` does the same for the parts of a partition that could not be read when the backup was made (format.md section 8): the restore succeeds, and the CLI warns once for each partition. It also has the partitions recorded without content, whether the disk was read back, and whether the backup records BitLocker. `list` shows their total size.
- `list`, `verify`, `prune` and `rebuild-index` print `unsupported` instead of `damaged` for an object that needs a newer version, because it may be intact.

## 7. Repository commit protocol

Files are immutable once published. Only forget and prune delete them, and `verify --retire-damaged` deletes damaged tombstones (section 8). All of that is in one module, `removal.rs` in `skugga-repo`.

1. Read `repo.cfg` again and require the same repository id, before anything is created. Take the exclusive lock on `locks/writer`. Remove leftovers in `tmp/`. Load the index files and tombstones.
2. For each pack: write `tmp/<id>`, flush, close, rename to its final name.
3. Every 8 GiB of new data or 131,072 new blobs, and at the end: write an index file the same way. An interrupted run's indexed packs are reused by the next run.
4. Check `repo.cfg` as in step 1. Write to the lock file through the held handle and flush. Failure means the lock may be lost: abort. Before this, the names of all index files and packs are flushed, those of reused ones included.
5. Write the manifest to `tmp/`, flush, rename to `manifests/`. **This rename is the commit point.** Reopen, flush once more, and flush the name.
6. Read the manifest back, and check that each referenced chunk is indexed and each pack has its expected length. Only then report success. Chunks that were reused are *not* read, so success does not mean that they are intact. A stored region map is read before it is reused, and stored again if it is bad, because the check above needs it. `verify` reads them, and the CLI says so after each backup that reused chunks. A failure after the rename in step 5 is reported as `Unverified`, because the backup exists.

A crash before step 5 leaves unreferenced files and no visible backup; earlier backups are never opened for writing.

**Checking the locks again.** A server can give up a lock at any time. Right before each deletion of forget and prune, the writer lock is confirmed by the write and flush of step 4, and the readers lock is checked by a query of the open file that writes nothing (`File::metadata`). Both are checked again after a deletion that failed. `verify --retire-damaged` deletes with the writer lock only. A lost lock ends the operation with `Storage`, nothing more is deleted, and the lock is never taken again in that operation. A restore checks its readers lock once, right before it first changes the target (section 4); after that it goes on, because every chunk is checked before it is written. Where a reader needs no lock (read-only file system), there is nothing to check. Open: the locks are not checked between the attempts of one blocked deletion, so at most that one file is concerned.

**Blocked files (Windows).** A rename that publishes a file, the flush of the published file after it, or a deletion, that fails with error 5, 32 or 33 is repeated every 100 ms for up to 10 s. The flush opens the file again for writing, which a program can block although it let the rename pass. All repetitions of deletions in one operation that takes the writer lock take at most 60 s together; after that, each blocked deletion gets one attempt. The error then names the file and says that another program has it open, followed by the answer of the system, because error 5 can also be a missing permission. Reading a published file back is not repeated.

**Durable names.** On Windows, each directory above the published or removed names is flushed, up to the repository directory. Some file systems do not offer this. Then the run goes on, and the report of a backup and the CLI warn once that names are not durable. Which answers mean "not offered":

| Kind of volume | Error codes |
|---|---|
| Share | 1, 50, 87 |
| Local, not NTFS | 1, 50 |
| Local NTFS, or a directory that could not be opened or whose kind is unknown | none: every error is a failure |

Every other error is `Storage`. Creating a repository also flushes the directory that holds it; if access to that is denied, it warns instead of failing.

**Tombstones.** A blob whose only copies are in packs with a tombstone is not reused, but stored again. For each pack, the index keeps "exists" and "may be reused" apart, so readers can use such copies without asking the storage. While a tombstone is damaged or cannot be read, it is unknown which packs it lists. Until then, each stored blob is read before it is reused, and stored again if it is bad; the backup warns and names the tombstone. A tombstone of a newer format version is refused with `Unsupported`.

**Vanished share.** An unmounted share can leave an empty directory at its path, or another repository can appear there. The check in steps 1 and 4 keeps a backup from going there; listing and opening a reader do the same check, so they fail with `Storage` instead of finding no backups. If the share vanishes during a session, packs may be left in the directory, but no manifest. On Windows, a removed loopback share answers with error 67, which `std` reports as "not found", and `Path::try_exists` answers that nothing is there **[V]** (run 52310072137). A file therefore counts as gone only after error 2, and prune asks whether the repository is still there before it takes an unlisted pack for deleted.

**Lost manifests.** `manifests/` is created with the first backup and stays, also when all are forgotten. If it is missing although there are packs, `list` and `verify` say so and exit with 3: a partial copy lost it, or the first backup never finished.

**Unusable files.** An index or manifest that is damaged or cannot be read (permissions, read error) is reported with its cause and does not block the others, as long as `repo.cfg` can still be read; otherwise the storage error is returned. Rebuilding the index supersedes damaged index files, but not unreadable ones, which may be intact. An intact index of a newer format version is refused with `Unsupported` and never superseded.

**Links.** A link in place of `packs/`, `index/`, `manifests/`, `tombstones/`, `tmp/` or `locks/` can lead into another repository, whose files would then be listed and deleted. Listing, publishing, deleting and flushing through one fails with `Storage` (not a directory), so such a repository cannot be written to, verified or pruned until the link is replaced by the directory. Nothing is deleted by a restore, so it works if only `packs/` is a link. It has to list the index files, and `list` the manifests, so they need these directories to be real. A linked directory below `packs/` is not listed, and neither is a directory there with another name than two hex digits; the packs of a linked one can be read, and count as there, but nothing is published or deleted there, and prune stops if a backup needs one. Linked files are not listed as usable ones, but are reported: `list` and `verify` show a linked manifest as damaged, `verify` a linked index, and `rebuild-index` leaves a linked index or pack out and says so. A linked manifest can still be restored, but not forgotten. Prune stops at anything with the name of a manifest that is no regular file, and such a tombstone counts as unreadable. The path of the repository itself may be a link, for example to a mounted share. A linked `packs/` or `packs/xx` stays readable, but a restore to a disk that it leads to is refused (section 9). A restore to a disk refuses every link in place of a pack file, also one to another disk; a restore to an image file reads through it. Known gap: `std` cannot delete relative to an open directory, so someone who puts a link in place between the check and the deletion is not stopped.

**Files of another repository.** If an intact file names another repository in its header, the file is `Foreign` and not damaged. If its checksum is wrong, it is damaged, because a flipped bit in the repository id looks the same. Somebody else may need an intact file of another repository, so it is never deleted or superseded: forget refuses it, rebuilding the index leaves it alone, and prune stops at such a manifest or index file, and keeps such a pack or tombstone.

### Access permissions

A backup holds everything that was on the disk. On Unix, repository directories are therefore created with mode 0700 and files with 0600. `CreateOptions::owner_only = false` leaves it to the umask, for example to share a repository with a group. Later sessions follow the mode of `repo.cfg`: if group or others have any access to it, the umask decides. A directory that existed before creation keeps its mode, and existing files are never changed. On macOS, the access control entries that a new file or directory inherits from its parent are removed too, unless the umask decides; an existing file that a restore overwrites keeps its own. Between creating a file and removing them, before anything is written into it, another user who may open it can do so and keeps that handle. On Windows, and on a share whose server ignores Unix modes, the access control lists of the directory or share decide; the tool does not set them.

### What the storage guarantees

| Layer | Fact |
|---|---|
| Rust `sync_all` | Calls `FlushFileBuffers` on Windows and `F_FULLFSYNC` on macOS **[V]** (std 1.91.1 source) |
| `F_FULLFSYNC` unsupported (macOS) | Some file systems and SMB servers refuse it. `fsync` is used then, which does not wait for a drive to write out its cache, so a power cut there can lose more **[U]** |
| `FlushFileBuffers` | Supported over SMB 3.0 **[V]** ([docs](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-flushfilebuffers)) |
| Directory flush on Windows | Accepted on local NTFS, also a volume on a VHDX, through a handle with write access; a read-only handle gets error 5 **[V]** (run 52310072137). That it makes the names durable is **[U]** (AC-06) |
| Samba | `strict sync = yes` is the default and makes smbd honour client flushes; with `no` they are ignored **[V]** ([smb.conf](https://www.samba.org/samba/docs/current/man-html/smb.conf.5.html)) |
| ZFS | `sync=standard` writes sync requests to stable storage; `sync=disabled` ignores them **[V]** ([zfsprops](https://openzfs.github.io/openzfs-docs/man/master/7/zfsprops.7.html)) |
| TrueNAS | That its SMB shares keep both defaults is **[U]**; the user must check the share and dataset |
| Rename | Windows gives no documented durability promise for a same-volume rename without extra flags. The flush after rename in step 5 is expected to persist it on NTFS and ZFS **[U]** |

### Findings on a loopback share

A share of a Windows Server 2025 runner, opened by the same machine as `\\localhost\...`. This shows the behaviour of the Windows SMB client and server, **not** of a network, a NAS, Samba or a power cut.

| Topic | Finding |
|---|---|
| Flush | A file is flushed; a directory flush answers error 1, so every write to such a repository warns **[V]** (run 52310072137) |
| Rename and deletion | Against a handle without delete sharing, error 32 **[V]** (run 52310072137) |
| Locks | Locks through the same share, a second share, the local path and another logon session exclude each other; shared locks go together; a killed process frees its lock **[V]** (run 52310072137) |
| Server closes an open lock file | The handle of the client is dead (error 6 or 59), but the lock stayed until the client closed that handle: in all 16 combinations of three ways to close, lock mode and path of the second client, the second never got it before **[V]** (run 52311976505) |
| Checking a lock | After such a close, a read can still be answered from the cache of the client. A query such as `File::metadata` fails **[V]** (run 52310072137) |
| Share removed | Error 67, also from a half-read directory **[V]** (run 52310072137) |

Not shown: what a dropped or interrupted connection does to a lock (AC-29), locks between Windows and macOS or Linux on Samba (AC-13) **[U]**, and behaviour of a real NAS.

Consequence: with default settings, a power cut on the NAS can at worst lose the newest backup, which then shows as missing or damaged. If flushes are ignored (`strict sync=no`, `sync=disabled`, or a drive that lies), a recently "successful" backup can be damaged. The client cannot detect this; the documentation must say so.

### Locking

- OS file locks (`File::try_lock`, `LockFileEx` on Windows **[V]**, supported over SMB 3.0 **[V]**), not lock files with timestamps: a dead process releases its lock, so there is no stale-lock cleanup. After a client crash the server may hold the lock until its session times out **[U]**. What was seen on a loopback share is in the findings above.
- One writer per repository at a time, a deliberate simplification. `locks/readers` keeps files from being deleted while somebody uses them:

  | Operation | `locks/writer` | `locks/readers` |
  |---|---|---|
  | Backup, rebuild index | exclusive | none |
  | Restore, list, verify | none | shared |
  | Verify with `--retire-damaged` | exclusive, taken before reading starts and confirmed before a tombstone is published | shared |
  | Forget | exclusive | exclusive |
  | Prune, also as a dry run | exclusive throughout | exclusive, for the sweep only |

- Contention returns `Error::Locked` immediately; no waiting by default.
- Step 4 writes to a file that someone else may have put there. Lock files are therefore opened without following links, a linked `locks/` is refused, and so is a writer lock file that is not a regular file of at most 1 byte.

## 8. Verify, forget and prune

Terms: a blob is *live* if a manifest refers to it, directly or through a map. Its *kept copy* is the one copy that prune relies on. A pack without a kept copy is *dead*. A *lost* blob is a live one without any intact copy.

### Verify

Verify lists the manifests, then loads the index files, then lists the packs. A backup publishes in the opposite order, so one that runs at the same time causes no false damage. It checks all manifests, index files, tombstones and pack lengths, and reads each copy of each referenced blob once, or again if that read failed. Neighbouring blobs are read together and ahead of the check (section 5). The maps are walked a second time only if damage was found, to name the affected backups. `--quick` leaves out the data blobs.

Verify also reads the header, directory and footer of each indexed pack and compares them with the index, because rebuilding the index needs them; damage there affects no backup yet, but is damage. Plain verify writes nothing but lock files. With `--retire-damaged` it reads every indexed copy, referenced or not, and writes a tombstone for the packs with a copy, or with a header, directory or footer, that is bad or cannot be read, so that the next backup stores those blobs again. Packs that a readable tombstone lists already, and packs that are gone, get none. Then it deletes the damaged tombstones, but only if every index file in force could be used, because otherwise some blobs were not read, and only after every pack that no index lists has a tombstone, because a damaged one may be all that marked it. A tombstone that cannot be read may be intact, and stays.

### Forget

Forget deletes manifests and nothing else. All of them are checked first. Both locks are checked before each deletion (section 7). If one of the ids is unknown, or one manifest cannot be read, none is deleted. A damaged manifest can be deleted.

Before the first deletion, forget flushes the names of all other manifests, all index files and all packs. A commit does this too, but other writers may not have, and a crash must not undo the publication of what a remaining backup needs after an older one was deleted.

Forget, prune and `--retire-damaged` refuse a repository in which any manifest, index file or tombstone has a higher major or minor version than this program writes, or is unsupported for another reason, not only one whose `repo.cfg` is (format.md section 10).

### Prune

Without any backup, prune does nothing, because everything would count as dead. Otherwise the steps are, each durable before the next one starts:

1. **Mark.** Load all index files, manifests and maps, and choose the kept copies. Stop with `PruneStopped`, with nothing changed but `tmp/` emptied, if a manifest, a live map or an index file in force is unusable, if something with the name of a manifest is no regular file, or if a live blob has no copy of the right length in an indexed pack that exists with the right length. The content of data blobs is not read for this. Then flush the names of all manifests, index files and packs, which other runs may have left in memory.
2. **Sweep.** Take the readers lock. If somebody holds it, skip this step, report that, and go on. Before each deletion, check both locks (section 7). Delete the packs that may be deleted (below). Publish an index without them. Delete the index files that it or another one supersedes, then the tombstones whose packs are all gone. A file that cannot be deleted does not keep the others: the deletions are made durable, the cleanup and the later steps follow, and the report names the file. The next prune tries again.
3. **Tombstones.** List these packs, unless a readable tombstone does: dead ones, including those that no index lists, and those in which this run read a bad copy. A pack with a lost blob stays, and the next backup of a source that has the data stores the blob again.
4. **Repack.** Copy the kept copies out of the packs that are to be emptied: in batches of about one new pack each: publish the new packs, then an index that lists them, then tombstones for the packs that the batch emptied. A storage that fills up keeps what was emptied by then. Each record is checked against its id and copied as it is stored.

Packs are deleted before the new index is written, so that a full repository can be freed. That is safe: the kept copies are in an index that is durable already, and readers skip copies in packs that are gone.

**Kept copies.** Only copies in indexed packs that exist with the right length can be chosen. One in a pack without a tombstone comes first, then the one in the pack with the smaller id. The choice depends on nothing else, for example not on the order in which the storage lists files; otherwise duplicates could be split over two packs forever. All other copies count as dead. If a kept copy turns out to be bad, an intact one replaces it.

**When a pack is deleted.** All of this must hold:
- A readable tombstone lists it and is at least 72 h old. There is no option to shorten that. The age is the time of the writer lock file, right after writing to it, minus that of the tombstone. Both are by the clock of the storage, and it takes no free space. A tombstone from the future counts as new.
- The mark of this run finds it dead.
- The kept copy of each live blob in it was read in this run and is intact. What is in the pack is told by the index files and by its own directory, because an index can be wrong or missing. If the directory is damaged, only the index counts, because nothing else could ever be used. If it cannot be read, the pack stays and is reported.
- Both locks are held, and the repository was found to be the same one after taking them.

**When a pack is emptied.** It has a kept copy, and one of these holds: more than 50 % of its stored blob bytes are not kept copies; it has a tombstone; this run read a bad copy in it of a blob that is intact elsewhere. The last case also applies if the rest of the pack is needed. Without it, each later prune or backup could rely on the bad copy again.

A pack with a copy of a lost blob is not emptied, however. Its good blobs would be copied again by each prune. It is reported with the backups that need it, and the other packs are processed.

**Unusable tombstones** permit no deletion. They are reported and stay, because one may be all that marks a bad pack. One of a newer format version stops prune with `Unsupported`.

**Report.** *Bytes waiting* is the size of the packs that a readable tombstone lists and that are still there, without those that stay because of a lost blob. Another prune can delete them once the 72 h are over.

**Memory.** Verify and prune need at most 512 MiB plus 72 bytes for each indexed blob. The copies that a repack makes count as well.

**Dry run.** `--dry-run` takes the same locks, reads the same blobs to decide and gives the same report. It leaves out everything that changes files, also emptying `tmp/`, except writing to the lock files. It cannot foresee errors of writing, such as a full storage.

The grace period protects against the one case locks cannot: a writer whose SMB session dropped and which commits just after losing its lock. A session closed by the server was tried on a loopback share only (section 7); a dropped connection was not tried.

## 9. Physical-disk write guard

In M2 there is no disk writing at all: the raw-image writer only creates or writes regular files and refuses anything else, including device nodes. It is the only module that opens a file for writing outside the repository, and it refuses with `InvalidArgument`:

- on Windows, a path that names a device or an alternate data stream, judged by its text before anything is opened (the image to back up too, not the repository path): a path in the device namespace (`\\.\`, `\??\`, or `\\?\` other than `\\?\X:\` and `\\?\UNC\server\share`), the shares `pipe`, `mailslot` and `IPC$`, a reserved name (`CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `COM1` to `COM9`, `LPT1` to `LPT9`, also with superscript 1 to 3) as any part of the path, with any extension, or a `:` after the drive. A target name that ends with a dot or a space is refused too;
- a target that is a link (on Windows any reparse point), a device, a FIFO, a socket or a directory. The type is checked before opening, because opening a device can have effects. The file is then opened without following links, and checked again on the open handle that is written;
- an existing file, unless overwriting was requested. A new file is created with `create_new`, so one that appeared in the meantime is not touched, and on Unix with mode 0600;
- an existing file with several hard links, checked on the handle, and again right before its content is discarded. At that point the path must still lead to the open file, so a file that was moved in the meantime is not overwritten under its new name;
- a target that another restore uses. The open file is locked (`File::try_lock`) from before the checks to the end of the restore, a new one as soon as it was created. The lock is advisory: it does not stop other programs. The exit code is 2, because 4 stands for the repository;
- a target inside the repository. This is decided by file identity (section 6), not by spelling: the target's directory and each one above it are compared with the repository directory and each directory in it that the repository uses (`packs` and those in it, `index`, `manifests`, `tombstones`, `tmp`, `locks`), and an existing file is compared with `repo.cfg` and every file in those directories. This also covers links, mounts and other letter case. The directories are checked again right before the old content is discarded or a new file is created. If one of these places cannot be examined, the target is refused with the cause and the path. Anything else in the repository directory is ignored.

Known gaps: the same share mounted a second time under another device number is not recognised. `std` cannot create a file relative to an open directory, so someone who swaps the parent directory at the last moment can move a *new* file elsewhere, but can never make the tool overwrite one.

On Windows, the same rules hold, with identity and link count read from handles. Differences:

- A file system that gives no identity for the target or its directory: `Unsupported`, nothing is created.
- A share offers no directory flush, so step 3 of the restore fails with `Target` and the target is unchanged: **restoring to an image file on a share is refused from Windows**. The warning of section 7 applies to the repository only.
- A new file gets the access control list of its directory.
- The target is made sparse, so unwritten ranges take no space on NTFS.

Restore to a file needs Unix or Windows.

The disk guard below is built (crate `skugga-guard`). `restore --disk` is the command that writes through it. A disk backup uses only its search for the volumes of the repository (`repository_volumes`, section 4). The file rules above stay as they are: disks are written only through the guard. This replaces the second half of [image-restore](https://github.com/Erik142/skugga/blob/main/reqs/image-restore.md) NFR-02 ("no crate source names a disk or volume device path") with the source search of [write-guard](https://github.com/Erik142/skugga/blob/main/reqs/write-guard.md) BR-07. The first half ("exactly one module opens a file for writing outside the repository") stays for files.

The restore tool must eventually write real disks, but never on a development machine. The guard makes that a property of the build plus the runtime, not of caution.

**API (Windows).** `authorize(number, &Operation)` returns an `AuthorisedDisk`, which has a private constructor, cannot be copied and gives no handle out. It opens the disk without access, collects the facts and decides; only then it opens the disk for reading and writing, and decides again on that handle, which is the one that is written. `check(number)` makes the same decision for a change that uses no repository and no source, and returns no handle. A decision takes at most 5 s; a query that fails or does not answer in time refuses the disk.

**What may be written.** All of this must hold; `GuardRefused` names the first condition that failed:

1. Every query about the disk was answered, and no two answers disagree.
2. Its bus type is `BusTypeFileBackedVirtual` **[V]** (run 53008800097). Every other disk is refused.
3. Windows names one backing file, and it is no differencing disk.
4. The ledger (`%ProgramData%\skugga\test-vhdx\ledger.txt`) has its path and its file identity. A ledger that is missing, damaged, a link or has a second hard link, or that others than Administrators and SYSTEM can change (also through its folders), counts as empty.
5. No partition of it belongs to a storage pool or a dynamic disk.
6. It does not hold the running Windows, its boot or EFI partition, a page file, the repository, or the source of a clone. If one of these places cannot be found, every disk is refused.

These rules, the protection of repository and source included, apply to every build. The repository is followed from its path with links, mount points and mapped drives resolved, to all disks of its volume, and from a VHDX to the disks of its backing file, down to 8 disks deep. A UNC path counts as local if this computer has a share of the same name with the same repository below it, or if that folder cannot be examined.

**Links inside the repository.** The disks behind these links count as the repository too: a link in place of `repo.cfg`, `packs/`, `index/`, `manifests/`, `tombstones/` or `locks/`, or a link directly in one of these five folders, such as `packs/xx`. A link that cannot be resolved, or a folder that cannot be listed, refuses every disk. A link in place of a single pack is not found by the guard, because searching up to 256 folders could take longer than a decision may. The engine therefore refuses every such link before it takes the disk offline, without asking where it leads (section 4). `tmp/` is not protected, as it holds only leftovers. Where a server follows a link of its own and does not say where it leads, the target counts as part of the repository on that server.

**Physical disks.** No program built in M3 can write one, and the crate has no features or settings. The rules for them are part of the pure deciding function and are tested on every system; the build feature `physical-writes` comes in M6. It will require all of:
1. No development marker (`%ProgramData%\skugga\NO-PHYSICAL-WRITES`) on the running system. The harness creates it on runners, and a development VM needs it too.
2. None of the places of rule 6, and no storage pool or dynamic disk.
3. The user has typed the target's serial number (or its size and model if it has none). There is no `--yes` for this.
4. Identity re-read from the open handle still matches what the user confirmed.

In WinPE the running system is a RAM disk, so protecting it does not block the internal disk, and the marker is absent.

**After authorising.** `take_offline`, `bring_online` and `write_at` are what changes the disk or its state. `read_at` and `flush` go to the same handle, which is opened without the cache of Windows. The identity is read again before the disk is taken offline or brought online, and before each write until one has succeeded (after that the disk GUID, a part of the content, may differ).
- The order is the caller's: the guard does not require `take_offline` before `write_at`.
- After `take_offline` failed with `Offline`, the disk can be offline. `bring_online` succeeds if the disk is online afterwards, whatever Windows answered to the change.
- After any attempt to write, even a failed one, `bring_online` refuses the disk.
- Offline is persistent: the disk stays offline after a restart until somebody brings it online.

**One restore for each disk.** `authorize` first takes a lock for the disk number, a named mutex `Global\skugga-disk-<number>` (`skugga-os`), and the `AuthorisedDisk` keeps it until it is dropped or the process ends. A second restore to the same number is refused at once (`InvalidArgument`, exit code 2) without opening the disk. So is one whose mutex another account holds and this one may not open. The lock does not stop other programs from writing the disk.

**Overwriting.** A restore to a disk needs `--overwrite` for every disk, also one without a partition table or one that looks empty, because only reading all of it could show that it holds no data. The refusal says what was found.

**Source search.** The test `source_search_finds_violations` (`crates/skugga-guard/tests`) reads every file that git knows except `*.md` and fails if a file that is not listed names what opens or changes a disk. It has more purposes than the four of BR-07 (also *offline*, *script*, *mention* and *deletion*; only files with the last one may name what deletes a snapshot), and reports program names in the middle of a command too. It is a text search, with gaps (see the [test plan](test-plan.md), section 11).

Inside a VM the guest's own disks are virtual, but the guest sees them as physical; the guard refuses them, so an error cannot destroy the test VM. The M6 WinPE test is the sole exception: a release build writing a blank virtual disk in a throwaway VM (needs user approval, see section 14).

## 10. VSS from Rust

Built in M3. Early in M2, a throwaway one-day spike in the Windows KVM VM checks the VSS lifecycle and reading the bitmap on a snapshot against the trait design in section 3.

The `windows` crate 0.101 has no `IVssBackupComponents` or `CreateVssBackupComponents`; it does bind other VSS interfaces **[V]** (crate source). A crates.io search found no dedicated requester library: most hits parse on-disk snapshots, and the `rawcopy-rs` file-copy crates date from 2024 (not examined).

| Option | Assessment |
|---|---|
| **C++ shim (chosen)** | A small file compiled against `vsbackup.h`, exposing `extern "C"`. The compiler gets the interface layout right. `zstd` needs a C compiler anyway |
| Hand-declared vtable plus the mangled export | Works: restic does this in Go **[V]**. A wrong slot is undefined behaviour |
| WMI `Win32_ShadowCopy.Create` | One volume per call and a context that defaults to `ClientAccessible` **[V]**; no writer coordination **[U]** |
| Driving `diskshadow.exe` | Documentation lists Windows 11 **[V]**, but presence on client editions is **[U]**; text output is a fragile API |

Requester, as built (`crates/skugga-windows/shim/vss.cpp`, `crates/skugga-engine/src/disk/snapshot.rs`): backup context (non-persistent, so Windows removes the snapshot when released), backup type *copy* so application backup state is not reset **[V]** (test `snapshot_is_of_type_copy`), no provider named, writer status asked after prepare and again after the snapshot. The steps run in a thread of their own, and each may take 120 s. If the session is released between the start of the set and `BackupComplete`, it calls `AbortBackup` first. Reading the disk requires administrator rights. CI builds x64 only for Windows.

**Failed writers (BR-02).** If a writer failed, everything is released and the snapshot is taken once more; a failure seen after prepare releases before any snapshot is created. If a writer fails again, the backup goes on, warns with name and code of each, and records them in the manifest. The exit code is 0.

**Older snapshots (BR-03).** Nothing deletes a snapshot that the run did not create. If `StartSnapshotSet` answers `0x80042316` (another snapshot is being created), it is tried again every 5 s for up to 120 s, then the backup fails with `Snapshot`. The tests can delete a snapshot by its id (`shim/delete.cpp`), which is compiled only with the feature `delete-snapshots`; a release build with it fails.

The report has the time from the request to the creation (`snapshot created after`). No limit applies to it beyond that of each step.

**Spike result** (2026-12-28, GitHub `windows-latest`, so Windows Server and not Windows 11; NTFS with 4 KiB and 64 KiB clusters on a VHDX, snapshotted together with C:):

- The shim built with MSVC ran the whole lifecycle for a set of two volumes, and an image rebuilt from the used clusters of the snapshot held the same files **[V]**.
- A snapshot device refuses a read whose offset, length or buffer is not aligned to the 512-byte sector (error 87) **[V]**. The Windows `BlockSource` has to align inside `read_at`.
- `IOCTL_DISK_GET_LENGTH_INFO` works on the snapshot device and gives the length of the volume **[V]**.
- After release, a read fails with error 21 **[V]**.
- Snapshots of a killed requester were still there after 61 s and gone after 362 s **[V]**. A rerun within that time finds them.
- One writer (MSMQ) failed with `0x800423F2` in one of two runs in a row **[V]**. BR-02 above decides what this means.

**Findings with the built code** (Windows Server runner):

- 13 writers, none failed; the snapshot existed after 8 to 9 s; reading a released device answered error 2 (the spike saw 21) **[V]** (run 53042370947).
- A snapshot device answers the dirty flag and the volume bitmap **[V]** (run 53057646717).
- Shadow storage of the smallest size (320 MiB), overflowed during a run, removes the snapshot, and no backup is created **[V]** (run 53110126536).
- The tests that compare a backup with its snapshot skip the content of VSS's shadow storage files, which is not stable ([test plan](test-plan.md), section 12).
- The clusters of the shadow storage files are stored until M4 leaves such files out.

Still **[U]**: Windows 11 client behaviour, sectors of 4 KiB (not yet passing reliably), BitLocker.

## 11. BitLocker behaviour

| Source volume state | Behaviour |
|---|---|
| Off | Normal |
| On and unlocked | Read through the volume or snapshot, which returns **decrypted** data **[U]**. Backup, restored disk and clone are unencrypted. The CLI warns before starting and in the report; the manifest records it |
| On and locked | Refused with `EncryptedVolume`. The user may exclude the volume explicitly |
| Conversion in progress | Refused |

- A BitLocker partition in an image file is refused with `EncryptedVolume` before anything is stored, and so is the backup of the whole image. `--exclude` works for `--disk` only.
- For a disk, the state is asked only if the boot sector **on the disk** starts with the BitLocker signature: WMI (`Win32_EncryptableVolume`) gives lock and conversion status. Unlocked and fully encrypted is "unlocked"; unlocked with any other known conversion status is "converting"; everything else, including no answer, is "locked". The manifest records encryption BitLocker for an unlocked volume. None of this has run against a BitLocker volume.
- Home editions are affected too: device encryption is available on all Windows editions **[V]** ([docs](https://learn.microsoft.com/en-us/windows/security/operating-system-security/data-protection/bitlocker/)).
- The user must re-enable BitLocker after a restore; old recovery keys do not apply to the restored volume. Windows may re-encrypt automatically on eligible devices **[U]**.
- Raw ciphertext imaging is not offered: ciphertext neither compresses nor exposes free space. The format reserves a code for it.
- Until repository encryption exists, restrict access to the share. Anyone who can read the repository can read the disk.

## 12. WinPE restore medium (M6)

- The medium is built on the user's PC from that PC's own WinRE, which is a WinPE image **[U]**. Normally nothing is downloaded, and we ship no image. That Microsoft's terms allow this is **[U]**.
- The build adds `skugga.exe` (static C runtime, so no extra packages) and copies the storage, Ethernet and Wi-Fi drivers of the PC. The user can add a driver folder. The Wi-Fi password is saved only on request, because anyone with the medium can read it.
- The output is a USB drive or an ISO. Writing the drive is a disk write and goes through the guard (section 9). Open, for the M6 spec: whether it asks for the serial number as other disks do, or a plain confirmation is enough for removable media. The GUI does this in one step ([GUI design](gui.md)); until then a command or script does.
- The recovery program calls the engine directly, without a service. M6 asks with prompts; the graphical screens of the [GUI design](gui.md) follow with the GUI.
- Boot -> choose a network if needed -> choose the repository (USB disk, or share with credentials typed there, never stored) -> list backups -> choose target -> guard -> restore.
- WinPE restarts after 240 hours of use **[V]**; not a practical limit.
- Missing drivers (e.g. Intel VMD) on other hardware are the likeliest failure; loading a storage driver at run time is expected to work **[U]**. Injecting drivers into the *restored* Windows is out of scope, so restoring to a different storage controller may not boot.
- A restore leaves the disk offline (section 4). That the restored Windows boots all the same is **[U]** and has to be tested.
- To be proven by a spike, all **[U]**: WinRE that is missing or disabled (a fallback is needed, possibly the Windows ADK), Wi-Fi in this medium, 802.1X and captive portals (expected not to work), and a Slint interface with the software renderer.
- Secure Boot: the 2011 Windows production certificate expired on 2026-10-19; devices without the 2023 certificates continue to start **[V]** ([KB5062710](https://support.microsoft.com/en-us/topic/windows-secure-boot-certificate-expiration-and-ca-updates-7ff40d33-95dc-4c3c-8725-a9b95457578e)). Firmware that has *revoked* the 2011 certificate will refuse old boot files in an old backup or WinPE **[U]**.

## 13. Dependencies and licence

Versions and licences from crates.io, 2026-12-23 **[V]**.

| Crate | Licence | From | Use |
|---|---|---|---|
| blake3 1.8 | CC0-1.0 or Apache-2.0 | M1 | Chunk identity and file checksums |
| zstd 0.14 | BSD-3-Clause (binding) | M1 | Compression; builds C code |
| getrandom 0.4 | MIT or Apache-2.0 | M1 | Object identifiers |
| thiserror 2 | MIT or Apache-2.0 | M1 | Error enums |
| proptest, tempfile (dev) | MIT or Apache-2.0 | M1 | Tests |
| crossbeam-channel 0.5 | MIT or Apache-2.0 | M2 | Pipeline queues |
| windows-sys 0.61 | MIT or Apache-2.0 | M3 | Win32 calls in `skugga-os` |
| cc 1.15 (build) | MIT or Apache-2.0 | M3 | Compiles the C++ shim of `skugga-windows` with MSVC |
| clap 4 | MIT or Apache-2.0 | M2 | CLI |

The shim links the Windows libraries `vssapi`, `ole32`, `oleaut32` and `wbemuuid`. On MSVC, `skugga.exe` loads its linked libraries from System32 only.

Not used: the `windows` crate (the shim replaces it), `gpt` (we store the GPT bytes verbatim and need only a small bounded parser), `serde` formats (the layout is specified byte by byte), `fastcdc` (see format.md), `tokio`.

**Why not build on `rustic_core`?** It is a mature Rust backup library under the same licences, but its model is file trees with content-defined chunks. This project needs block positions, allocation maps and a documented format of its own. Its prune design is worth studying.

**Project licence: `MIT OR Apache-2.0`** (approved). It matches the ecosystem and lets others reuse the engine. The alternative, GPL-3.0-or-later, blocks closed-source forks. Slint's licence choices include GPLv3 and a royalty-free licence **[V]**, so part 3 works with either.

## 14. Risks and approvals

| Risk | Handling |
|---|---|
| VSS or bitmap-on-snapshot behaviour differs from **[U]** claims | Throwaway one-day spike in the Windows KVM VM early in M2, checked against the trait design |
| BitLocker behaviour differs from **[U]** claims | To be checked in the Windows VM; not checked yet |
| Emulated disks hide real-hardware behaviour (4Kn, bad sectors, vendor drivers) | Stated as not verified until someone tests on a sacrificial PC |
| A bug damages data on a user's machine | Guard; GPT written last; no writes to source or earlier backups |
| Chunk size turns out wrong | Stored per repository; measured in M2; the format is frozen at the end of M3 |

Approved: the design and the licence. Nightly Rust and cargo-fuzz are installed on the Mac. Still to be asked before use: renting the host, each time; installing tools (QEMU, OVMF, swtpm and Samba on the rented host; Build Tools, Rust, OpenSSH and later the ADK in the VM; NTFS fixture tooling, see the test plan) and the M6 guard exception.
