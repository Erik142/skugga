//! Decides whether a disk may be written (`reqs/write-guard.md`). Every doubt means no.
//!
//! No option, environment variable or setting weakens a rule, and this crate has no features.

#![forbid(unsafe_code)]

mod decide;
mod facts;
pub mod ledger;
mod refused;

pub use decide::{Grant, decide};
pub use facts::{
    Answer, BackingFile, BusType, Confirmed, DiskFacts, Facts, Identity, NoAnswer, Places, Typed,
};
pub use refused::{GuardRefused, Place, Query, Reason};

/// The file in the first of [`ledger::FOLDERS`] that forbids writing to physical disks, whatever
/// it contains.
pub const MARKER: &str = "NO-PHYSICAL-WRITES";
