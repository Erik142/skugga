//! Byte layouts of the imgtool backup repository, as specified in `docs/format.md`.
//!
//! This crate only converts between bytes and values. It performs no I/O and contains no
//! operating-system code. All input is untrusted: parsers return a typed [`FormatError`] for
//! anything the specification does not allow.

#![forbid(unsafe_code)]

mod bytes;

pub mod blob;
pub mod config;
pub mod error;
pub mod gpt;
pub mod header;
pub mod index;
pub mod manifest;
pub mod pack;
pub mod region_map;
pub mod section;
pub mod tombstone;

pub use error::{Feature, FormatError};
