//! PTY allocation, child spawn, window size, reaping and the signal self-pipe.

use std::ffi::{CString, OsStr, OsString};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};

use crate::hardening::{cloexec_pipe, set_cloexec, set_nonblocking};

#[path = "sandbox.rs"]
mod sandbox;

fn last_err(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

/// An allocated PTY pair.
pub(crate) struct Pty {
    /// Non-blocking master, `FD_CLOEXEC`.
    pub(crate) master: OwnedFd,
    /// Slave, `FD_CLOEXEC`; closed by the parent after the fork.
    pub(crate) slave: OwnedFd,
}

/// Opens a PTY pair sized `cols` x `rows`.
pub(crate) fn open_pty(cols: u16, rows: u16) -> Result<Pty, String> {
    #[cfg(target_os = "linux")]
    let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let flags = libc::O_RDWR | libc::O_NOCTTY;
    // SAFETY: posix_openpt takes only flags.
    let m = unsafe { libc::posix_openpt(flags) };
    if m < 0 {
        return Err(last_err("posix_openpt"));
    }
    // SAFETY: `m` is a fresh descriptor we own.
    let master = unsafe { OwnedFd::from_raw_fd(m) };
    set_cloexec(m).map_err(|e| format!("cloexec master: {e}"))?;
    // SAFETY: `m` is a valid PTY master.
    if unsafe { libc::grantpt(m) } != 0 || unsafe { libc::unlockpt(m) } != 0 {
        return Err(last_err("grantpt/unlockpt"));
    }
    let name = slave_name(m)?;
    // SAFETY: `name` is a valid NUL-terminated path.
    let s = unsafe {
        libc::open(
            name.as_ptr(),
            libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
        )
    };
    if s < 0 {
        return Err(last_err("open pty slave"));
    }
    // SAFETY: `s` is a fresh descriptor we own.
    let slave = unsafe { OwnedFd::from_raw_fd(s) };
    set_winsize(m, cols, rows).map_err(|e| format!("TIOCSWINSZ: {e}"))?;
    set_nonblocking(m).map_err(|e| format!("nonblocking master: {e}"))?;
    Ok(Pty { master, slave })
}

#[cfg(target_os = "linux")]
fn slave_name(m: i32) -> Result<CString, String> {
    let mut buf = vec![0u8; 128];
    // SAFETY: `buf` is valid for `buf.len()` bytes.
    if unsafe { libc::ptsname_r(m, buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return Err(last_err("ptsname_r"));
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    buf.truncate(end);
    CString::new(buf).map_err(|_| "ptsname_r: bad name".to_string())
}

#[cfg(not(target_os = "linux"))]
fn slave_name(m: i32) -> Result<CString, String> {
    // SAFETY: single-threaded process; the static buffer is copied immediately.
    let p = unsafe { libc::ptsname(m) };
    if p.is_null() {
        return Err(last_err("ptsname"));
    }
    // SAFETY: ptsname returns a NUL-terminated string.
    Ok(unsafe { std::ffi::CStr::from_ptr(p) }.to_owned())
}

/// Applies `TIOCSWINSZ` to the PTY behind `fd`.
pub(crate) fn set_winsize(fd: i32, cols: u16, rows: u16) -> std::io::Result<()> {
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `ws` is a valid winsize for the duration of the call.
    if unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &raw const ws) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
struct WrappedExec {
    path: PathBuf,
    argv: Vec<OsString>,
    pass_pinned_cwd_fd: bool,
    env: Vec<(OsString, OsString)>,
}

/// Everything the child needs, prepared before `fork` so the child only makes raw syscalls.
pub(crate) struct SpawnPlan {
    path: CString,
    argv: Vec<CString>,
    envp: Vec<CString>,
    cwd: Option<CString>,
    #[cfg(target_os = "linux")]
    pinned_cwd_fd: Option<OwnedFd>,
    #[cfg(target_os = "linux")]
    pass_pinned_cwd_fd: bool,
    program_name: String,
    sandboxed: bool,
}

fn cstr(b: Vec<u8>) -> Result<CString, String> {
    CString::new(b).map_err(|_| "argument contains a NUL byte".to_string())
}

pub(crate) fn resolve_program(prog: &OsStr) -> Result<PathBuf, String> {
    if prog.as_encoded_bytes().contains(&b'/') {
        return Ok(PathBuf::from(prog));
    }
    let path = std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin"));
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(prog);
        let Ok(c) = CString::new(cand.as_os_str().as_encoded_bytes()) else {
            continue;
        };
        // SAFETY: `c` is a valid NUL-terminated path.
        if cand.is_file() && unsafe { libc::access(c.as_ptr(), libc::X_OK) } == 0 {
            return Ok(cand);
        }
    }
    Err(format!(
        "{}: command not found in PATH",
        prog.to_string_lossy()
    ))
}

/// Ambient variables a sandboxed child inherits from the holder (plus every `LC_*`).
const SANDBOX_ALLOW: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "TERM", "COLORTERM", "TMPDIR", "TZ",
];

/// Whether a sandboxed child may inherit ambient variable `k`.
fn sandbox_allows(k: &OsStr) -> bool {
    let b = k.as_encoded_bytes();
    SANDBOX_ALLOW.iter().any(|a| a.as_bytes() == b) || b.starts_with(b"LC_")
}

/// Whether `k` never reaches a sandboxed child (or its launcher), even when passed explicitly.
fn sandbox_denies(k: &OsStr) -> bool {
    // The standalone holder can't link policy-data. Mirror its dangerous names plus PTY-specific denies.
    const EXACT: &[&str] = &[
        "SSH_AUTH_SOCK", "GPG_AGENT_INFO", "GLIBC_TUNABLES", "GCONV_PATH", "HOSTALIASES",
        "LOCALDOMAIN", "RES_OPTIONS", "NLSPATH", "LOCPATH", "TOSHI_WORKSPACE_ID",
        "BASH_ENV", "ENV", "ZDOTDIR", "NODE_OPTIONS", "GIT_SSH_COMMAND",
        "GIT_CONFIG_PARAMETERS", "GIT_ASKPASS", "GIT_PROXY_COMMAND", "GIT_EXTERNAL_DIFF",
        "GIT_EXEC_PATH", "PROMPT_COMMAND", "PS0", "PS1", "PS4", "SHELLOPTS", "CDPATH", "IFS",
        "GETCONF_DIR", "MALLOC_TRACE", "RUBYOPT", "PERL5OPT", "JAVA_TOOL_OPTIONS", "NO_PROXY",
        "NIX_CONFIG", "NIX_CONF_DIR", "NIX_USER_CONF_FILES", "NIX_SSHOPTS",
    ];
    const PREFIXES: &[&str] = &[
        "LD_", "DYLD_", "MALLOC_", "PYTHON", "TOSHI_AGENT_", "DIRENV_", "GIT_CONFIG_",
    ];
    const SUFFIXES: &[&str] = &["_PROXY", "_HOOK_PATH"];
    let b = k.as_encoded_bytes();
    let starts_with_ignore_ascii_case = |prefix: &[u8]| {
        b.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    };
    let ends_with_ignore_ascii_case = |suffix: &[u8]| {
        b[b.len().saturating_sub(suffix.len())..].eq_ignore_ascii_case(suffix)
    };
    EXACT.iter().any(|name| b.eq_ignore_ascii_case(name.as_bytes()))
        || PREFIXES.iter().any(|p| starts_with_ignore_ascii_case(p.as_bytes()))
        || SUFFIXES.iter().any(|s| ends_with_ignore_ascii_case(s.as_bytes()))
}

/// Trusted host-only environment passed to `execve(bwrap)` itself so pane-supplied env overrides
/// (e.g. `LD_AUDIT`, `GLIBC_TUNABLES`) never reach the launcher's dynamic linker.
#[cfg(target_os = "linux")]
pub(crate) fn launcher_env(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    vars.filter(|(k, _)| sandbox_allows(k) && !sandbox_denies(k))
        .collect()
}

/// Builds the child environment, with `TERM`/`COLORTERM` defaulted.
///
/// Unsandboxed: the holder's own plus `explicit`. Sandboxed: only [`SANDBOX_ALLOW`] and
/// `LC_*` from the holder plus `explicit`, minus the names blocked by `sandbox_denies`.
/// An `explicit` entry overrides an inherited one.
pub(crate) fn child_env(
    vars: impl Iterator<Item = (OsString, OsString)>,
    sandboxed: bool,
    explicit: &[(OsString, OsString)],
) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = vars
        .filter(|(k, _)| !sandboxed || sandbox_allows(k))
        .filter(|(k, _)| !explicit.iter().any(|(ek, _)| ek == k))
        .collect();
    env.extend(explicit.iter().cloned());
    if sandboxed {
        env.retain(|(k, _)| !sandbox_denies(k));
    }
    for (k, v) in [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")] {
        if !env.iter().any(|(ek, _)| ek == k) {
            env.push((k.into(), v.into()));
        }
    }
    env
}

impl SpawnPlan {
    /// Prepares the exec of `cmd` (or `$SHELL`/`/bin/sh` when empty); `explicit` reaches
    /// only the child's environment, never the holder's.
    pub(crate) fn new(
        cmd: &[OsString],
        cwd: Option<&Path>,
        sandboxed: bool,
        explicit: &[(OsString, OsString)],
    ) -> Result<Self, String> {
        let cmd: Vec<OsString> = if cmd.is_empty() {
            vec![
                std::env::var_os("SHELL")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| OsString::from("/bin/sh")),
            ]
        } else {
            cmd.to_vec()
        };
        let resolved = resolve_program(&cmd[0])?;
        let program_name = {
            let b = cmd[0].as_encoded_bytes();
            let base = b.rsplit(|&c| c == b'/').next().unwrap_or(b);
            String::from_utf8_lossy(base).into_owned()
        };
        #[cfg(target_os = "linux")]
        let (validated_cwd, pinned_cwd_fd) = if sandboxed {
            match cwd.map(sandbox::open_pinned_cwd).transpose()? {
                Some(p) => (Some(p.path), Some(p.fd)),
                None => (None, None),
            }
        } else {
            (cwd.map(Path::to_path_buf), None)
        };
        #[cfg(not(target_os = "linux"))]
        let validated_cwd = cwd.map(Path::to_path_buf);
        let child_env_pairs = child_env(std::env::vars_os(), sandboxed, explicit);
        #[cfg(target_os = "linux")]
        let WrappedExec {
            path: exec_path,
            argv: exec_argv_os,
            pass_pinned_cwd_fd,
            env: exec_env_pairs,
        } = Self::wrap_sandbox(
            sandboxed,
            validated_cwd.as_deref(),
            pinned_cwd_fd.is_some(),
            &child_env_pairs,
            &resolved,
            &cmd,
        )?;
        #[cfg(not(target_os = "linux"))]
        let (exec_path, exec_argv_os, exec_env_pairs) = (
            Self::wrap_sandbox(sandboxed, validated_cwd.as_deref(), &resolved, &cmd)?,
            child_env_pairs,
        );
        #[cfg(not(target_os = "linux"))]
        let (exec_path, exec_argv_os) = exec_path;
        let argv = exec_argv_os
            .iter()
            .map(|a| cstr(a.as_encoded_bytes().to_vec()))
            .collect::<Result<Vec<_>, _>>()?;
        let envp = exec_env_pairs
            .into_iter()
            .filter(|(k, _)| !k.as_encoded_bytes().contains(&b'='))
            .map(|(k, v)| {
                let mut b = k.into_encoded_bytes();
                b.push(b'=');
                b.extend(v.into_encoded_bytes());
                cstr(b)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            path: cstr(exec_path.into_os_string().into_encoded_bytes())?,
            argv,
            envp,
            cwd: validated_cwd
                .map(|c| cstr(c.into_os_string().into_encoded_bytes()))
                .transpose()?,
            #[cfg(target_os = "linux")]
            pinned_cwd_fd,
            #[cfg(target_os = "linux")]
            pass_pinned_cwd_fd,
            program_name,
            sandboxed,
        })
    }

    #[cfg(target_os = "linux")]
    fn wrap_sandbox(
        sandboxed: bool,
        cwd: Option<&Path>,
        has_pinned_cwd: bool,
        child_env_pairs: &[(OsString, OsString)],
        resolved: &Path,
        cmd: &[OsString],
    ) -> Result<WrappedExec, String> {
        let bwrap = resolve_program(OsStr::new("bwrap")).ok();
        match sandbox::decide_os_sandbox(
            sandboxed,
            sandbox::os_sandbox_opted_out(),
            bwrap,
            sandbox::probe_bwrap,
            sandbox::host_supports_userns,
        )? {
            sandbox::SandboxDecision::WrapBwrap(bwrap_path) => {
                let home = std::env::var_os("HOME").map(PathBuf::from);
                let tmpdir = sandbox::host_tmpdir(home.as_deref());
                let pinned_fd = (has_pinned_cwd && sandbox::bwrap_supports_bind_fd(&bwrap_path))
                    .then_some(sandbox::PINNED_CWD_FD);
                let (argv, pass_pinned_cwd_fd) = sandbox::build_bwrap_argv(
                    cwd,
                    pinned_fd,
                    &tmpdir,
                    home.as_deref(),
                    child_env_pairs,
                    resolved,
                    &cmd[1..],
                )?;
                Ok(WrappedExec {
                    path: bwrap_path,
                    argv,
                    pass_pinned_cwd_fd,
                    env: launcher_env(std::env::vars_os()),
                })
            }
            sandbox::SandboxDecision::FallbackNoUserns => {
                eprintln!(
                    "toshi-pty-holder: unprivileged user namespaces unavailable on this host; falling back to env/no_new_privs/rlimit_core confinement"
                );
                Ok(WrappedExec {
                    path: resolved.to_path_buf(),
                    argv: cmd.to_vec(),
                    pass_pinned_cwd_fd: false,
                    env: child_env_pairs.to_vec(),
                })
            }
            sandbox::SandboxDecision::Unwrapped => Ok(WrappedExec {
                path: resolved.to_path_buf(),
                argv: cmd.to_vec(),
                pass_pinned_cwd_fd: false,
                env: child_env_pairs.to_vec(),
            }),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn wrap_sandbox(
        _sandboxed: bool,
        _cwd: Option<&Path>,
        resolved: &Path,
        cmd: &[OsString],
    ) -> Result<(PathBuf, Vec<OsString>), String> {
        Ok((resolved.to_path_buf(), cmd.to_vec()))
    }

    /// Program basename, used as the default title.
    pub(crate) fn program_name(&self) -> String {
        self.program_name.clone()
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn debug_argv_envp(&self) -> (Vec<String>, Vec<String>) {
        let to_s = |xs: &[CString]| xs.iter().map(|c| c.to_string_lossy().into_owned()).collect();
        (to_s(&self.argv), to_s(&self.envp))
    }
}

/// Forks and execs the child on the PTY slave; returns its pid once `exec` succeeded.
pub(crate) fn spawn_child(pty: &Pty, plan: &SpawnPlan) -> Result<libc::pid_t, String> {
    let (err_r, err_w) = cloexec_pipe(false).map_err(|e| format!("pipe: {e}"))?;
    // SAFETY: both ends are fresh descriptors we own.
    let (err_r, err_w) = unsafe { (OwnedFd::from_raw_fd(err_r), OwnedFd::from_raw_fd(err_w)) };
    let mut argv: Vec<*const libc::c_char> = plan.argv.iter().map(|a| a.as_ptr()).collect();
    argv.push(std::ptr::null());
    let mut envp: Vec<*const libc::c_char> = plan.envp.iter().map(|a| a.as_ptr()).collect();
    envp.push(std::ptr::null());
    let slave = pty.slave.as_raw_fd();
    // SAFETY: the holder is single-threaded; the child below only makes async-signal-safe calls.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(last_err("fork"));
    }
    if pid == 0 {
        // SAFETY: every pointer was prepared before fork and outlives exec.
        unsafe { child_after_fork(slave, err_w.as_raw_fd(), plan, &argv, &envp) }
    }
    drop(err_w);
    let mut code = [0u8; 8];
    let mut got = 0;
    loop {
        // SAFETY: `code[got..]` is valid for writes.
        let n = unsafe { libc::read(err_r.as_raw_fd(), code[got..].as_mut_ptr().cast(), 8 - got) };
        if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if n <= 0 {
            break;
        }
        got += n as usize;
        if got == 8 {
            break;
        }
    }
    if got == 0 {
        return Ok(pid);
    }
    let _ = wait_child(pid, 0);
    let stage = i32::from_be_bytes([code[0], code[1], code[2], code[3]]);
    let errno = i32::from_be_bytes([code[4], code[5], code[6], code[7]]);
    let what = match stage {
        1 => "chdir",
        2 => "setup",
        _ => "exec",
    };
    Err(format!(
        "child {what} failed: {}",
        std::io::Error::from_raw_os_error(errno)
    ))
}

/// Child side of the fork. Never returns.
unsafe fn child_after_fork(
    slave: i32,
    err_w: i32,
    plan: &SpawnPlan,
    argv: &[*const libc::c_char],
    envp: &[*const libc::c_char],
) -> ! {
    let fail = |fd: i32, stage: i32| -> ! {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        let mut b = [0u8; 8];
        b[..4].copy_from_slice(&stage.to_be_bytes());
        b[4..].copy_from_slice(&errno.to_be_bytes());
        // SAFETY: raw syscalls on valid descriptors and a stack buffer.
        unsafe {
            libc::write(fd, b.as_ptr().cast(), 8);
            libc::_exit(127)
        }
    };
    let mut err_fd = err_w;
    // SAFETY: async-signal-safe syscalls only, on descriptors valid in the child.
    unsafe {
        // Default dispositions and an empty mask: Rust ignores SIGPIPE, and ignores survive exec.
        for sig in [
            libc::SIGPIPE,
            libc::SIGCHLD,
            libc::SIGTERM,
            libc::SIGINT,
            libc::SIGHUP,
        ] {
            libc::signal(sig, libc::SIG_DFL);
        }
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&raw mut set);
        libc::sigprocmask(libc::SIG_SETMASK, &raw const set, std::ptr::null_mut());
        if libc::setsid() < 0 {
            fail(err_fd, 2);
        }
        if libc::ioctl(slave, libc::TIOCSCTTY as _, 0) != 0 {
            fail(err_fd, 2);
        }
        for target in 0..3 {
            if libc::dup2(slave, target) < 0 {
                fail(err_fd, 2);
            }
        }
        #[cfg(target_os = "linux")]
        if plan.pass_pinned_cwd_fd
            && let Some(pinned) = &plan.pinned_cwd_fd
        {
            let raw_pin = pinned.as_raw_fd();
            // Move err_fd to CHILD_ERR_FD (4) with O_CLOEXEC first so dup2 onto PINNED_CWD_FD (3)
            // cannot clobber err_fd or pinned.
            let mut cur_err = err_fd;
            if cur_err == sandbox::PINNED_CWD_FD || cur_err == sandbox::CHILD_ERR_FD {
                let moved = libc::fcntl(cur_err, libc::F_DUPFD_CLOEXEC, sandbox::CHILD_ERR_FD + 1);
                if moved < 0 {
                    fail(err_fd, 2);
                }
                cur_err = moved;
            }
            let mut cur_pin = raw_pin;
            if cur_pin == sandbox::CHILD_ERR_FD {
                let moved = libc::fcntl(cur_pin, libc::F_DUPFD_CLOEXEC, sandbox::CHILD_ERR_FD + 1);
                if moved < 0 {
                    fail(err_fd, 2);
                }
                cur_pin = moved;
            }
            if libc::dup3(cur_err, sandbox::CHILD_ERR_FD, libc::O_CLOEXEC) < 0 {
                fail(err_fd, 2);
            }
            err_fd = sandbox::CHILD_ERR_FD;
            // dup2 clears FD_CLOEXEC ONLY for `bwrap --bind-fd 3 <cwd> --chdir <cwd>`, which
            // consumes and closes fd 3 before exec'ing the sandboxed command.
            if cur_pin != sandbox::PINNED_CWD_FD {
                if libc::dup2(cur_pin, sandbox::PINNED_CWD_FD) < 0 {
                    fail(err_fd, 2);
                }
            } else if libc::fcntl(sandbox::PINNED_CWD_FD, libc::F_SETFD, 0) < 0 {
                fail(err_fd, 2);
            }
            close_from(sandbox::CHILD_ERR_FD + 1, -1);
        } else if let Some(pinned) = &plan.pinned_cwd_fd {
            if libc::fchdir(pinned.as_raw_fd()) != 0 {
                fail(err_fd, 1);
            }
            close_from(3, err_fd);
        } else {
            close_from(3, err_fd);
            if let Some(cwd) = &plan.cwd
                && libc::chdir(cwd.as_ptr()) != 0
            {
                fail(err_fd, 1);
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            close_from(3, err_fd);
            if let Some(cwd) = &plan.cwd
                && libc::chdir(cwd.as_ptr()) != 0
            {
                fail(err_fd, 1);
            }
        }
        #[cfg(target_os = "linux")]
        if plan.sandboxed {
            let zero_core = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            let _ = libc::setrlimit(libc::RLIMIT_CORE, &raw const zero_core);
            let _ = libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                fail(err_fd, 2);
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = plan.sandboxed;
        libc::execve(plan.path.as_ptr(), argv.as_ptr(), envp.as_ptr());
        fail(err_fd, 3)
    }
}

/// Closes every descriptor `>= from` except `keep` (which is `O_CLOEXEC` and closes at exec).
unsafe fn close_from(from: i32, keep: i32) {
    #[cfg(target_os = "linux")]
    // SAFETY: close_range only closes descriptors; failure falls back to the loop.
    unsafe {
        let range = |a: i32, b: u32| libc::syscall(libc::SYS_close_range, a as u32, b, 0u32) == 0;
        let ok = if keep > from {
            range(from, (keep - 1) as u32) && range(keep + 1, u32::MAX)
        } else if keep == from {
            range(keep + 1, u32::MAX)
        } else {
            range(from, u32::MAX)
        };
        if ok {
            return;
        }
    }
    // SAFETY: sysconf and close have no memory preconditions.
    let max = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
    let max = if max <= 0 {
        1024
    } else {
        max.min(65_536) as i32
    };
    for fd in from..max {
        if fd != keep {
            // SAFETY: closing a possibly-unused descriptor is harmless.
            unsafe { libc::close(fd) };
        }
    }
}

/// Exit code of a wait status: the exit status, or `128 + signal`.
pub(crate) fn decode_status(status: i32) -> i32 {
    if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else if libc::WIFSIGNALED(status) {
        128 + libc::WTERMSIG(status)
    } else {
        255
    }
}

/// `waitpid(pid, flags)`: `Some(code)` when `pid` was reaped.
pub(crate) fn wait_child(pid: libc::pid_t, flags: i32) -> Option<i32> {
    let mut status = 0;
    loop {
        // SAFETY: `status` is a valid out-pointer.
        let r = unsafe { libc::waitpid(pid, &raw mut status, flags) };
        if r == pid {
            return Some(decode_status(status));
        }
        if r < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return None;
    }
}

/// Reaps every exited descendant (we are a subreaper); returns `child`'s code if it was among them.
pub(crate) fn reap_all(child: libc::pid_t) -> Option<i32> {
    let mut code = None;
    loop {
        let mut status = 0;
        // SAFETY: `status` is a valid out-pointer.
        let r = unsafe { libc::waitpid(-1, &raw mut status, libc::WNOHANG) };
        if r <= 0 {
            return code;
        }
        if r == child {
            code = Some(decode_status(status));
        }
    }
}

/// Sends `sig` to the child's process group, falling back to the child itself.
pub(crate) fn signal_group(child: libc::pid_t, sig: i32) {
    // SAFETY: kill has no memory preconditions.
    unsafe {
        if libc::kill(-child, sig) != 0 {
            libc::kill(child, sig);
        }
    }
}

static SIG_PIPE_W: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(sig: libc::c_int) {
    let fd = SIG_PIPE_W.load(Ordering::Relaxed);
    if fd >= 0 {
        let b = sig as u8;
        // SAFETY: write is async-signal-safe; errno is saved and restored around it.
        unsafe {
            let saved = *errno_ptr();
            libc::write(fd, (&raw const b).cast(), 1);
            *errno_ptr() = saved;
        }
    }
}

#[cfg(target_os = "linux")]
unsafe fn errno_ptr() -> *mut i32 {
    // SAFETY: __errno_location returns this thread's errno slot.
    unsafe { libc::__errno_location() }
}

#[cfg(not(target_os = "linux"))]
unsafe fn errno_ptr() -> *mut i32 {
    // SAFETY: __error returns this thread's errno slot.
    unsafe { libc::__error() }
}

/// Installs `SIGCHLD`/`SIGTERM`/`SIGINT` handlers writing to a non-blocking self-pipe.
///
/// Returns the read end; each byte is a signal number.
pub(crate) fn install_signal_pipe() -> Result<OwnedFd, String> {
    let (r, w) = cloexec_pipe(true).map_err(|e| format!("signal pipe: {e}"))?;
    SIG_PIPE_W.store(w, Ordering::Relaxed);
    for sig in [libc::SIGCHLD, libc::SIGTERM, libc::SIGINT] {
        // SAFETY: a zeroed sigaction is valid; the handler is async-signal-safe.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_signal as *const () as libc::sighandler_t;
            sa.sa_flags = libc::SA_RESTART | libc::SA_NOCLDSTOP;
            libc::sigemptyset(&raw mut sa.sa_mask);
            if libc::sigaction(sig, &raw const sa, std::ptr::null_mut()) != 0 {
                return Err(last_err("sigaction"));
            }
        }
    }
    // SAFETY: `r` is a fresh descriptor we own; `w` stays open for the handler.
    Ok(unsafe { OwnedFd::from_raw_fd(r) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kv(k: &str, v: &str) -> (OsString, OsString) {
        (k.into(), v.into())
    }

    #[test]
    fn sandboxed_env_strips_agent_sockets_and_defaults_term() {
        let vars = vec![
            kv("SSH_AUTH_SOCK", "/s"),
            kv("GPG_AGENT_INFO", "g"),
            kv("TERM", "dumb"),
        ];
        let env = child_env(vars.clone().into_iter(), true, &[]);
        assert!(
            env.iter()
                .all(|(k, _)| k != "SSH_AUTH_SOCK" && k != "GPG_AGENT_INFO")
        );
        assert!(env.contains(&kv("TERM", "dumb")));
        assert!(env.contains(&kv("COLORTERM", "truecolor")));
        let env = child_env(vars.into_iter(), false, &[]);
        assert!(env.iter().any(|(k, _)| k == "SSH_AUTH_SOCK"));
    }

    #[test]
    fn sandboxed_env_is_an_allowlist_plus_explicit_minus_loader_vars() {
        let vars = vec![
            kv("PATH", "/bin"),
            kv("LC_ALL", "C"),
            kv("GITHUB_TOKEN", "ambient"),
            kv("AWS_SECRET_ACCESS_KEY", "ambient"),
            kv("HOME", "/old"),
        ];
        let explicit = vec![
            kv("PANE_VAR", "x"),
            kv("HOME", "/new"),
            kv("LD_PRELOAD", "/evil.so"),
            kv("DYLD_INSERT_LIBRARIES", "/evil.dylib"),
            kv("SSH_AUTH_SOCK", "/s"),
        ];
        let env = child_env(vars.clone().into_iter(), true, &explicit);
        let keys: Vec<&OsString> = env.iter().map(|(k, _)| k).collect();
        for k in ["PATH", "LC_ALL", "PANE_VAR", "HOME", "TERM", "COLORTERM"] {
            assert!(keys.iter().any(|e| *e == k), "{k} missing: {keys:?}");
        }
        for k in [
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "LD_PRELOAD",
            "DYLD_INSERT_LIBRARIES",
            "SSH_AUTH_SOCK",
        ] {
            assert!(!keys.iter().any(|e| *e == k), "{k} leaked: {keys:?}");
        }
        assert!(env.contains(&kv("HOME", "/new")));
        assert_eq!(env.iter().filter(|(k, _)| k == "HOME").count(), 1);
        let env = child_env(vars.into_iter(), false, &explicit);
        assert!(env.contains(&kv("GITHUB_TOKEN", "ambient")));
        assert!(env.contains(&kv("PANE_VAR", "x")));
    }

    #[test]
    fn sandbox_blocks_explicit_overrides_case_insensitively() {
        let denied = [
            "ld_preload", "DyLd_INSERT_LIBRARIES", "malloc_trace", "bash_env", "ENV", "ZDOTDIR",
            "NODE_OPTIONS", "PYTHONPATH", "GIT_SSH_COMMAND", "HTTPS_PROXY", "http_proxy",
            "TOSHI_AGENT_TOKEN", "toshi_workspace_id",
        ];
        let allowed = ["TOSHI_PANE_ID", "PANE_VAR", "ENVIRONMENT", "PROXY_MODE"];
        let explicit: Vec<_> = denied.into_iter().chain(allowed).map(|k| kv(k, "x")).collect();
        let env = child_env(std::iter::empty(), true, &explicit);
        let plain = child_env(std::iter::empty(), false, &explicit);
        for entry @ (key, _) in &explicit {
            assert_eq!(env.contains(entry), allowed.iter().any(|&k| key == k), "{key:?}");
            assert!(plain.contains(entry), "{key:?} missing");
        }
    }

    #[test]
    fn sandbox_blocks_shared_hijack_names_case_insensitively() {
        let denied = [
            "gconv_path", "locpath", "getconf_dir", "nlspath", "malloc_trace", "shellopts",
            "ps4", "cdpath", "ifs", "direnv_dir", "git_config_count", "custom_hook_path",
        ];
        let allowed = ["PATH", "TERM", "LANG", "LC_ALL"];
        let explicit: Vec<_> = denied.into_iter().chain(allowed).map(|k| kv(k, "x")).collect();
        let env = child_env(std::iter::empty(), true, &explicit);
        for entry @ (key, _) in &explicit {
            let safe = allowed.iter().any(|&k| key == k);
            assert_eq!(sandbox_denies(key), !safe, "{key:?}");
            assert_eq!(env.contains(entry), safe, "{key:?}");
        }
    }

    #[test]
    fn sandboxed_env_strips_toshi_host_vars_but_keeps_pane_id_and_unsandboxed_keeps_all() {
        let vars = vec![
            kv("PATH", "/bin"),
            kv("TOSHI_AGENT_SOCKET", "unix:///tmp/daemon.sock"),
            kv("TOSHI_AGENT_HOME", "/tmp/toshi-home"),
            kv("TOSHI_WORKSPACE_ID", "ws:ambient"),
        ];
        let explicit = vec![
            kv("TOSHI_PANE_ID", "p_1234"),
            kv("TOSHI_AGENT_SOCKET", "unix:///tmp/explicit.sock"),
            kv("TOSHI_AGENT_HOME", "/tmp/explicit-home"),
            kv("TOSHI_WORKSPACE_ID", "ws:explicit"),
        ];
        let sandboxed = child_env(vars.clone().into_iter(), true, &explicit);
        assert!(sandboxed.contains(&kv("TOSHI_PANE_ID", "p_1234")));
        for denied in ["TOSHI_AGENT_SOCKET", "TOSHI_AGENT_HOME", "TOSHI_WORKSPACE_ID"] {
            assert!(!sandboxed.iter().any(|(k, _)| k == denied), "{denied} leaked: {sandboxed:?}");
        }
        let unsandboxed = child_env(vars.into_iter(), false, &explicit);
        for kept in explicit {
            assert!(unsandboxed.contains(&kept), "missing {kept:?}: {unsandboxed:?}");
        }
    }

    #[test]
    fn sandbox_denylist_pins_all_core_dangerous_tokens_and_families_case_insensitively() {
        // Exact dangerous environment variables pinned against accidental removal.
        let exact = [
            "SSH_AUTH_SOCK",
            "GPG_AGENT_INFO",
            "GLIBC_TUNABLES",
            "GCONV_PATH",
            "HOSTALIASES",
            "LOCALDOMAIN",
            "RES_OPTIONS",
            "NLSPATH",
            "LOCPATH",
            "BASH_ENV",
            "ENV",
            "ZDOTDIR",
            "NODE_OPTIONS",
            "TOSHI_WORKSPACE_ID",
            "GIT_SSH_COMMAND",
            "GETCONF_DIR",
            "MALLOC_TRACE",
            "SHELLOPTS",
            "PS4",
            "CDPATH",
            "IFS",
        ];
        // Prefix families (must match the whole family, e.g. PYTHON* not just PYTHONPATH).
        let prefixes = [
            "LD_PRELOAD",
            "LD_AUDIT",
            "DYLD_INSERT_LIBRARIES",
            "DYLD_LIBRARY_PATH",
            "MALLOC_CONF",
            "MALLOC_CHECK_",
            "PYTHONHOME",
            "PYTHONSTARTUP",
            "PYTHONPATH",
            "PYTHONUSERBASE",
            "TOSHI_AGENT_SOCKET",
            "TOSHI_AGENT_HOME",
        ];
        // Suffix families (must block *_PROXY and *_HOOK_PATH in any casing).
        let suffixes = [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "CUSTOM_PROXY",
            "GIT_HOOK_PATH",
        ];
        for name in exact.into_iter().chain(prefixes).chain(suffixes) {
            let lower = name.to_ascii_lowercase();
            let mixed: String = name
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    if i % 2 == 0 {
                        c.to_ascii_lowercase()
                    } else {
                        c.to_ascii_uppercase()
                    }
                })
                .collect();
            for variant in [name, lower.as_str(), mixed.as_str()] {
                assert!(
                    sandbox_denies(OsStr::new(variant)),
                    "{variant} must be denied by sandbox_denies"
                );
            }
        }
        for safe in ["PATH", "HOME", "TERM", "LANG", "LC_ALL", "TOSHI_PANE_ID", "PROXY_MODE"] {
            assert!(
                !sandbox_denies(OsStr::new(safe)),
                "{safe} must not be denied by sandbox_denies"
            );
        }
    }

    #[test]
    fn status_decoding() {
        assert_eq!(decode_status(3 << 8), 3);
        assert_eq!(decode_status(9), 137);
    }
}
