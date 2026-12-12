//! Low-latency audio device access.
//!
//! The rest of the project only sees the types exported here. Supporting another
//! operating system means adding a module with the same public items.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
