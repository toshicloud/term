//! `CheckForeground` tripwire inspection (`0x05`).

/// Binaries whose presence in the foreground process group trips the lease.
const DENYLIST: &[&str] = &[
    "sudo", "sudo-rs", "su", "ssh", "passwd", "pinentry", "gpg", "docker", "kubectl",
];

/// Whether `name` (a basename) is denylisted.
pub(crate) fn denylisted(name: &str) -> bool {
    DENYLIST.contains(&name) || name.starts_with("pinentry-")
}

/// Canonical mode with echo off: a password prompt.
pub(crate) fn password_prompt(lflag: libc::tcflag_t) -> bool {
    (lflag & libc::ICANON) != 0 && (lflag & libc::ECHO) == 0
}

/// Best-effort non-blocking metadata snapshot of a PTY's foreground state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ForegroundSnapshot {
    pub(crate) foreground_process: Option<String>,
    pub(crate) password_prompt: bool,
}

/// Best-effort non-blocking snapshot of the foreground process name and password-prompt state.
///
/// Unlike [`check`], this never fails closed or records errors: any unavailable `tcgetpgrp`,
/// `tcgetattr`, or `/proc` entry simply degrades to `None` / `false`.
pub(crate) fn snapshot(master_fd: i32) -> ForegroundSnapshot {
    // SAFETY: tcgetpgrp only queries the terminal.
    let pgrp = unsafe { libc::tcgetpgrp(master_fd) };
    let foreground_process = if pgrp > 0 {
        snapshot_process(std::path::Path::new("/proc"), pgrp)
    } else {
        None
    };
    // SAFETY: a zeroed termios is a valid out-buffer.
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: `t` is valid for writes.
    let password_prompt = if unsafe { libc::tcgetattr(master_fd, &raw mut t) } == 0 {
        password_prompt(t.c_lflag)
    } else {
        false
    };
    ForegroundSnapshot {
        foreground_process,
        password_prompt,
    }
}

/// Reads the sanitized `/proc/<pid>/comm` basename if available.
#[cfg(target_os = "linux")]
fn read_comm(proc: &std::path::Path, pid: i32) -> Option<String> {
    let raw = std::fs::read_to_string(proc.join(pid.to_string()).join("comm")).ok()?;
    let clean: String = raw
        .trim_end_matches(['\n', '\r'])
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    (!clean.is_empty()).then_some(clean)
}

/// Best-effort O(1) foreground process name for `pgrp` under `proc`: reads only
/// `/proc/<pgrp>/comm` directly so the single-threaded holder event loop never performs a
/// system-wide `/proc` scan. Degrades to `None` if the group leader exited or is unreadable.
#[cfg(target_os = "linux")]
fn snapshot_process(proc: &std::path::Path, pgrp: libc::pid_t) -> Option<String> {
    read_comm(proc, pgrp)
}

#[cfg(not(target_os = "linux"))]
fn snapshot_process(_proc: &std::path::Path, _pgrp: libc::pid_t) -> Option<String> {
    None
}

/// Reason given whenever the foreground group could not be fully inspected.
const FAIL_CLOSED: &str = "foreground inspection failed (fail-closed)";

/// Inspects the PTY behind `master_fd`; returns `(tripped, reason)`.
///
/// Fails closed: an unknown foreground group, an unreadable `/proc`, an unreadable status
/// or a group in which no live process could be verified all trip the lease.
pub(crate) fn check(master_fd: i32) -> (bool, String) {
    let mut reasons: Vec<String> = Vec::new();
    // SAFETY: tcgetpgrp only queries the terminal.
    let pgrp = unsafe { libc::tcgetpgrp(master_fd) };
    if pgrp <= 0 {
        reasons.push(format!(
            "{FAIL_CLOSED}: foreground process group unavailable"
        ));
    } else {
        // SAFETY: geteuid has no preconditions.
        let me = unsafe { libc::geteuid() };
        inspect_group(std::path::Path::new("/proc"), pgrp, me, &mut reasons);
    }
    // SAFETY: a zeroed termios is a valid out-buffer.
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: `t` is valid for writes.
    if unsafe { libc::tcgetattr(master_fd, &raw mut t) } != 0 {
        reasons.push(format!("{FAIL_CLOSED}: terminal attributes unavailable"));
    } else if password_prompt(t.c_lflag) {
        reasons.push("terminal in canonical mode with echo off (password prompt)".to_string());
    }
    (!reasons.is_empty(), reasons.join("; "))
}

/// What inspecting one foreground pid found.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
enum Pid {
    /// Exited before it could be read.
    Gone,
    /// Read and running as our euid.
    Verified,
    /// Foreign, or unreadable; a reason was recorded.
    Failed,
}

/// Inspects every member of `pgrp` under `proc`, recording a reason for each finding.
#[cfg(target_os = "linux")]
fn inspect_group(
    proc: &std::path::Path,
    pgrp: libc::pid_t,
    me: libc::uid_t,
    reasons: &mut Vec<String>,
) {
    let mut members = vec![pgrp];
    match std::fs::read_dir(proc) {
        Ok(rd) => {
            for e in rd.flatten() {
                let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else {
                    continue;
                };
                if pid != pgrp && proc_pgrp(proc, pid) == Some(pgrp) {
                    members.push(pid);
                }
            }
        }
        Err(e) => reasons.push(format!("{FAIL_CLOSED}: reading {}: {e}", proc.display())),
    }
    let mut verified = 0usize;
    for pid in members {
        if inspect_pid(proc, pid, me, reasons) == Pid::Verified {
            verified += 1;
        }
    }
    if verified == 0 {
        reasons.push(format!(
            "{FAIL_CLOSED}: no live process in foreground group {pgrp} verified"
        ));
    }
}

#[cfg(target_os = "linux")]
fn proc_pgrp(proc: &std::path::Path, pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(proc.join(pid.to_string()).join("stat")).ok()?;
    // `pid (comm) state ppid pgrp ...`; comm may contain spaces and parens.
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(2)?.parse().ok()
}

#[cfg(target_os = "linux")]
fn inspect_pid(
    proc: &std::path::Path,
    pid: i32,
    me: libc::uid_t,
    reasons: &mut Vec<String>,
) -> Pid {
    let dir = proc.join(pid.to_string());
    let status = match std::fs::read_to_string(dir.join("status")) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Pid::Gone,
        Err(e) => {
            reasons.push(format!(
                "{FAIL_CLOSED}: foreground pid {pid} status unreadable: {e}"
            ));
            return Pid::Failed;
        }
    };
    let euid = status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))
        .and_then(|v| v.split_whitespace().nth(1))
        .and_then(|v| v.parse::<libc::uid_t>().ok());
    let outcome = match euid {
        Some(u) if u == me => Pid::Verified,
        Some(u) => {
            reasons.push(format!("foreground pid {pid} runs as euid {u}"));
            Pid::Failed
        }
        None => {
            reasons.push(format!("foreground pid {pid}: euid unreadable"));
            Pid::Failed
        }
    };
    let mut names = Vec::new();
    if let Ok(c) = std::fs::read_to_string(dir.join("comm")) {
        names.push(c.trim_end_matches('\n').to_string());
    }
    if let Ok(c) = std::fs::read(dir.join("cmdline")) {
        let argv0 = c.split(|&b| b == 0).next().unwrap_or(&[]);
        let base = argv0.rsplit(|&b| b == b'/').next().unwrap_or(argv0);
        names.push(String::from_utf8_lossy(base).into_owned());
    }
    if let Some(n) = names.iter().find(|n| denylisted(n)) {
        reasons.push(format!("foreground pid {pid} is {n}"));
    }
    outcome
}

/// No process inspection on this platform: always fails closed.
#[cfg(not(target_os = "linux"))]
fn inspect_group(
    _proc: &std::path::Path,
    _pgrp: libc::pid_t,
    _me: libc::uid_t,
    reasons: &mut Vec<String>,
) {
    reasons.push(format!("{FAIL_CLOSED}: process inspection unsupported"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denylist_matches_names_and_pinentry_prefix() {
        for n in ["sudo", "sudo-rs", "ssh", "pinentry-curses", "kubectl"] {
            assert!(denylisted(n), "{n}");
        }
        for n in ["sh", "sshd-helper", "pinentryx", "vim"] {
            assert!(!denylisted(n), "{n}");
        }
    }

    #[test]
    fn password_prompt_needs_icanon_without_echo() {
        assert!(password_prompt(libc::ICANON));
        assert!(!password_prompt(libc::ICANON | libc::ECHO));
        assert!(!password_prompt(0));
    }

    #[test]
    fn bad_master_fd_fails_closed() {
        let (tripped, reason) = check(-1);
        assert!(tripped);
        assert!(reason.contains(FAIL_CLOSED), "{reason}");
    }

    #[cfg(target_os = "linux")]
    fn fake_proc(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tph-fg-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            panic!("fake proc: {e}");
        }
        dir
    }

    #[cfg(target_os = "linux")]
    fn write(p: &std::path::Path, s: &str) {
        if let Some(d) = p.parent()
            && let Err(e) = std::fs::create_dir_all(d)
        {
            panic!("{}: {e}", d.display());
        }
        if let Err(e) = std::fs::write(p, s) {
            panic!("{}: {e}", p.display());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn uninspectable_group_or_status_fails_closed() {
        // SAFETY: geteuid has no preconditions.
        let me = unsafe { libc::geteuid() };
        let proc = fake_proc("gone");
        // No such /proc root at all.
        let mut r = Vec::new();
        inspect_group(&proc.join("missing"), 4242, me, &mut r);
        assert!(r.iter().any(|s| s.contains("reading")), "{r:?}");
        assert!(r.iter().any(|s| s.contains("verified")), "{r:?}");
        // Group leader gone and nobody else in the group.
        let mut r = Vec::new();
        inspect_group(&proc, 4242, me, &mut r);
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].contains(FAIL_CLOSED), "{r:?}");
        // Status present but unreadable (a directory: EISDIR, not NotFound).
        if let Err(e) = std::fs::create_dir_all(proc.join("4242/status")) {
            panic!("{e}");
        }
        let mut r = Vec::new();
        inspect_group(&proc, 4242, me, &mut r);
        assert!(r.iter().any(|s| s.contains("status unreadable")), "{r:?}");
        let _ = std::fs::remove_dir_all(&proc);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn verified_member_of_own_uid_clears() {
        // SAFETY: geteuid has no preconditions.
        let me = unsafe { libc::geteuid() };
        let proc = fake_proc("ok");
        write(
            &proc.join("4242/status"),
            &format!("Name:\tsh\nUid:\t{me}\t{me}\t{me}\t{me}\n"),
        );
        write(&proc.join("4242/comm"), "sh\n");
        let mut r = Vec::new();
        inspect_group(&proc, 4242, me, &mut r);
        assert!(r.is_empty(), "{r:?}");
        write(&proc.join("4242/comm"), "sudo\n");
        let mut r = Vec::new();
        inspect_group(&proc, 4242, me, &mut r);
        assert!(r.iter().any(|s| s.contains("is sudo")), "{r:?}");
        let _ = std::fs::remove_dir_all(&proc);
    }

    #[test]
    fn snapshot_on_bad_fd_degrades_gracefully() {
        assert_eq!(snapshot(-1), ForegroundSnapshot::default());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn snapshot_process_reads_leader_in_o1_and_omits_when_leader_absent() {
        let proc = fake_proc("snap");
        assert_eq!(snapshot_process(&proc.join("missing"), 4242), None);
        assert_eq!(snapshot_process(&proc, 4242), None);
        // Another member exists, but leader /proc/4242/comm is absent: O(1) lookup omits metadata
        // rather than scanning all of /proc on the event loop.
        write(&proc.join("4243/stat"), "4243 (vim) S 1 4242 4242 0\n");
        write(&proc.join("4243/comm"), "vim\n");
        assert_eq!(snapshot_process(&proc, 4242), None);
        // Direct leader read succeeds and strips control characters.
        write(&proc.join("4242/comm"), "vi\x1bm\n");
        assert_eq!(snapshot_process(&proc, 4242).as_deref(), Some("vim"));
        write(&proc.join("4242/comm"), "python3\n");
        assert_eq!(snapshot_process(&proc, 4242).as_deref(), Some("python3"));
        let _ = std::fs::remove_dir_all(&proc);
    }
}
