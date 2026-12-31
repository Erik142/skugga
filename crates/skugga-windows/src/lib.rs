//! Snapshots (VSS) of the volumes of a running Windows, and the state of BitLocker on them. Empty
//! on other systems.

#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(windows)]
#[allow(dead_code, reason = "the safe wrapper around it is not built yet")]
mod ffi;
