//! Snapshots (VSS) of the volumes of a running Windows, and the state of BitLocker on them. Empty
//! on other systems.

#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(windows)]
mod ffi;
#[cfg(windows)]
pub mod vss;
