//! Crash-safe, deduplicating backup repository on a directory or a network share.
//!
//! The byte layouts live in `skugga-format`. This crate stores them so that an interrupted
//! run never damages earlier backups: files are written under `tmp/`, flushed, and renamed to
//! their final name, after which they are never modified (`docs/architecture.md` section 7).

#![forbid(unsafe_code)]

mod check;
mod commit;
mod forget;
mod pack_writer;
mod removal;
mod tombstones;
mod versions;

pub mod cancel;
pub mod error;
pub mod list;
pub mod mem_index;
pub mod prune;
pub mod read_ahead;
pub mod reader;
pub mod rebuild;
pub mod repository;
pub mod session;
pub mod storage;
pub mod verify;

pub use check::{NeededPacks, Region};
pub use error::Error;
pub use repository::{CreateOptions, Repository};
