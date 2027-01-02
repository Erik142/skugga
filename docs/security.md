# Security

skugga is experimental and has had no independent security audit.

- **Backups are not encrypted.** Anyone who can read the repository can read the whole disk, including
  passwords and keys stored on it.
- **Repositories are not authenticated.** Checksums detect accidental damage, not tampering. Write access to
  a repository amounts to administrator rights on every machine restored from it
  ([format](format.md), section 11).
- **Access control is yours.** On macOS and Linux, what skugga creates is private to its owner; a directory that existed
  before `init` keeps its permissions. On Windows and on
  shares, restrict the directory or share yourself.
- **`restore --disk` writes to a disk**, as administrator, only through the guard (`skugga-guard`). The guard
  writes only to virtual disks that the test harness recorded, and refuses physical disks ([architecture](architecture.md), section 9). It
  prevents mistakes, not an administrator who edits its ledger on purpose. Known gaps are in the
  [test plan](test-plan.md), section 11.
- **`disks` and `backup --disk` run as administrator** and open the source for reading only. An unlocked
  BitLocker volume is stored decrypted. While it runs, COM in the process accepts calls of any local caller
  ([test plan](test-plan.md), section 12).
- **Restored disks can still hold old data** in space that was unused in the backup and in partitions without
  content. A backup of an unlocked BitLocker volume is restored unencrypted.
- **Restored images hold everything** that was on the disk. A new target file is private to its owner on
  macOS and Linux; on Windows it inherits the access control list of its directory.
