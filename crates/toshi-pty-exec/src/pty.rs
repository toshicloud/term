//! Unix pseudoterminals and nonblocking capture from PTYs and pipes.
//!
//! Use [`crate::fd::set_nonblocking`] before reading, draining, or writing.
//! The functions below do not change shared file status flags.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::fd::cloexec;

/// Serializes cooperating spawners across the gap between opening a PTY
/// and setting close-on-exec. Hold the guard from before [`open_pty`] through
/// `Command::spawn`, including for competing spawns that do not use a PTY.
pub fn spawn_lock() -> MutexGuard<'static, ()> {
    static SPAWN: Mutex<()> = Mutex::new(());
    SPAWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Opens a blocking master and slave with a 24-row, 80-column window.
pub fn open_pty_default() -> io::Result<(File, File)> {
    open_pty(24, 80)
}

fn window(rows: u16, cols: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// Opens a blocking (master, slave) pair with both descriptors close-on-exec.
pub fn open_pty(rows: u16, cols: u16) -> io::Result<(File, File)> {
    let (mut master, mut slave) = (-1, -1);
    let mut winsize = window(rows, cols);
    // SAFETY: openpty writes both live integers on success and reads the valid `winsize` struct.
    // Null termios selects default tty settings; `as _` coerces to `*const` (Linux) or `*mut` (macOS).
    unsafe {
        if libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            (&raw mut winsize) as _,
        ) < 0
        {
            return Err(io::Error::last_os_error());
        }
        let master = File::from_raw_fd(master);
        let slave = File::from_raw_fd(slave);
        Ok((cloexec(master)?, cloexec(slave)?))
    }
}

/// Sets the window size. Both dimensions must be nonzero.
pub fn resize_pty(master: &File, rows: u16, cols: u16) -> io::Result<()> {
    if rows == 0 || cols == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty PTY window",
        ));
    }
    // SAFETY: TIOCSWINSZ reads this live winsize without retaining its address.
    if unsafe {
        libc::ioctl(
            master.as_raw_fd(),
            libc::TIOCSWINSZ as _,
            &window(rows, cols),
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn poll(fd: RawFd, events: libc::c_short, timeout: Duration) -> io::Result<libc::c_short> {
    let start = Instant::now();
    let mut pfd = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    loop {
        let left = timeout.saturating_sub(start.elapsed());
        let ms = i32::try_from(left.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX);
        // SAFETY: pfd is a single writable record, borrowed only by this call.
        if unsafe { libc::poll(&mut pfd, 1, ms) } >= 0 {
            return Ok(pfd.revents);
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
        if start.elapsed() >= timeout {
            return Ok(0);
        }
    }
}

/// Writes to a nonblocking master, waiting at most `timeout` for space.
/// Once any bytes have been written, reports progress rather than waiting
/// again or losing the byte count on a subsequent error.
pub fn write_nonblocking(master: &mut File, data: &[u8], timeout: Duration) -> io::Result<usize> {
    let start = Instant::now();
    let mut written = 0;
    while written < data.len() {
        match master.write(&data[written..]) {
            Ok(0) => break,
            Ok(n) => written += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) if written > 0 => break,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let remaining = timeout.saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    return Err(e);
                }
                let events = poll(master.as_raw_fd(), libc::POLLOUT, remaining)?;
                if events == 0 {
                    return Err(e);
                }
                if events & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "PTY closed"));
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(written)
}

/// Result of a single nonblocking read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadEvent {
    /// Number of bytes placed in the buffer.
    Data(usize),
    /// The writer closed, including a PTY master reporting `EIO`.
    Eof,
    /// No bytes are available yet.
    WouldBlock,
}

/// Reads into a nonempty buffer, retrying interruptions. Set `pty` only for a PTY master.
pub fn read_nonblocking(reader: &mut File, pty: bool, buf: &mut [u8]) -> io::Result<ReadEvent> {
    if buf.is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    loop {
        return match reader.read(buf) {
            Ok(0) => Ok(ReadEvent::Eof),
            Ok(n) => Ok(ReadEvent::Data(n)),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if pty && e.raw_os_error() == Some(libc::EIO) => Ok(ReadEvent::Eof),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(ReadEvent::WouldBlock),
            Err(e) => Err(e),
        };
    }
}

/// Waits for input or timeout. After EOF, waits out the interval instead
/// of spinning on a permanently readable hangup. Negative timeouts are rejected.
pub fn poll_readable(reader: &File, eof: bool, timeout_ms: i32) -> io::Result<()> {
    let ms = u64::try_from(timeout_ms).map_err(|_| io::ErrorKind::InvalidInput)?;
    let fd = if eof { -1 } else { reader.as_raw_fd() };
    poll(fd, libc::POLLIN, Duration::from_millis(ms))?;
    Ok(())
}

/// Drains a snapshot of queued output from a nonblocking descriptor.
/// Writers that remain open or keep producing output do not extend the snapshot.
pub fn drain_queued(
    reader: &mut File,
    pty: bool,
    mut on_chunk: impl FnMut(&[u8]),
) -> io::Result<()> {
    let mut bytes = [0; 8192];
    // An initial read can flush PTY driver output not yet reported by FIONREAD.
    match read_nonblocking(reader, pty, &mut bytes)? {
        ReadEvent::Data(n) => on_chunk(&bytes[..n]),
        ReadEvent::Eof => return Ok(()),
        ReadEvent::WouldBlock => {}
    }
    let mut queued: libc::c_int = 0;
    // SAFETY: FIONREAD writes a single integer to queued.
    if unsafe { libc::ioctl(reader.as_raw_fd(), libc::FIONREAD, &mut queued) } < 0 {
        let err = io::Error::last_os_error();
        return if pty && err.raw_os_error() == Some(libc::EIO) {
            Ok(())
        } else {
            Err(err)
        };
    }
    let mut left = usize::try_from(queued).unwrap_or_default();
    while left > 0 {
        let len = left.min(bytes.len());
        let ReadEvent::Data(n) = read_nonblocking(reader, pty, &mut bytes[..len])? else {
            break;
        };
        on_chunk(&bytes[..n]);
        left -= n;
    }
    Ok(())
}

/// Whether this process may run `path`: a regular file it has execute permission on.
pub fn is_executable(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
        // SAFETY: access reads the NUL-terminated path only for the duration of the call.
        && std::ffi::CString::new(path).is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::X_OK) } == 0)
}

/// Formats a signal using its conventional name, or `SIG` followed by the number.
pub fn signal_name(sig: libc::c_int) -> String {
    use libc::{
        SIGABRT, SIGALRM, SIGBUS, SIGFPE, SIGHUP, SIGILL, SIGINT, SIGKILL, SIGPIPE, SIGPROF,
        SIGQUIT,
    };
    use libc::{SIGSEGV, SIGSYS, SIGTERM, SIGTRAP, SIGUSR1, SIGUSR2, SIGVTALRM, SIGXCPU, SIGXFSZ};
    const NAMES: &[(libc::c_int, &str)] = &[
        (libc::SIGCHLD, "SIGCHLD"),
        (libc::SIGCONT, "SIGCONT"),
        (libc::SIGSTOP, "SIGSTOP"),
        (libc::SIGTSTP, "SIGTSTP"),
        (libc::SIGTTIN, "SIGTTIN"),
        (libc::SIGTTOU, "SIGTTOU"),
        (libc::SIGURG, "SIGURG"),
        (libc::SIGWINCH, "SIGWINCH"),
        (SIGHUP, "SIGHUP"),
        (SIGINT, "SIGINT"),
        (SIGQUIT, "SIGQUIT"),
        (SIGILL, "SIGILL"),
        (SIGTRAP, "SIGTRAP"),
        (SIGABRT, "SIGABRT"),
        (SIGBUS, "SIGBUS"),
        (SIGFPE, "SIGFPE"),
        (SIGKILL, "SIGKILL"),
        (SIGUSR1, "SIGUSR1"),
        (SIGSEGV, "SIGSEGV"),
        (SIGUSR2, "SIGUSR2"),
        (SIGPIPE, "SIGPIPE"),
        (SIGALRM, "SIGALRM"),
        (SIGTERM, "SIGTERM"),
        (SIGXCPU, "SIGXCPU"),
        (SIGXFSZ, "SIGXFSZ"),
        (SIGVTALRM, "SIGVTALRM"),
        (SIGPROF, "SIGPROF"),
        (SIGSYS, "SIGSYS"),
    ];

    NAMES
        .iter()
        .find(|&&(n, _)| n == sig)
        .map_or_else(|| format!("SIG{sig}"), |&(_, n)| n.into())
}
