//! Decides whether a disk may be written (`reqs/write-guard.md`). Every doubt means no.
//!
//! No option, environment variable or setting weakens a rule, and this crate has no features.

#![forbid(unsafe_code)]

// The harness for disk images names this crate, also in the unit tests that use it.
#[cfg(all(windows, test))]
extern crate self as skugga_guard;

#[cfg(any(windows, test))]
mod aligned;
#[cfg(any(windows, test))]
mod authorize;
#[cfg(any(windows, test))]
mod collect;
#[cfg_attr(
    not(any(windows, test)),
    allow(dead_code, reason = "only Windows has disks to decide about")
)]
mod decide;
#[cfg_attr(
    not(any(windows, test)),
    allow(dead_code, reason = "only Windows has disks to decide about")
)]
mod facts;
pub mod ledger;
#[cfg(any(windows, test))]
mod places;
mod refused;
#[cfg(any(windows, test))]
mod repository;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use authorize::{AuthorisedDisk, Error, authorize, check};
pub use facts::{Answer, BusType, Identity, NoAnswer, Places};
#[cfg(windows)]
pub use places::{Operation, system_places};
pub use refused::{GuardRefused, Place, Query, Reason};
#[cfg(windows)]
pub use repository::{RepositoryPlace, repository_volumes};

/// The file in the first of [`ledger::FOLDERS`] that forbids writing to physical disks, whatever
/// it contains.
pub const MARKER: &str = "NO-PHYSICAL-WRITES";
