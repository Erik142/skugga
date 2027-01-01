//! What the tests of disk backups share. The reference reader (`reference`, `files`, `device`)
//! uses no code of the backup, so that both cannot make the same mistake.

#[cfg(windows)]
#[path = "../../../skugga-repo/tests/common/child.rs"]
pub mod child;
pub mod compare;
#[cfg(windows)]
pub mod device;
pub mod evidence;
pub mod files;
#[cfg(windows)]
pub mod fixtures;
pub mod folder;
#[cfg(windows)]
#[path = "../../../skugga-repo/tests/common/ledger.rs"]
pub mod ledger;
#[cfg(windows)]
pub mod reader;
pub mod reference;
#[cfg(windows)]
pub mod run;
pub mod seam;
#[cfg(windows)]
pub mod stored;
#[cfg(windows)]
#[path = "../../../skugga-repo/tests/common/vhdx.rs"]
pub mod vhdx;
