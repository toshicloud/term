//! SIMD-friendly VT parser.
//!
//! Ground-state printable ASCII is scanned in 32-byte blocks of 8-byte words
//! (portable safe SWAR) and delivered as a single `print_ascii` call; runs of
//! well-formed non-ASCII UTF-8 are delivered as one `print_utf8_run` call.
//! Escape sequences follow the VT500 state machine for ESC / CSI / DCS, with
//! OSC and APC string collection.

mod consume;
mod core;
mod driver;
mod scan;
mod sink;
mod state;
#[cfg(test)]
mod tests;

pub use core::VtParser;
pub use scan::find_special;
pub use sink::VtSink;
