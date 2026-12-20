//! Public capture, descriptor, PTY and process-group contracts.
#![cfg(unix)]

mod integration {
    mod capture;
    mod groups;
    mod terminal;
}
