//! Engine of skugga: reads what a disk or an image of one contains, backs it up into a repository
//! and restores it (`docs/architecture.md`).
//!
//! All image and repository content is untrusted. Bytes come from a [`source::BlockSource`]
//! and go to a [`target::BlockTarget`]. Besides the image files in [`image`] and [`target_file`],
//! this crate contains no operating-system code.

#![forbid(unsafe_code)]

mod ntfs;
mod paths;
mod signature;

pub mod backup;
pub mod disk;
pub mod error;
pub mod image;
pub mod layout;
pub mod probe;
pub mod progress;
pub mod report;
pub mod restore;
pub mod source;
pub mod target;
pub mod target_disk;
pub mod target_file;

pub use error::Error;
