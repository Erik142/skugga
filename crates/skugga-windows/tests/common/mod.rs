//! What the tests of disk backups share. The reference reader (`reference`, `files`, `device`)
//! uses no code of the backup, so that both cannot make the same mistake.

#[cfg(windows)]
pub mod attempt;
#[cfg(windows)]
#[path = "../../../skugga-repo/tests/common/child.rs"]
pub mod child;
pub mod compare;
pub mod compare_disk;
#[cfg(windows)]
pub mod damaging;
#[cfg(windows)]
pub mod deletion;
#[cfg(windows)]
pub mod device;
pub mod evidence;
#[cfg(windows)]
#[path = "../../../skugga-repo/tests/common/fault_storage.rs"]
pub mod fault_storage;
pub mod files;
#[cfg(windows)]
pub mod fixtures;
pub mod folder;
#[cfg(windows)]
#[path = "../../../skugga-repo/tests/common/ledger.rs"]
pub mod ledger;
#[cfg(windows)]
pub mod listing;
#[cfg(windows)]
pub mod reader;
pub mod reference;
#[cfg(windows)]
pub mod restoring;
#[cfg(windows)]
pub mod round_trip;
#[cfg(windows)]
pub mod run;
pub mod seam;
#[cfg(windows)]
pub mod stored;
#[cfg(windows)]
pub mod used_disk;
#[cfg(windows)]
#[path = "../../../skugga-repo/tests/common/vhdx.rs"]
pub mod vhdx;
