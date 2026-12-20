use std::io::{self, BufRead, BufReader};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use toshi_pty_exec::process_group::*;
use toshi_pty_exec::pty::spawn_lock;

struct Reap(Child);

impl Drop for Reap {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(script: &str, group: libc::pid_t) -> io::Result<Reap> {
    let _guard = spawn_lock();
    Command::new("/bin/sh")
        .args(["-c", script])
        .process_group(group)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map(Reap)
}

#[test]
fn observing_exit_does_not_consume_status() -> io::Result<()> {
    for code in [0, 7] {
        let mut child = spawn(&format!("exit {code}"), 0)?;
        let pid = child_pid(&child.0)?;
        assert!(wait_unreaped(pid));
        assert_eq!(has_exited(pid)?, Some(code == 0));
        assert_eq!(child.0.wait()?.code(), Some(code));
        assert!(!wait_unreaped(pid));
        assert!(verify_group_dead(pid, Duration::ZERO));
        assert!(DetachedIdentity::capture(pid).is_none());
        signal_group(pid, 0)?;
    }
    Ok(())
}

#[test]
fn immediate_and_graceful_termination_preserve_wait_status() -> io::Result<()> {
    for graceful in [false, true] {
        let mut child = spawn("trap '' TERM; echo ready; read line", 0)?;
        let pid = child_pid(&child.0)?;
        let stdout = child
            .0
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no stdout"))?;
        let mut ready = String::new();
        BufReader::new(stdout).read_line(&mut ready)?;
        assert_eq!(ready, "ready\n");
        assert_eq!(has_exited(pid)?, None);
        assert!(!verify_group_dead(pid, Duration::ZERO));
        kill_group_for(pid, graceful)?;
        assert!(wait_unreaped(pid));
        assert_eq!(has_exited(pid)?, Some(false));
        assert_eq!(child.0.wait()?.signal(), Some(libc::SIGKILL));
    }
    Ok(())
}

#[test]
fn detached_identity_only_targets_members_after_leader_reaped() -> io::Result<()> {
    let mut leader = spawn("read line", 0)?;
    let pid = child_pid(&leader.0)?;
    let mut member = spawn("read line", pid)?;
    let live = DetachedIdentity::from_pgid(pid);
    assert_eq!(live.pgid(), pid);
    assert!(!live.is_alive());
    live.kill();
    assert_eq!(has_exited(pid)?, None);
    drop(leader.0.stdin.take());
    leader.0.wait()?;
    let detached =
        DetachedIdentity::capture(pid).ok_or_else(|| io::Error::other("no remaining member"))?;
    assert!(detached.is_alive());
    assert!(!detached.verify_dead(Duration::ZERO));
    detached.kill();
    assert!(wait_unreaped(child_pid(&member.0)?));
    assert_eq!(member.0.wait()?.signal(), Some(libc::SIGKILL));
    assert!(detached.verify_dead(Duration::from_secs(1)));
    Ok(())
}

#[test]
fn invalid_group_ids_never_select_a_signal_broadcast() {
    for id in [i32::MIN, -1, 0, 1] {
        assert!(matches!(signal_group(id,0),Err(e) if e.kind()==io::ErrorKind::InvalidInput));
        assert!(DetachedIdentity::capture(id).is_none());
        assert!(!verify_group_dead(id, Duration::ZERO));
    }
}
