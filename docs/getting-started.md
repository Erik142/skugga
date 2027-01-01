# Getting started

This walks through one backup and restore. Use test data: skugga is [experimental](status.md).

## 1. Build

See [installation](installation.md). The examples assume `skugga` is on your `PATH`.

## 2. Get a disk image

This walkthrough uses a **regular file with the raw image of a GPT disk**, which must not change while it is
backed up. Backing up a disk of a running Windows is described in
[usage](usage.md#back-up-a-disk-of-a-running-windows).

One source is a virtual machine that is shut down, converted with QEMU:

```bash
qemu-img convert -O raw vm-disk.qcow2 disk.img
```

## 3. Create a repository

```console
$ skugga init --repo repo
created repository 339e1139d782e9d2854083bdf1a92c2e
```

## 4. Back up

The output below is from a synthetic 64 MiB image with one 32 MiB NTFS partition. Progress lines go to
standard error.

```console
$ skugga backup disk.img --repo repo --label demo
progress: 0% (0 of 33554432 bytes), 0 new bytes
progress: 100% (33554432 of 33554432 bytes), 6558864 new bytes
backup: 52889a6e897bfba01e5321c0d32be102
used bytes: 6795264
new chunks: 25
reused chunks: 0
new bytes raw: 6558864
new bytes stored: 154292
duration: 0.003 s
bytes outside partitions: 33520128
```

A second backup of the same image stores nothing new (`new chunks: 0`, `reused chunks: 32`).

## 5. List and verify

```console
$ skugga list --repo repo
52889a6e897bfba01e5321c0d32be102  2026-12-29T10:28:46Z  image file  67108864 bytes  demo
c6c8041d08c87a5100905799f7410e5c  2026-12-29T10:28:47Z  image file  67108864 bytes  disk.img
$ skugga verify --repo repo
backups checked: 2
blobs read: 26
bytes read: 155640
```

## 6. Restore

The first digits of an id are enough.

```console
$ skugga restore 52889a6e restored.img --repo repo
progress: checking 100% (33554432 of 33554432 bytes)
progress: writing 100% (33554432 of 33554432 bytes)
restored: 52889a6e897bfba01e5321c0d32be102
bytes written: 8422912
duration: 0.049 s
```

`restored.img` is **not** byte for byte equal to `disk.img`: space that the file system marks as free is
not stored and reads as zeros.

Next: [usage](usage.md).
