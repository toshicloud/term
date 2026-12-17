//! Linux `bwrap` OS sandbox wrapper for `--sandboxed` PTY children.
//!
//! Uses only `std` and `libc` (zero extra dependencies). Keeps the inherited PTY slave on
//! stdin/stdout/stderr without `--new-session` so `setsid()` + `TIOCSCTTY` and `TIOCSWINSZ`
//! continue working seamlessly inside the sandbox.

use std::ffi::{CString, OsString};
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Component, Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};

/// CLI flag opting out of `bwrap` wrapping (test-only for minimal containers without userns).
pub(crate) const NO_OS_SANDBOX_FLAG: &str = "--no-os-sandbox";

/// Host-selected writable temporary directory bound inside the sandbox (never caller `TMPDIR`).
pub(crate) const HOST_TMPDIR: &str = "/tmp";

/// Fixed child fd number onto which a pinned `cwd` directory fd is duplicated across `execve(bwrap)`
/// when `bwrap --bind-fd 3 <cwd>` consumes and closes fd 3 before exec'ing the sandboxed command.
#[cfg(target_os = "linux")]
pub(crate) const PINNED_CWD_FD: i32 = 3;

/// Fixed child fd number onto which the `O_CLOEXEC` fork-error pipe is duplicated when
/// [`PINNED_CWD_FD`] is passed to `bwrap --bind-fd`.
#[cfg(target_os = "linux")]
pub(crate) const CHILD_ERR_FD: i32 = 4;

/// A validated, symlink-free directory pinned by an open `O_DIRECTORY | O_NOFOLLOW` descriptor.
#[cfg(target_os = "linux")]
pub(crate) struct PinnedDir {
    pub(crate) fd: OwnedFd,
    pub(crate) path: PathBuf,
}

/// Outcome of deciding whether to wrap a sandboxed child with `bwrap`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SandboxDecision {
    /// Wrap the child argv with `bwrap` at this path.
    WrapBwrap(PathBuf),
    /// Host kernel/container genuinely forbids unprivileged user namespaces; fall back to
    /// `PR_SET_NO_NEW_PRIVS` + `RLIMIT_CORE=0` + `SANDBOX_ALLOW`.
    FallbackNoUserns,
    /// Caller explicitly passed `--no-os-sandbox` (test-only opt-out) or pane is not sandboxed.
    Unwrapped,
}

/// Whether `--no-os-sandbox` was passed to `toshi-pty-holder` before `--`.
#[cfg(target_os = "linux")]
pub(crate) fn os_sandbox_opted_out() -> bool {
    std::env::args_os()
        .skip(1)
        .take_while(|arg| arg != "--")
        .any(|arg| arg == NO_OS_SANDBOX_FLAG)
}

/// Probes whether this Linux host permits unprivileged user namespaces (`CLONE_NEWUSER` alone).
///
/// Probing `CLONE_NEWUSER` separately ensures that if user namespaces ARE permitted but mount or
/// PID namespaces (or `bwrap` itself) fail, [`decide_os_sandbox`] fails closed instead of
/// silently running unwrapped.
#[cfg(target_os = "linux")]
pub(crate) fn host_supports_userns() -> bool {
    if let Ok(val) = std::fs::read_to_string("/proc/sys/kernel/unprivileged_userns_clone")
        && val.trim() == "0"
    {
        return false;
    }
    // SAFETY: fork + unshare(CLONE_NEWUSER) + _exit in child; parent reaps child with waitpid.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return false;
    }
    if pid == 0 {
        // SAFETY: async-signal-safe syscalls only.
        unsafe {
            let rc = libc::unshare(libc::CLONE_NEWUSER);
            libc::_exit(if rc == 0 { 0 } else { 1 });
        }
    }
    let mut status: libc::c_int = 0;
    loop {
        // SAFETY: `status` is a valid out-pointer.
        let r = unsafe { libc::waitpid(pid, &raw mut status, 0) };
        if r == pid {
            return libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0;
        }
        if r < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return false;
    }
}

/// Probes whether `bwrap` at `bwrap_path` can establish a minimal unprivileged mount + PID
/// namespace on this host.
#[cfg(target_os = "linux")]
pub(crate) fn probe_bwrap(bwrap_path: &Path) -> bool {
    Command::new(bwrap_path)
        .args([
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--unshare-pid",
            "--die-with-parent",
            "--",
            "/bin/sh",
            "-c",
            ":",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|st| st.success())
}

/// Returns whether `bwrap` supports `--bind-fd` (which pins an open directory fd without pathname
/// re-resolution and closes the fd before exec'ing the sandboxed command).
#[cfg(target_os = "linux")]
pub(crate) fn bwrap_supports_bind_fd(bwrap_path: &Path) -> bool {
    Command::new(bwrap_path)
        .arg("--help")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| {
            out.status.success()
                && String::from_utf8_lossy(&out.stdout).contains("--bind-fd")
        })
}

/// Decides how to enforce OS sandboxing, failing closed when the host supports user namespaces
/// (`CLONE_NEWUSER`) but `bwrap` is missing or fails its self-probe.
pub(crate) fn decide_os_sandbox(
    sandboxed: bool,
    opted_out: bool,
    bwrap: Option<PathBuf>,
    bwrap_probe_ok: impl FnOnce(&Path) -> bool,
    userns_supported: impl FnOnce() -> bool,
) -> Result<SandboxDecision, String> {
    if !sandboxed || opted_out {
        return Ok(SandboxDecision::Unwrapped);
    }
    if let Some(path) = bwrap {
        if bwrap_probe_ok(&path) {
            return Ok(SandboxDecision::WrapBwrap(path));
        }
        if !userns_supported() {
            return Ok(SandboxDecision::FallbackNoUserns);
        }
        return Err(format!(
            "sandboxed pane failed bwrap probe at {} on a host with user namespaces",
            path.display()
        ));
    }
    if !userns_supported() {
        return Ok(SandboxDecision::FallbackNoUserns);
    }
    Err(
        "sandboxed pane requires bwrap on Linux hosts with user namespaces (install bubblewrap or pass --no-os-sandbox in tests)"
            .to_owned(),
    )
}

/// Opens and pins a sandboxed pane's `cwd` step-by-step using `openat(..., O_DIRECTORY | O_NOFOLLOW)`,
/// rejecting relative paths, `..` components, non-directories, and any symlink component without
/// TOCTOU re-resolution.
#[cfg(target_os = "linux")]
pub(crate) fn open_pinned_cwd(cwd: &Path) -> Result<PinnedDir, String> {
    if !cwd.is_absolute() {
        return Err(format!("sandboxed cwd must be absolute: {}", cwd.display()));
    }
    let root_c = CString::new("/").map_err(|_| "root path contains NUL".to_owned())?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `root_c` is a valid NUL-terminated path string.
    let root_fd = unsafe { libc::open(root_c.as_ptr(), flags) };
    if root_fd < 0 {
        return Err(format!(
            "open '/': {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `root_fd` is a fresh descriptor we own.
    let mut dir_fd = unsafe { OwnedFd::from_raw_fd(root_fd) };
    let mut normalized = PathBuf::from("/");

    for comp in cwd.components() {
        match comp {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "sandboxed cwd must not contain '..': {}",
                    cwd.display()
                ));
            }
            Component::Normal(part) => {
                let c_part = CString::new(part.as_encoded_bytes())
                    .map_err(|_| "sandboxed cwd component contains NUL".to_owned())?;
                // SAFETY: `dir_fd` is an open directory fd and `c_part` is NUL-terminated.
                let next = unsafe { libc::openat(dir_fd.as_raw_fd(), c_part.as_ptr(), flags) };
                if next < 0 {
                    let err = std::io::Error::last_os_error();
                    normalized.push(part);
                    return Err(format!(
                        "sandboxed cwd component {} refused (symlink or non-directory): {err}",
                        normalized.display()
                    ));
                }
                // SAFETY: `next` is a fresh descriptor we own.
                dir_fd = unsafe { OwnedFd::from_raw_fd(next) };
                normalized.push(part);
            }
            Component::Prefix(_) => {
                return Err(format!("unsupported path prefix: {}", cwd.display()));
            }
        }
    }
    Ok(PinnedDir {
        fd: dir_fd,
        path: normalized,
    })
}

fn canonical_or_self(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// True when `candidate` is equal to or an ancestor directory of `target` (e.g. `/` or a parent
/// directory of `$HOME`).
fn is_ancestor_or_eq(candidate: &Path, target: &Path) -> bool {
    target == candidate || target.starts_with(candidate)
}

/// Resolves the host-selected writable temporary directory to bind inside the sandbox from the
/// holder's own process environment (`std::env::temp_dir()`), NEVER from pane-supplied child env.
/// Falls back to `/tmp` if the host temp dir is `/` or equal to/an ancestor of `$HOME`.
#[cfg(target_os = "linux")]
pub(crate) fn host_tmpdir(home: Option<&Path>) -> PathBuf {
    let home_canon = home.map(canonical_or_self);
    let cand = std::env::temp_dir();
    if cand.is_absolute() {
        let canon = canonical_or_self(&cand);
        let touches_home = home_canon
            .as_deref()
            .is_some_and(|h| is_ancestor_or_eq(&canon, h));
        if canon != Path::new("/") && !touches_home && canon.is_dir() {
            return canon;
        }
    }
    PathBuf::from(HOST_TMPDIR)
}

/// Builds the `bwrap` argv wrapping `program` + `args`:
/// `bwrap --ro-bind / / --dev /dev --proc /proc [--bind <tmpdir> <tmpdir>]
/// [--bind-fd <fd> <cwd> --chdir <cwd>] --unshare-pid --die-with-parent -- <program> <args...>`.
///
/// Returns `Ok((argv, pass_pinned_fd))` where `pass_pinned_fd` is `true` iff `--bind-fd <fd> <cwd>`
/// was emitted so the child must inherit `<fd>` for `bwrap` to consume and close before `execve`.
/// Fails closed if a writable `cwd` needs mounting without an open `--bind-fd` descriptor (never
/// falls back to TOCTOU-prone pathname `--bind`). Mounting `tmpdir` before `cwd` ensures a `cwd`
/// inside `tmpdir` is never shadowed by `tmpdir`. Always uses a host-selected `tmpdir`, never binds
/// `/` or `$HOME` (or an ancestor of `$HOME`) read-write, and never passes `--new-session`.
pub(crate) fn build_bwrap_argv(
    cwd: Option<&Path>,
    pinned_cwd_fd: Option<i32>,
    tmpdir: &Path,
    home: Option<&Path>,
    child_env_pairs: &[(OsString, OsString)],
    program: &Path,
    args: &[OsString],
) -> Result<(Vec<OsString>, bool), String> {
    let mut out: Vec<OsString> = Vec::with_capacity(28 + child_env_pairs.len() * 3 + args.len());
    out.push(OsString::from("bwrap"));
    for flag in ["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"] {
        out.push(OsString::from(flag));
    }

    let home_canon = home.map(canonical_or_self);
    let cwd_to_bind = cwd.filter(|cwd_path| {
        let touches_home = home_canon
            .as_deref()
            .is_some_and(|h| is_ancestor_or_eq(cwd_path, h));
        cwd_path.is_absolute() && *cwd_path != Path::new("/") && !touches_home
    });

    // Mount host tmpdir (and /tmp if distinct) BEFORE cwd so a cwd inside tmpdir is never shadowed.
    let tmp_canon = canonical_or_self(tmpdir);
    let tmp_touches_home = home_canon
        .as_deref()
        .is_some_and(|h| is_ancestor_or_eq(&tmp_canon, h));
    if tmp_canon.is_absolute()
        && tmp_canon != Path::new("/")
        && !tmp_touches_home
        && cwd_to_bind != Some(tmp_canon.as_path())
    {
        out.push(OsString::from("--bind"));
        out.push(tmp_canon.as_os_str().to_os_string());
        out.push(tmp_canon.as_os_str().to_os_string());
    }
    let slash_tmp = Path::new(HOST_TMPDIR);
    if tmp_canon != slash_tmp && cwd_to_bind != Some(slash_tmp) && slash_tmp.is_dir() {
        out.push(OsString::from("--bind"));
        out.push(OsString::from(HOST_TMPDIR));
        out.push(OsString::from(HOST_TMPDIR));
    }

    let mut pass_pinned_fd = false;
    if let Some(cwd_path) = cwd_to_bind {
        let Some(fd) = pinned_cwd_fd else {
            return Err(format!(
                "sandboxed writable cwd {} requires bwrap --bind-fd (upgrade bubblewrap or pass {NO_OS_SANDBOX_FLAG} in tests)",
                cwd_path.display()
            ));
        };
        out.push(OsString::from("--bind-fd"));
        out.push(OsString::from(fd.to_string()));
        out.push(cwd_path.as_os_str().to_os_string());
        out.push(OsString::from("--chdir"));
        out.push(cwd_path.as_os_str().to_os_string());
        pass_pinned_fd = true;
    }

    out.push(OsString::from("--unshare-pid"));
    out.push(OsString::from("--die-with-parent"));
    // Apply child environment variables strictly INSIDE the sandbox after isolation is active,
    // so pane-supplied env overrides never reach the bwrap launcher's own dynamic linker.
    out.push(OsString::from("--clearenv"));
    for (k, v) in child_env_pairs {
        let kb = k.as_encoded_bytes();
        if kb.is_empty() || kb.contains(&b'=') || kb.contains(&0) {
            continue;
        }
        out.push(OsString::from("--setenv"));
        out.push(k.clone());
        out.push(v.clone());
    }
    out.push(OsString::from("--"));
    out.push(program.as_os_str().to_os_string());
    out.extend(args.iter().cloned());
    Ok((out, pass_pinned_fd))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_strings(v: Vec<OsString>) -> Vec<String> {
        v.into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect()
    }

    fn rw_binds(argv: &[String]) -> Vec<(&str, &str, &str)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i + 2 < argv.len() {
            if argv[i] == "--bind" || argv[i] == "--bind-fd" {
                out.push((argv[i].as_str(), argv[i + 1].as_str(), argv[i + 2].as_str()));
                i += 3;
            } else {
                i += 1;
            }
        }
        out
    }

    #[test]
    fn bwrap_argv_mounts_root_ro_binds_pinned_cwd_fd_and_host_tmpdir_without_home_rw() {
        let cwd = Path::new("/nonexistent-workspace/repo");
        let tmpdir = Path::new(HOST_TMPDIR);
        let home = Path::new("/nonexistent-home/alice");
        let prog = Path::new("/bin/sh");
        let args = vec![OsString::from("-c"), OsString::from("echo hi")];

        let child_env = vec![(OsString::from("PANE_VAR"), OsString::from("ok"))];
        let (raw, pass_fd) = build_bwrap_argv(
            Some(cwd),
            Some(3),
            tmpdir,
            Some(home),
            &child_env,
            prog,
            &args,
        )
        .expect("pinned fd");
        assert!(pass_fd, "--bind-fd requires inheriting pinned fd");
        // Missing --bind-fd for a writable cwd must fail closed (never pathname --bind).
        assert!(
            build_bwrap_argv(Some(cwd), None, tmpdir, Some(home), &child_env, prog, &args).is_err(),
            "writable cwd without --bind-fd must fail closed"
        );
        let argv = to_strings(raw);
        assert!(argv.contains(&"--clearenv".to_owned()));
        assert!(argv.windows(3).any(|w| w == ["--setenv", "PANE_VAR", "ok"]));
        assert_eq!(argv[0], "bwrap");
        assert!(argv.windows(3).any(|w| w == ["--ro-bind", "/", "/"]));
        assert!(argv.windows(2).any(|w| w == ["--dev", "/dev"]));
        assert!(argv.windows(2).any(|w| w == ["--proc", "/proc"]));
        assert!(argv.windows(2).any(|w| w == ["--chdir", "/nonexistent-workspace/repo"]));
        assert!(argv.contains(&"--unshare-pid".to_owned()));
        assert!(argv.contains(&"--die-with-parent".to_owned()));
        assert!(!argv.contains(&"--new-session".to_owned()));

        let binds = rw_binds(&argv);
        assert_eq!(
            binds,
            vec![
                ("--bind", "/tmp", "/tmp"),
                ("--bind-fd", "3", "/nonexistent-workspace/repo"),
            ]
        );
        assert!(!binds.iter().any(|(_, _, dst)| *dst == "/nonexistent-home/alice"));

        let sep = argv.iter().position(|a| a == "--").expect("separator");
        assert_eq!(&argv[sep + 1..], ["/bin/sh", "-c", "echo hi"]);
    }

    #[test]
    fn bwrap_argv_allows_workspace_under_home_without_binding_home_itself() {
        let home = Path::new("/nonexistent-home/alice");
        let workspace = Path::new("/nonexistent-home/alice/dev/project");
        let (raw, pass_fd) = build_bwrap_argv(
            Some(workspace),
            Some(3),
            Path::new(HOST_TMPDIR),
            Some(home),
            &[],
            Path::new("/bin/sh"),
            &[],
        )
        .expect("workspace under home");
        assert!(pass_fd);
        let argv = to_strings(raw);
        let binds = rw_binds(&argv);
        assert!(binds.contains(&("--bind-fd", "3", "/nonexistent-home/alice/dev/project")));
        assert!(!binds.iter().any(|(_, _, dst)| *dst == "/nonexistent-home/alice"));
    }

    #[test]
    fn bwrap_argv_never_binds_root_or_home_directly_rw_or_passes_unused_fd() {
        let home = Path::new("/nonexistent-home/alice");
        for bad_cwd in [
            Path::new("/"),
            Path::new("/nonexistent-home"),
            Path::new("/nonexistent-home/alice"),
        ] {
            let (raw, pass_fd) = build_bwrap_argv(
                Some(bad_cwd),
                Some(3),
                Path::new(HOST_TMPDIR),
                Some(home),
                &[],
                Path::new("/bin/sh"),
                &[],
            )
            .expect("non-bound cwd");
            assert!(!pass_fd, "must never inherit unused pinned fd for {bad_cwd:?}");
            let argv = to_strings(raw);
            let binds = rw_binds(&argv);
            assert_eq!(
                binds,
                vec![("--bind", "/tmp", "/tmp")],
                "must refuse RW bind of {bad_cwd:?}"
            );
        }
    }

    #[test]
    fn decide_os_sandbox_fails_closed_when_userns_works_but_bwrap_is_missing_or_broken() {
        assert_eq!(
            decide_os_sandbox(false, false, None, |_| false, || true),
            Ok(SandboxDecision::Unwrapped)
        );
        assert_eq!(
            decide_os_sandbox(true, true, None, |_| false, || true),
            Ok(SandboxDecision::Unwrapped)
        );
        assert_eq!(
            decide_os_sandbox(
                true,
                false,
                Some(PathBuf::from("/usr/bin/bwrap")),
                |_| true,
                || true,
            ),
            Ok(SandboxDecision::WrapBwrap(PathBuf::from("/usr/bin/bwrap")))
        );
        assert!(decide_os_sandbox(true, false, None, |_| false, || true).is_err());
        assert!(
            decide_os_sandbox(
                true,
                false,
                Some(PathBuf::from("/usr/bin/bwrap")),
                |_| false,
                || true,
            )
            .is_err()
        );
        assert_eq!(
            decide_os_sandbox(true, false, None, |_| false, || false),
            Ok(SandboxDecision::FallbackNoUserns)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn open_pinned_cwd_rejects_symlinks_and_pins_inode_against_toctou_swap() {
        let base = std::env::temp_dir().join(format!("tph-sbx-pin-{}", std::process::id()));
        let ws = base.join("ws");
        let sub = ws.join("sub");
        let outside = base.join("outside/nested");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&sub).expect("sub");
        std::fs::create_dir_all(&outside).expect("outside");
        let link = ws.join("escape");
        std::os::unix::fs::symlink(base.join("outside"), &link).expect("symlink");

        assert!(open_pinned_cwd(&link).is_err(), "leaf symlink refused");
        assert!(
            open_pinned_cwd(&link.join("nested")).is_err(),
            "intermediate symlink refused"
        );
        assert!(open_pinned_cwd(&ws.join("../outside")).is_err());

        let pinned = open_pinned_cwd(&sub).expect("pin real dir");
        assert_eq!(pinned.path, sub);
        let moved = base.join("moved-sub");
        std::fs::rename(&sub, &moved).expect("rename original dir");
        std::os::unix::fs::symlink(base.join("outside"), &sub).expect("swap symlink");
        let resolved_fd =
            std::fs::read_link(format!("/proc/self/fd/{}", pinned.fd.as_raw_fd())).expect("fd");
        assert_eq!(
            resolved_fd, moved,
            "pinned fd must stay bound to the original inode after symlink swap"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn live_bwrap_pins_cwd_against_swap_closes_bind_fd_and_enforces_ro_root_and_pid_ns() {
        let Some(bwrap) = crate::pty::resolve_program(std::ffi::OsStr::new("bwrap")).ok() else {
            return;
        };
        if !probe_bwrap(&bwrap) || !bwrap_supports_bind_fd(&bwrap) {
            return;
        }
        let base = std::env::temp_dir().join(format!("tph-bwrap-live-{}", std::process::id()));
        let ws = base.join("ws");
        let moved = base.join("moved-ws");
        let decoy = base.join("decoy");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&ws).expect("ws");
        std::fs::create_dir_all(&decoy).expect("decoy");
        std::fs::write(ws.join("marker.txt"), "ORIGINAL").expect("marker");
        std::fs::write(decoy.join("marker.txt"), "SWAPPED").expect("decoy marker");

        // Pin ws before any concurrent swap can happen.
        let pinned = open_pinned_cwd(&ws).expect("pin ws");
        // Clear FD_CLOEXEC on a dup so Command inherits it across exec(bwrap) just like SpawnPlan.
        // SAFETY: dup + fcntl on valid open descriptor we own.
        let raw_fd = unsafe { libc::dup(pinned.fd.as_raw_fd()) };
        assert!(raw_fd >= 3, "dup failed");
        // SAFETY: raw_fd is an open descriptor owned by this test.
        let pass_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        // SAFETY: clearing FD_CLOEXEC on pass_fd so bwrap --bind-fd consumes and closes it.
        assert_eq!(unsafe { libc::fcntl(pass_fd.as_raw_fd(), libc::F_SETFD, 0) }, 0);

        // Concurrent directory swap BEFORE bwrap runs: ws now points to decoy!
        std::fs::rename(&ws, &moved).expect("rename ws");
        std::fs::rename(&decoy, &ws).expect("swap decoy into ws");

        let home = std::env::var_os("HOME").map(PathBuf::from);
        let tmpdir = host_tmpdir(home.as_deref());
        let fd_num = pass_fd.as_raw_fd();
        let script = format!(
            "cat marker.txt; echo; touch inside.txt; \
             if [ -e /proc/self/fd/{fd_num} ]; then echo FD_LEAKED; else echo FD_CLOSED; fi; \
             if touch /tph-ro-check 2>/dev/null; then echo RO_FAIL; else echo RO_OK; fi; \
             echo PID=$$"
        );
        let live_env = vec![
            (
                OsString::from("PATH"),
                std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin")),
            ),
            (OsString::from("INSIDE_ONLY"), OsString::from("yes")),
        ];
        let (argv, should_pass) = build_bwrap_argv(
            Some(&pinned.path),
            Some(fd_num),
            &tmpdir,
            home.as_deref(),
            &live_env,
            Path::new("/bin/sh"),
            &[OsString::from("-c"), OsString::from(script)],
        )
        .expect("live bwrap argv");
        assert!(should_pass);
        let out = Command::new(&bwrap)
            .args(&argv[1..])
            .output()
            .expect("run bwrap");
        drop(pass_fd);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "bwrap failed: stdout={stdout} stderr={stderr}");
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(lines.first().copied(), Some("ORIGINAL"), "must mount pinned inode, got {stdout}");
        assert!(lines.contains(&"FD_CLOSED"), "bwrap --bind-fd must close fd before exec: {stdout}");
        assert!(lines.contains(&"RO_OK"), "root must be read-only: {stdout}");
        let pid: u32 = lines
            .iter()
            .find_map(|l| l.strip_prefix("PID="))
            .expect("PID line")
            .parse()
            .expect("pid int");
        assert!(pid < 10, "expected isolated PID namespace, got pid={pid}");
        assert!(moved.join("inside.txt").exists(), "write must land in original pinned inode");
        assert!(!ws.join("inside.txt").exists(), "write must NOT land in swapped decoy dir");
        eprintln!("live_bwrap_verified: ORIGINAL + FD_CLOSED + RO_OK + pid={pid}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pane_supplied_env_never_reaches_bwrap_launcher_or_controls_bind_mounts() {
        let kv = |k: &str, v: &str| (OsString::from(k), OsString::from(v));
        let explicit = [
            kv("TMPDIR", "/etc"),
            kv("LD_AUDIT", "/evil/audit.so"),
            kv("GLIBC_TUNABLES", "glibc.malloc.check=1"),
            kv("PANE_CUSTOM", "inside-only"),
        ];
        let plan = crate::pty::SpawnPlan::new(&[OsString::from("/bin/sh")], None, true, &explicit)
            .expect("plan");
        let (argv, envp) = plan.debug_argv_envp();
        // Loader injection variables are stripped in every mode (bwrap or no-userns fallback).
        assert!(
            !envp
                .iter()
                .any(|e| e.starts_with("LD_AUDIT=") || e.starts_with("GLIBC_TUNABLES=")),
            "loader injection vars leaked into envp: {envp:?}"
        );
        assert!(
            !argv
                .iter()
                .any(|a| a == "LD_AUDIT" || a == "GLIBC_TUNABLES"),
            "loader injection vars leaked into argv: {argv:?}"
        );
        assert!(
            !argv
                .windows(3)
                .any(|w| (w[0] == "--bind" || w[0] == "--bind-fd") && w[2] == "/etc"),
            "pane-supplied TMPDIR must never become a bwrap bind mount: {argv:?}"
        );
        if argv.first().map(String::as_str) == Some("bwrap") {
            // Wrapped mode: bwrap launcher envp has ZERO pane overrides; child gets them via --clearenv --setenv.
            assert!(
                !envp
                    .iter()
                    .any(|e| e.starts_with("PANE_CUSTOM=") || e == "TMPDIR=/etc"),
                "pane-supplied env leaked into bwrap launcher envp: {envp:?}"
            );
            assert!(argv.contains(&"--clearenv".to_owned()), "{argv:?}");
            assert!(
                argv.windows(3)
                    .any(|w| w == ["--setenv", "PANE_CUSTOM", "inside-only"]),
                "allowed pane override must reach child via --setenv: {argv:?}"
            );
        } else {
            // No-userns fallback: allowed explicit overrides go directly to child envp while loader vars stay stripped.
            assert!(
                envp.iter().any(|e| e == "PANE_CUSTOM=inside-only"),
                "fallback child envp missing allowed explicit var: {envp:?}"
            );
        }
        // Deterministically verify wrapped bwrap argv & host-only launcher_env regardless of host userns.
        let host_only = crate::pty::launcher_env(
            [kv("PATH", "/usr/bin"), kv("LD_AUDIT", "/host-evil.so")].into_iter(),
        );
        assert_eq!(host_only, vec![kv("PATH", "/usr/bin")]);
        let child_pairs = crate::pty::child_env([kv("PATH", "/usr/bin")].into_iter(), true, &explicit);
        let (wrapped_raw, _) = build_bwrap_argv(
            None,
            None,
            Path::new(HOST_TMPDIR),
            None,
            &child_pairs,
            Path::new("/bin/sh"),
            &[],
        )
        .expect("deterministic wrapped argv");
        let wrapped = to_strings(wrapped_raw);
        assert!(wrapped.contains(&"--clearenv".to_owned()));
        assert!(
            wrapped
                .windows(3)
                .any(|w| w == ["--setenv", "PANE_CUSTOM", "inside-only"])
        );
        assert!(
            !wrapped
                .iter()
                .any(|a| a == "LD_AUDIT" || a == "GLIBC_TUNABLES")
        );
    }
}
