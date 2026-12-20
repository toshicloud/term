//! Unix PTYs, process groups, and bounded terminal output.
//!
//! Use [`pty`] to open and drain a terminal, [`process_group`] to supervise
//! children, and [`Tail`] to retain a byte-limited suffix. Supply a custom
//! [`OutputRedactor`] to mask matching text before it reaches disk.
//!
//! ```
//! use toshi_pty_exec::Tail;
//!
//! let mut tail = Tail::with_noop(5);
//! tail.append(b"hello world");
//! let view = tail.snapshot(false);
//! assert_eq!(view.output, "world");
//! assert_eq!(view.total_bytes, 11);
//! assert!(view.truncated);
//! ```
//!
//! Drain a nonblocking pipe without waiting for the writer to close:
//!
//! ```
//! use std::fs::File;
//! use std::io::Write;
//! use std::os::fd::AsRawFd;
//! use toshi_pty_exec::{CtrlPipe, Tail, fd, pty};
//!
//! let pipe = CtrlPipe::new()?;
//! fd::set_nonblocking(pipe.read.as_raw_fd())?;
//! let mut writer = File::from(pipe.write);
//! writer.write_all(b"ready")?;
//! let mut tail = Tail::with_noop(80);
//! pty::drain_queued(&mut File::from(pipe.read), false, |bytes| tail.append(bytes))?;
//! assert_eq!(tail.snapshot(true).output, "ready");
//! # Ok::<(), std::io::Error>(())
//! ```

#![cfg(unix)]

pub mod fd;
pub mod process_group;
pub mod pty;
pub mod spill;
pub mod tail;

pub use fd::CtrlPipe;
pub use process_group::DetachedIdentity;
pub use pty::ReadEvent;
pub use spill::Spill;
pub use tail::{NoopRedactor, OutputRedactor, SPILL_THRESHOLD, Tail, TailSnapshot};
