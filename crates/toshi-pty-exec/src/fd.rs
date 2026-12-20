//! Close-on-exec control pipes and descriptor flags.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

/// A pipe whose ends are closed on exec unless explicitly inherited.
pub struct CtrlPipe {
    /// Endpoint to read control messages from.
    pub read: OwnedFd,
    /// Endpoint to write control messages to.
    pub write: OwnedFd,
}

impl CtrlPipe {
    /// Opens a new blocking pipe.
    pub fn new() -> io::Result<Self> {
        // `io::pipe` sets `O_CLOEXEC` on both ends on Unix, so the parent's write end is never inherited unnoticed.
        let (reader, writer) = io::pipe()?;
        Ok(Self {
            read: OwnedFd::from(reader),
            write: OwnedFd::from(writer),
        })
    }
}

/// Clears `FD_CLOEXEC` on `fd` with only async-signal-safe calls, so a forked child can keep the pipe's read end.
///
/// # Safety
/// `fd` must be open in the calling (forked, pre-exec) process.
pub unsafe fn clear_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: the caller guarantees `fd` is open here; `fcntl` only reads and updates its descriptor flags.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Sets close-on-exec, moving the file above the standard streams if needed.
pub fn cloexec(file: File) -> io::Result<File> {
    let fd = file.as_raw_fd();
    // SAFETY: these calls act on the open fd owned by file; a successful duplicate is ours to own.
    unsafe {
        if fd > libc::STDERR_FILENO {
            return if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(file)
            };
        }
        let fd = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, libc::STDERR_FILENO + 1);
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(File::from_raw_fd(fd))
        }
    }
}

/// Enables nonblocking I/O without changing the other file status flags.
/// This also affects duplicates of the same open file description.
pub fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: fcntl checks the descriptor and takes only integer flags here.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
