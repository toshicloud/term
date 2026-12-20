//! Process-group supervision without reaping the leader prematurely.
//!
//! Launch children in their own process groups, for example with
//! [`CommandExt::process_group(0)`](std::os::unix::process::CommandExt::process_group).
//! Keep the leader unreaped until after signaling so its PID cannot be
//! reassigned. The caller remains responsible for [`Child::wait`].

use std::io;
use std::process::Child;
use std::thread;
use std::time::{Duration, Instant};

/// Converts a child's ID to the platform's signed PID type.
pub fn child_pid(child: &Child) -> io::Result<libc::pid_t> {
    child
        .id()
        .try_into()
        .map_err(|_| io::ErrorKind::InvalidInput.into())
}

/// `None` while `pid` runs, then whether it exited with code 0 (not by a signal), without reaping it.
pub fn has_exited(pid: libc::pid_t) -> io::Result<Option<bool>> {
    peek_exit(pid, libc::WNOHANG)
}

/// Blocks until `pid` exits, without reaping it; false when it is no child of ours to wait for.
pub fn wait_unreaped(pid: libc::pid_t) -> bool {
    peek_exit(pid, 0).is_ok_and(|exited| exited.is_some())
}

/// `waitid` on `pid` with `options` beside `WEXITED | WNOWAIT`: whether it exited with code 0, never reaping it.
fn peek_exit(pid: libc::pid_t, options: libc::c_int) -> io::Result<Option<bool>> {
    if pid <= 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: siginfo_t is a C record with a valid all-zero value. waitid writes to it without reaping.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        loop {
            if libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT | options,
            ) == 0
            {
                return Ok((info.si_pid() != 0)
                    .then(|| info.si_code == libc::CLD_EXITED && info.si_status() == 0));
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

// kill(0, sig) and kill(-1, sig) are *not* single-group operations.
fn gone(pid: libc::pid_t) -> bool {
    // SAFETY: signal zero tests for existence without delivering a signal.
    unsafe {
        libc::kill(pid, 0) != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

/// Checks for an empty group, retrying SIGKILL until empty or timed out.
/// Use only while the group is known to be yours. For a reaped leader use
/// [`DetachedIdentity::verify_dead`] instead. A zero timeout only probes.
pub fn verify_group_dead(pgid: libc::pid_t, timeout: Duration) -> bool {
    if pgid <= 1 {
        return false;
    }
    let start = Instant::now();
    while !gone(-pgid) {
        let left = timeout.saturating_sub(start.elapsed());
        if left.is_zero() {
            return false;
        }
        let _ = kill_group(pgid);
        thread::sleep(left.min(Duration::from_millis(5)));
    }
    true
}

/// Identity of a group that may outlive its leader. Checks are best effort:
/// no portable operation can atomically check identity and signal a group.
#[derive(Clone, Copy, Debug)]
pub struct DetachedIdentity {
    pgid: libc::pid_t,
    #[cfg(target_os = "linux")]
    min_starttime: u64,
}

impl DetachedIdentity {
    /// Returns the recorded process group ID.
    pub fn pgid(&self) -> libc::pid_t {
        self.pgid
    }

    /// Records a group if members remain. On Linux, excludes zombies and
    /// records the earliest start time among the observed live members.
    pub fn capture(pid: libc::pid_t) -> Option<Self> {
        if pid <= 1 {
            return None;
        }
        // SAFETY: signal zero probes the group without sending a signal.
        if unsafe { libc::kill(-pid, 0) } != 0 {
            return None;
        }
        Some(Self {
            pgid: pid,
            #[cfg(target_os = "linux")]
            min_starttime: member_start_times(pid).min()?,
        })
    }

    /// Records a known group without sampling its members. Prefer [`Self::capture`]
    /// after reaping: this constructor has no Linux start-time lower bound.
    pub fn from_pgid(pgid: libc::pid_t) -> Self {
        Self {
            pgid,
            #[cfg(target_os = "linux")]
            min_starttime: 0,
        }
    }

    /// Returns true only if the leader PID is absent and members remain.
    /// On Linux a later child forked by an original member still counts.
    pub fn is_alive(&self) -> bool {
        if self.pgid <= 1 {
            return false;
        }
        let leader_gone = gone(self.pgid);
        #[cfg(target_os = "linux")]
        let alive = || member_start_times(self.pgid).any(|start| start >= self.min_starttime);
        #[cfg(not(target_os = "linux"))]
        // SAFETY: signal zero only probes the group.
        let alive = || unsafe { libc::kill(-self.pgid, 0) } == 0;
        leader_gone && alive()
    }

    /// Sends SIGKILL only if this detached identity is still live.
    pub fn kill(&self) {
        if self.is_alive() {
            let _ = kill_group(self.pgid);
        }
    }

    /// Retries termination until this identity disappears or the timeout expires.
    pub fn verify_dead(&self, timeout: Duration) -> bool {
        let start = Instant::now();
        while self.is_alive() {
            let left = timeout.saturating_sub(start.elapsed());
            if left.is_zero() {
                return false;
            }
            self.kill();
            thread::sleep(left.min(Duration::from_millis(5)));
        }
        true
    }
}

#[cfg(target_os = "linux")]
fn member_start_times(pgid: libc::pid_t) -> impl Iterator<Item = u64> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(move |entry| {
            let pid: libc::pid_t = entry.ok()?.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
            // Field 2 (comm) may contain spaces, parentheses or non-UTF-8 bytes.
            let end = stat.iter().rposition(|&b| b == b')')?;
            let mut fields = std::str::from_utf8(&stat[end + 1..])
                .ok()?
                .split_ascii_whitespace();
            if fields.next()? == "Z" || fields.nth(1)?.parse::<libc::pid_t>().ok()? != pgid {
                return None;
            }
            // Fields 3 through 5 consumed; starttime is field 22.
            fields.nth(16)?.parse().ok()
        })
}

/// Sends SIGKILL immediately unless `graceful` requests a SIGTERM grace
/// period of up to 300 ms. Never reaps the leader.
pub fn kill_group_for(pid: libc::pid_t, graceful: bool) -> io::Result<()> {
    if graceful {
        kill_group_graceful(pid)
    } else {
        kill_group(pid)
    }
}

/// How long a group's leader gets to exit after SIGTERM before the group is killed.
const TERM_GRACE_STEPS: u32 = 30;
const TERM_GRACE_STEP: Duration = Duration::from_millis(10);

// WNOWAIT keeps the leader's PID pinned until the caller reaps it.
fn kill_group_graceful(pid: libc::pid_t) -> io::Result<()> {
    signal_group(pid, libc::SIGTERM)?;
    for _ in 0..TERM_GRACE_STEPS {
        if has_exited(pid).is_ok_and(|exited| exited.is_some()) {
            break;
        }
        if gone(-pid) {
            // The whole group is gone, so its id may already be someone else's: no SIGKILL.
            return Ok(());
        }
        thread::sleep(TERM_GRACE_STEP);
    }
    kill_group(pid)
}

/// Sends SIGKILL to the group with the given positive ID.
pub fn kill_group(pid: libc::pid_t) -> io::Result<()> {
    signal_group(pid, libc::SIGKILL)
}

/// Signals a process group. An absent group is already settled.
/// Rejects IDs below 2 to avoid process-wide or system-wide signal targets.
pub fn signal_group(pid: libc::pid_t, signal: libc::c_int) -> io::Result<()> {
    if pid <= 1 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: negating a validated group ID targets just that group.
    if unsafe { libc::kill(-pid, signal) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ESRCH) => Ok(()),
        // macOS answers EPERM when no member of the group can take the signal: one already exiting or a
        // zombie can't, and neither can a live one that changed its user, as through sudo. A null signal to
        // the leader alone tells them apart: our own exiting or zombie leader still answers it, or is gone.
        #[cfg(target_vendor = "apple")]
        Some(libc::EPERM) => {
            // SAFETY: the same owned, unreaped leader's pid; signal 0 only asks whether it may be signaled.
            let leader = unsafe { libc::kill(pid, 0) };
            if leader == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                Ok(())
            } else {
                Err(error)
            }
        }
        _ => Err(error),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn current_group_includes_our_process_start_time() -> io::Result<()> {
        // SAFETY: getpgrp only queries the calling process's group.
        let group = unsafe { libc::getpgrp() };
        let stat = std::fs::read_to_string("/proc/self/stat")?;
        let start = stat
            .rsplit_once(')')
            .and_then(|(_, fields)| fields.split_whitespace().nth(19)?.parse::<u64>().ok())
            .ok_or_else(|| io::Error::other("missing process start time"))?;
        assert!(member_start_times(group).any(|time| time == start));
        Ok(())
    }
}
