//! Engine of imgtool: reads what a disk image contains and backs it up into a repository
//! (`docs/architecture.md`).
//!
//! All image content is untrusted. This crate contains no operating-system code; bytes come from
//! a [`source::BlockSource`].

#![forbid(unsafe_code)]

mod ntfs;

pub mod backup;
pub mod error;
pub mod image;
pub mod layout;
pub mod probe;
pub mod progress;
pub mod report;
pub mod source;

pub use error::Error;
