//! Engine of imgtool: reads what a disk image contains, backs it up into a repository and
//! restores it (`docs/architecture.md`).
//!
//! All image and repository content is untrusted. This crate contains no operating-system code;
//! bytes come from a [`source::BlockSource`] and go to a [`target::BlockTarget`].

#![forbid(unsafe_code)]

mod ntfs;

pub mod backup;
pub mod error;
pub mod image;
pub mod layout;
pub mod probe;
pub mod progress;
pub mod report;
pub mod restore;
pub mod source;
pub mod target;
pub mod target_file;

pub use error::Error;
