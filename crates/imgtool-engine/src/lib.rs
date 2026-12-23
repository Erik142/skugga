//! Engine of imgtool: reads what a disk image contains (`docs/architecture.md`).
//!
//! All image content is untrusted. This crate contains no operating-system code; bytes come from
//! a [`source::BlockSource`].

#![forbid(unsafe_code)]

mod ntfs;

pub mod error;
pub mod layout;
pub mod probe;
pub mod source;

pub use error::Error;
