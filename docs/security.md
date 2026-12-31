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
- **No command writes to a disk yet.** The guard for it (`skugga-guard`) writes only to virtual disks that
  the test harness recorded, and refuses physical disks ([architecture](architecture.md), section 9). It
  prevents mistakes, not an administrator who edits its ledger on purpose. Known gaps are in the
  [test plan](test-plan.md), section 11.
- **Restored images hold everything** that was on the disk. A new target file is private to its owner on
  macOS and Linux; on Windows it inherits the access control list of its directory.
