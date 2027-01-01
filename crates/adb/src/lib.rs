//! Async adb client.
//!
//! - [`parse`] and the parsers in [`wireless`] are pure functions.
//! - [`adb`] runs the binary: every call has a timeout and is killed when cancelled.

pub mod adb;
pub mod emulator;
pub mod error;
pub mod parse;
pub mod wireless;

pub use adb::{Adb, LONG, SHORT};
pub use error::AdbError;
pub use parse::{Details, DeviceLine};
