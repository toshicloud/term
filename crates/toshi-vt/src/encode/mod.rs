//! Pure, stateless encoders for the bytes a terminal sends to its application:
//! mouse, focus, size, mode reports, paste and keyboard input.
//!
//! Nothing here reads or mutates grid state; callers pass the relevant modes.

mod key;
mod key_compact;
mod mouse;
mod paste;
#[cfg(test)]
mod tests;

pub use key::{KeyEncodeOptions, encode_key, encode_key_with_options};
pub use mouse::{encode_decrpm, encode_focus, encode_mouse, encode_size_report};
pub use paste::{
    PasteOptions, encode_paste, encode_paste_with_options, is_unsafe_paste_char, paste_is_safe,
    sanitize_paste,
};
