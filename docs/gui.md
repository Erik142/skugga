# GUI design (parts 2 and 3)

Status: design approved on 2027-01-01. Nothing here is built.

The GUI is written in Slint, runs without administrator rights, holds no backup logic and talks to an elevated
Windows service. The screens are kept as a mockup outside the repository.

## Screens

- **Home:** whether the backed-up disk is protected, the last backups, and every problem with its next step.
- **Backups:** list and details, check, mark damage, delete.
- **Backup plan:** what (one disk), where (local drive or SMB share), when and how long to keep.
- **Restore** and **Clone disk:** choose, then confirm. A disk that cannot be chosen is shown with the reason.
- **Recovery drive:** create it in one click and explain how to start from it. Its own screens, which run without
  the service and call the engine directly, restore the Windows disk ([architecture](architecture.md), section 12).

Rules:

- The running Windows disk is restored from the recovery drive only.
- Before a disk is restored or cloned onto, the user ticks a box and types its serial number ([architecture](architecture.md),
  section 9; size and model if it has none).
- Before a restore, the screen names what the backup does not hold: partitions left out and unreadable areas.
- An unencrypted backup of a BitLocker volume has to be acknowledged in the plan.

## What the service API needs

- **Plans:** one disk each; schedule, retention, monthly check, notifications, the BitLocker acknowledgement.
- **Credentials:** stored for unattended runs, write-only over IPC. A test of a destination: reachable, free
  space, existing repository, same disk as the source.
- **Disks:** partitions, used size, BitLocker state, and for each target whether it may be chosen and why not.
- **Jobs:** backup, check, restore, clone, prune; start, cancel, progress. They outlive the GUI. One writer
  per repository.
- **History and alerts:** results with typed warnings, last check of each backup, unreachable destination,
  interrupted restore or clone.
- **Authorisation:** any local process can reach the service. Restore, clone, delete, and changes of plans and
  credentials need an administrator check for the caller, in the service. A restore request carries the
  identity of the target, which the service checks again.

## What the engine needs

Not in any spec yet:

1. Progress of verify and prune, and verify results for each backup, stored where the recovery drive can read
   them.
2. Retention rules, and a second prune after the 72 hours.
3. A backup despite unreadable sectors, with a count in the progress and the ranges in the report.
4. The size and added bytes of each backup in `list`.
5. Partitions left out and unreadable ranges of a backup, before it is restored.
6. Bringing a restored disk online, and finding an interrupted restore or clone after a restart.
7. Recognising that a disk is already a clone of the source, and since when.
8. The recovery drive and its screens ([architecture](architecture.md), section 12).

Not designed, because the engine has no support: single files, encryption, pause, resizing on restore, plans
over several disks.
