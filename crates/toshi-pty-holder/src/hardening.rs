//! Process hardening, peer credentials, token comparison and the client socket.

use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::UnixListener;
use std::path::Path;

/// Length of the bearer token.
pub(crate) const TOKEN_LEN: usize = 32;
/// Longest accepted socket path in bytes (portable `sun_path` bound).
pub(crate) const MAX_SOCK_PATH: usize = 55;

/// Makes the holder non-dumpable, disables core dumps, becomes a child subreaper, and limits
/// glibc malloc arenas.
pub(crate) fn harden_process() {
    let zero_core = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `zero_core` is a valid rlimit struct for the duration of the syscall.
    unsafe {
        libc::setrlimit(libc::RLIMIT_CORE, &raw const zero_core);
    }
    #[cfg(target_os = "linux")]
    // SAFETY: prctl with integer arguments has no memory-safety preconditions.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: mallopt only tunes the allocator; called before any thread exists.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 1);
    }
}

/// Reads exactly [`TOKEN_LEN`] bytes from `fd`, then closes it.
pub(crate) fn read_token(fd: i32) -> Result<[u8; TOKEN_LEN], String> {
    // SAFETY: fcntl(F_GETFD) only queries the descriptor table.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err(format!("--token-fd {fd}: not an open descriptor"));
    }
    // SAFETY: the caller hands us ownership of `fd`; `File` closes it on drop.
    let mut f = unsafe { File::from_raw_fd(fd) };
    let mut token = [0u8; TOKEN_LEN];
    f.read_exact(&mut token)
        .map_err(|e| format!("--token-fd {fd}: reading 32 bytes: {e}"))?;
    Ok(token)
}

/// Constant-time token comparison.
pub(crate) fn token_eq(a: &[u8; TOKEN_LEN], b: &[u8]) -> bool {
    if b.len() != TOKEN_LEN {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..TOKEN_LEN {
        diff |= a[i] ^ b[i];
    }
    std::hint::black_box(diff) == 0
}

/// Whether the peer of the connected Unix socket `fd` runs as our effective uid (fail closed).
pub(crate) fn peer_uid_ok(fd: &impl AsRawFd) -> bool {
    // SAFETY: geteuid has no preconditions.
    let me = unsafe { libc::geteuid() };
    peer_uid(fd.as_raw_fd()) == Some(me)
}

#[cfg(target_os = "linux")]
fn peer_uid(fd: i32) -> Option<libc::uid_t> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: libc::uid_t::MAX,
        gid: libc::gid_t::MAX,
    };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` and `len` are valid for writes of the sizes passed.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &raw mut len,
        )
    };
    (rc == 0 && len as usize == size_of::<libc::ucred>()).then_some(cred.uid)
}

#[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd"))]
fn peer_uid(fd: i32) -> Option<libc::uid_t> {
    let mut uid = libc::uid_t::MAX;
    let mut gid = libc::gid_t::MAX;
    // SAFETY: both out-pointers are valid.
    let rc = unsafe { libc::getpeereid(fd, &raw mut uid, &raw mut gid) };
    (rc == 0).then_some(uid)
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd"
)))]
fn peer_uid(_fd: i32) -> Option<libc::uid_t> {
    None
}

/// Validates the socket path length (`<= 55` bytes) before any `bind`.
pub(crate) fn validate_sock_path(path: &Path) -> Result<(), String> {
    let n = path.as_os_str().as_encoded_bytes().len();
    if n > MAX_SOCK_PATH {
        return Err(format!(
            "socket path {} is {n} bytes, longer than {MAX_SOCK_PATH}",
            path.display()
        ));
    }
    Ok(())
}

/// Binds the non-blocking listener at `path` with mode `0600` (umask-guarded, no window).
///
/// The caller holds the pane lock, so a leftover socket file is stale and removed first.
pub(crate) fn bind_listener(path: &Path) -> Result<UnixListener, String> {
    validate_sock_path(path)?;
    match std::fs::symlink_metadata(path) {
        Ok(m) if std::os::unix::fs::FileTypeExt::is_socket(&m.file_type()) => {
            std::fs::remove_file(path).map_err(|e| format!("remove stale socket: {e}"))?;
        }
        Ok(_) => return Err(format!("{} exists and is not a socket", path.display())),
        Err(_) => {}
    }
    // SAFETY: umask only swaps the process file-mode mask; single-threaded here.
    let old = unsafe { libc::umask(0o177) };
    let res = UnixListener::bind(path);
    // SAFETY: as above.
    unsafe { libc::umask(old) };
    let l = res.map_err(|e| format!("bind {}: {e}", path.display()))?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("chmod {}: {e}", path.display()))?;
    l.set_nonblocking(true)
        .map_err(|e| format!("listener nonblocking: {e}"))?;
    Ok(l)
}

/// Sets `FD_CLOEXEC` on `fd`.
pub(crate) fn set_cloexec(fd: i32) -> std::io::Result<()> {
    // SAFETY: fcntl on an integer descriptor has no memory preconditions.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    // SAFETY: as above.
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Sets `O_NONBLOCK` on `fd`.
pub(crate) fn set_nonblocking(fd: i32) -> std::io::Result<()> {
    // SAFETY: fcntl on an integer descriptor has no memory preconditions.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    // SAFETY: as above.
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Creates a pipe whose both ends are `O_CLOEXEC`; `nonblock` also sets `O_NONBLOCK`.
pub(crate) fn cloexec_pipe(nonblock: bool) -> std::io::Result<(i32, i32)> {
    let mut fds = [-1i32; 2];
    #[cfg(target_os = "linux")]
    {
        let flags = libc::O_CLOEXEC | if nonblock { libc::O_NONBLOCK } else { 0 };
        // SAFETY: `fds` is a valid two-element out array.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), flags) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: `fds` is a valid two-element out array.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        for fd in fds {
            set_cloexec(fd)?;
            if nonblock {
                set_nonblocking(fd)?;
            }
        }
    }
    Ok((fds[0], fds[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_compare_is_exact() {
        let a = [7u8; TOKEN_LEN];
        let mut b = a;
        assert!(token_eq(&a, &b));
        b[31] ^= 1;
        assert!(!token_eq(&a, &b));
        assert!(!token_eq(&a, &a[..31]));
    }

    #[test]
    fn long_sock_path_is_rejected() {
        let long = format!("/{}", "x".repeat(MAX_SOCK_PATH));
        assert!(validate_sock_path(Path::new(&long)).is_err());
        assert!(validate_sock_path(Path::new("/tmp/ta-1/p.sock")).is_ok());
    }
}
