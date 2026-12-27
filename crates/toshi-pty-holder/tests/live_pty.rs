//! Live-PTY tests: a real `toshi-pty-holder` running `/bin/sh`.
#![cfg(target_os = "linux")]

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_toshi-pty-holder");
const TOKEN: [u8; 32] = *b"0123456789abcdef0123456789ABCDEF";
const T_OUTPUT_DELTA: u8 = 0x81;
const T_SNAPSHOT: u8 = 0x82;
const T_ATTENTION: u8 = 0x83;
const T_EXITED: u8 = 0x84;
const T_SCREEN_REPLY: u8 = 0x85;
const T_FOREGROUND_STATUS: u8 = 0x86;

fn must<T, E: std::fmt::Display>(r: Result<T, E>, what: &str) -> T {
    match r {
        Ok(v) => v,
        Err(e) => panic!("{what}: {e}"),
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// A unique scratch directory, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "tph-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        );
        let mut base = std::env::temp_dir();
        // The socket path must stay <= 55 bytes: `<base>/<name>/k/p.sock`.
        if base.join(&name).join("k/p.sock").as_os_str().len() > 55 {
            base = PathBuf::from("/tmp");
        }
        let dir = base.join(name);
        must(std::fs::create_dir_all(&dir), "scratch dir");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Holder {
    child: Child,
    ready: String,
    sock: PathBuf,
    state: PathBuf,
    // Last field: removed after the holder is reaped.
    dir: Scratch,
}

struct Spawn<'a> {
    cmd: &'a [&'a str],
    sock_dir: Option<PathBuf>,
    sandboxed: bool,
    env: &'a [(&'a str, &'a str)],
    /// Sent after the token on `--token-fd`; empty sends the bare 32-byte token.
    child_env: &'a [(&'a str, &'a str)],
}

impl Default for Spawn<'_> {
    fn default() -> Self {
        Self {
            cmd: &["/bin/sh"],
            sock_dir: None,
            sandboxed: false,
            env: &[],
            child_env: &[],
        }
    }
}

fn cloexec_pipe() -> (i32, i32) {
    let mut fds = [-1; 2];
    // SAFETY: `fds` is a valid two-element array.
    assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
    (fds[0], fds[1])
}

fn spawn_in(dir: Scratch, opts: Spawn<'_>) -> Holder {
    let state = dir.0.join("s");
    let sock_dir = opts.sock_dir.unwrap_or_else(|| dir.0.join("k"));
    let (tok_r, tok_w) = cloexec_pipe();
    let (ready_r, ready_w) = cloexec_pipe();
    // SAFETY: we own the fresh descriptors.
    let mut tok_w = unsafe { File::from_raw_fd(tok_w) };
    let mut secret = TOKEN.to_vec();
    if !opts.child_env.is_empty() {
        let n = u32::try_from(opts.child_env.len()).unwrap_or(u32::MAX);
        secret.extend_from_slice(&n.to_be_bytes());
        for (k, v) in opts.child_env {
            for part in [k, v] {
                let len = u32::try_from(part.len()).unwrap_or(u32::MAX);
                secret.extend_from_slice(&len.to_be_bytes());
                secret.extend_from_slice(part.as_bytes());
            }
        }
    }
    must(tok_w.write_all(&secret), "write token");
    drop(tok_w);
    let mut cmd = Command::new(BIN);
    cmd.args(["--pane-id", "p", "--state-dir"])
        .arg(&state)
        .arg("--sock-dir")
        .arg(&sock_dir)
        .args(["--cols", "80", "--rows", "24", "--owner-kind", "human"])
        .args(["--owner-principal-id", "u1", "--share-mode", "user_only"])
        .args(["--token-fd", "3", "--ready-fd", "4", "--title", "t"]);
    if opts.sandboxed {
        cmd.arg("--sandboxed");
    }
    cmd.arg("--").args(opts.cmd);
    cmd.env("PS1", "$ ")
        .env_remove("ENV")
        .env_remove("TERM")
        .env_remove("COLORTERM")
        .env_remove("SSH_AUTH_SOCK")
        .env_remove("GPG_AGENT_INFO")
        .envs(opts.env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    // SAFETY: only async-signal-safe fcntl/dup2 run between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            let t = libc::fcntl(tok_r, libc::F_DUPFD_CLOEXEC, 100);
            let r = libc::fcntl(ready_w, libc::F_DUPFD_CLOEXEC, 100);
            if t < 0 || r < 0 || libc::dup2(t, 3) < 0 || libc::dup2(r, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = must(cmd.spawn(), "spawn holder");
    // SAFETY: closing our copies of the ends handed to the holder.
    unsafe {
        libc::close(tok_r);
        libc::close(ready_w);
    }
    // SAFETY: we own the read end.
    let mut rd = BufReader::new(unsafe { File::from_raw_fd(ready_r) });
    let mut ready = String::new();
    must(rd.read_line(&mut ready), "read ready line");
    Holder {
        child,
        ready,
        sock: sock_dir.join("p.sock"),
        state,
        dir,
    }
}

fn spawn(opts: Spawn<'_>) -> Holder {
    let h = spawn_in(Scratch::new(), opts);
    assert!(
        h.ready.starts_with("{\"ok\":true,\"pid\":"),
        "ready: {}",
        h.ready
    );
    h
}

impl Holder {
    fn wait(&mut self, within: Duration) -> Option<ExitStatus> {
        let end = Instant::now() + within;
        while Instant::now() < end {
            if let Ok(Some(s)) = self.child.try_wait() {
                return Some(s);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    fn manifest(&self) -> String {
        must(
            std::fs::read_to_string(self.state.join("p.json")),
            "manifest",
        )
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            // SAFETY: signalling our own child.
            unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
            if self.wait(Duration::from_secs(5)).is_none() {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
}

struct Conn {
    s: UnixStream,
    buf: Vec<u8>,
}

fn handshake(sock: &Path, magic: &[u8; 4], token: &[u8; 32]) -> (UnixStream, Option<u8>) {
    let mut s = must(UnixStream::connect(sock), "connect");
    let mut hs = magic.to_vec();
    hs.extend_from_slice(token);
    must(s.write_all(&hs), "handshake");
    must(s.set_read_timeout(Some(Duration::from_secs(5))), "timeout");
    let mut b = [0u8; 1];
    let reply = match s.read(&mut b) {
        Ok(1) => Some(b[0]),
        _ => None,
    };
    (s, reply)
}

fn connect(sock: &Path) -> Conn {
    let (s, reply) = handshake(sock, b"TPTH", &TOKEN);
    assert_eq!(reply, Some(0x01), "handshake accepted");
    Conn { s, buf: Vec::new() }
}

impl Conn {
    fn send(&mut self, kind: u8, payload: &[u8]) {
        let mut f = (payload.len() as u32).to_be_bytes().to_vec();
        f.push(kind);
        f.extend_from_slice(payload);
        must(self.s.write_all(&f), "send frame");
    }

    fn input(&mut self, s: &str) {
        self.send(0x01, s.as_bytes());
    }

    fn take_frame(&mut self) -> Option<(u8, Vec<u8>)> {
        if self.buf.len() < 5 {
            return None;
        }
        let len = u32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if self.buf.len() < 5 + len {
            return None;
        }
        let kind = self.buf[4];
        let body = self.buf[5..5 + len].to_vec();
        self.buf.drain(..5 + len);
        Some((kind, body))
    }

    /// Reads frames until `pred` accepts one, within `within`.
    fn wait_for(
        &mut self,
        within: Duration,
        mut pred: impl FnMut(u8, &[u8]) -> bool,
    ) -> Option<(u8, Vec<u8>)> {
        let end = Instant::now() + within;
        must(
            self.s.set_read_timeout(Some(Duration::from_millis(100))),
            "timeout",
        );
        let mut chunk = vec![0u8; 256 * 1024];
        loop {
            while let Some((k, b)) = self.take_frame() {
                if pred(k, &b) {
                    return Some((k, b));
                }
            }
            if Instant::now() >= end {
                return None;
            }
            match self.s.read(&mut chunk) {
                Ok(0) => return None,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(_) => {}
            }
        }
    }

    fn output_contains(&mut self, needle: &str) -> bool {
        let mut seen = Vec::new();
        self.wait_for(Duration::from_secs(10), |k, b| {
            if k == T_OUTPUT_DELTA {
                seen.extend_from_slice(&b[12..]);
            }
            contains(&seen, needle.as_bytes())
        })
        .is_some()
    }

    fn read_screen(&mut self, req: u32) -> Screen {
        let mut p = req.to_be_bytes().to_vec();
        p.extend_from_slice(&0u32.to_be_bytes());
        p.push(0);
        self.send(0x04, &p);
        let (_, b) = self
            .wait_for(Duration::from_secs(5), |k, b| {
                k == T_SCREEN_REPLY && b[..4] == req.to_be_bytes()
            })
            .unwrap_or_else(|| panic!("no ScreenResult"));
        let msg_len = usize::from(u16::from_be_bytes([b[38], b[39]]));
        Screen {
            attention: b[12],
            msg: String::from_utf8_lossy(&b[40..40 + msg_len]).into_owned(),
            text: String::from_utf8_lossy(&b[40 + msg_len..]).into_owned(),
        }
    }

    fn check_foreground(&mut self, req: u32) -> (bool, String) {
        self.send(0x05, &req.to_be_bytes());
        let (_, b) = self
            .wait_for(Duration::from_secs(5), |k, b| {
                k == T_FOREGROUND_STATUS && b[..4] == req.to_be_bytes()
            })
            .unwrap_or_else(|| panic!("no ForegroundStatus"));
        (b[4] == 1, String::from_utf8_lossy(&b[5..]).into_owned())
    }

    fn poll_foreground(&mut self, want: bool, req: &mut u32) -> String {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            *req += 1;
            let (tripped, reason) = self.check_foreground(*req);
            if tripped == want {
                return reason;
            }
            assert!(
                Instant::now() < end,
                "tripped never became {want}: {reason}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

struct Screen {
    attention: u8,
    msg: String,
    text: String,
}

fn is_snapshot(resync: u8) -> impl FnMut(u8, &[u8]) -> bool {
    move |k, b| k == T_SNAPSHOT && b[12] == resync
}

fn attention_is(state: u8, msg: &'static str) -> impl FnMut(u8, &[u8]) -> bool {
    move |k, b| {
        let n = usize::from(u16::from_be_bytes([b[1], b[2]]));
        k == T_ATTENTION && b[0] == state && &b[3..3 + n] == msg.as_bytes()
    }
}

#[test]
fn version_flags_print_version_and_exit_zero() {
    for flag in ["--version", "-V"] {
        let out = must(Command::new(BIN).arg(flag).output(), "run holder");
        assert!(out.status.success(), "{flag}: status {}", out.status);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            concat!("toshi-pty-holder ", env!("CARGO_PKG_VERSION"), "\n"),
            "{flag}"
        );
    }
}

#[test]
fn output_read_screen_and_reconnect_snapshot_keep_attention() {
    let mut h = spawn(Spawn::default());
    let mut c = connect(&h.sock);
    assert!(c.wait_for(Duration::from_secs(5), is_snapshot(0)).is_some());
    c.input("echo hel\"\"lo_marker\n");
    assert!(c.output_contains("hello_marker"));
    assert!(c.read_screen(7).text.contains("hello_marker"));
    c.input("printf '\\033]7501;state=working;msg=building\\007'\n");
    assert!(
        c.wait_for(Duration::from_secs(10), attention_is(2, "building"))
            .is_some()
    );
    drop(c);

    let mut c = connect(&h.sock);
    let (_, snap) = c
        .wait_for(Duration::from_secs(5), is_snapshot(0))
        .unwrap_or_else(|| panic!("no snapshot after reconnect"));
    assert!(
        contains(&snap[13..], b"hello_marker"),
        "snapshot carries the screen"
    );
    assert!(
        c.wait_for(Duration::from_secs(5), attention_is(2, "building"))
            .is_some()
    );
    let s = c.read_screen(8);
    assert_eq!((s.attention, s.msg.as_str()), (2, "building"));

    c.send(0x06, &[1]);
    let (_, ex) = c
        .wait_for(Duration::from_secs(10), |k, _| k == T_EXITED)
        .unwrap_or_else(|| panic!("no Exited frame"));
    assert_eq!(
        i32::from_be_bytes([ex[0], ex[1], ex[2], ex[3]]),
        128 + libc::SIGKILL
    );
    let st = h
        .wait(Duration::from_secs(5))
        .unwrap_or_else(|| panic!("holder still running"));
    assert!(st.success());
    assert!(h.manifest().contains("\"exited\":true,\"exit_code\":137"));
    assert!(!h.sock.exists(), "socket unlinked on exit");
}

#[test]
fn wrong_token_or_magic_fails_closed_and_long_socket_path_fails_startup() {
    let h = spawn(Spawn::default());
    let mut bad = TOKEN;
    bad[0] ^= 0xff;
    for (magic, token) in [(b"TPTH", &bad), (b"XPTH", &TOKEN)] {
        let (mut s, reply) = handshake(&h.sock, magic, token);
        assert_eq!(reply, Some(0x00));
        let mut b = [0u8; 1];
        assert!(matches!(s.read(&mut b), Ok(0)), "closed after rejection");
    }
    let mut c = connect(&h.sock);
    assert!(c.wait_for(Duration::from_secs(5), is_snapshot(0)).is_some());

    let dir = Scratch::new();
    let long = dir.0.join("x".repeat(60));
    let mut h2 = spawn_in(
        dir,
        Spawn {
            sock_dir: Some(long.clone()),
            ..Spawn::default()
        },
    );
    assert!(h2.ready.starts_with("{\"ok\":false"), "ready: {}", h2.ready);
    let st = h2
        .wait(Duration::from_secs(5))
        .unwrap_or_else(|| panic!("holder hung"));
    assert!(!st.success());
    assert!(!long.join("p.sock").exists());
}

#[test]
fn backpressure_drops_deltas_without_stalling_child_then_resyncs() {
    let h = spawn(Spawn::default());
    let mut c = connect(&h.sock);
    assert!(c.wait_for(Duration::from_secs(5), is_snapshot(0)).is_some());
    let mark = h.dir.0.join("flood.done");
    c.input(&format!(
        "head -c 4000000 /dev/zero | tr '\\0' a; echo > {}\n",
        mark.display()
    ));
    // Not reading the socket: the child must still finish its >3 MiB flood.
    let end = Instant::now() + Duration::from_secs(90);
    while !mark.exists() {
        assert!(
            Instant::now() < end,
            "child stalled behind a non-reading client"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        c.wait_for(Duration::from_secs(60), is_snapshot(1))
            .is_some(),
        "resync snapshot after resuming reads"
    );
}

#[test]
fn sandboxed_child_has_no_new_privs_and_no_agent_sockets() {
    let env = [
        ("SSH_AUTH_SOCK", "/nonexistent/agent.sock"),
        ("GPG_AGENT_INFO", "/nonexistent/gpg:1:1"),
    ];
    for sandboxed in [true, false] {
        let dir = Scratch::new();
        let script = format!(
            "cat /proc/self/status > {0}/status; env > {0}/env",
            dir.0.display()
        );
        let mut h = spawn_in(
            dir,
            Spawn {
                cmd: &["/bin/sh", "-c", &script],
                sandboxed,
                env: &env,
                ..Spawn::default()
            },
        );
        assert!(h.ready.contains("\"ok\":true"), "ready: {}", h.ready);
        let st = h
            .wait(Duration::from_secs(10))
            .unwrap_or_else(|| panic!("holder hung"));
        assert!(st.success());
        assert!(h.manifest().contains("\"exited\":true,\"exit_code\":0"));
        let status = must(std::fs::read_to_string(h.dir.0.join("status")), "status");
        let envs = must(std::fs::read_to_string(h.dir.0.join("env")), "env");
        assert!(envs.lines().any(|l| l == "TERM=xterm-256color"));
        assert!(envs.lines().any(|l| l == "COLORTERM=truecolor"));
        if sandboxed {
            assert!(status.contains("NoNewPrivs:\t1"), "{status}");
            assert!(!envs.contains("SSH_AUTH_SOCK=") && !envs.contains("GPG_AGENT_INFO="));
        } else {
            assert!(envs.contains("SSH_AUTH_SOCK=/nonexistent/agent.sock"));
        }
    }
}

#[test]
fn sandboxed_child_gets_explicit_env_but_no_ambient_secrets() {
    let ambient = [
        ("GITHUB_TOKEN", "ambient-gh-secret"),
        ("AWS_SECRET_ACCESS_KEY", "ambient-aws-secret"),
    ];
    let explicit = [("PANE_VAR", "forwarded"), ("LD_PRELOAD", "/nonexistent.so")];
    for sandboxed in [true, false] {
        let dir = Scratch::new();
        let script = format!("env > {}/env", dir.0.display());
        let mut h = spawn_in(
            dir,
            Spawn {
                cmd: &["/bin/sh", "-c", &script],
                sandboxed,
                env: &ambient,
                child_env: if sandboxed { &explicit } else { &explicit[..1] },
                ..Spawn::default()
            },
        );
        assert!(h.ready.contains("\"ok\":true"), "ready: {}", h.ready);
        let st = h
            .wait(Duration::from_secs(10))
            .unwrap_or_else(|| panic!("holder hung"));
        assert!(st.success());
        let envs = must(std::fs::read_to_string(h.dir.0.join("env")), "env");
        assert!(envs.lines().any(|l| l == "PANE_VAR=forwarded"), "{envs}");
        if sandboxed {
            assert!(!envs.contains("ambient-"), "{envs}");
            assert!(!envs.contains("LD_PRELOAD="), "{envs}");
            assert!(envs.lines().any(|l| l.starts_with("PATH=")), "{envs}");
        } else {
            assert!(envs.contains("GITHUB_TOKEN=ambient-gh-secret"), "{envs}");
        }
    }
}

#[test]
fn check_foreground_trips_on_password_prompt_and_denylisted_binary() {
    let h = spawn(Spawn::default());
    let mut c = connect(&h.sock);
    assert!(c.wait_for(Duration::from_secs(5), is_snapshot(0)).is_some());
    c.input("echo rea\"\"dy\n");
    assert!(c.output_contains("ready"));
    let mut req = 0;
    c.poll_foreground(false, &mut req);
    c.input("stty -echo; read _pw\n");
    let reason = c.poll_foreground(true, &mut req);
    assert!(reason.contains("echo off"), "{reason}");
    c.input("\nstty echo\n");
    c.poll_foreground(false, &mut req);

    let bin = h.dir.0.join("bin");
    must(std::fs::create_dir_all(&bin), "bin dir");
    let fake_ssh = bin.join("ssh");
    must(
        std::fs::write(&fake_ssh, "#!/bin/sh\nsleep 30\n"),
        "write fake ssh",
    );
    must(
        std::fs::set_permissions(
            &fake_ssh,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        ),
        "chmod fake ssh",
    );
    c.input(&format!("{}\n", fake_ssh.display()));
    let reason = c.poll_foreground(true, &mut req);
    assert!(reason.contains("is ssh"), "{reason}");
    c.input("\x03");
    c.poll_foreground(false, &mut req);
    assert!(h.sock.exists());
    let _ = c.s.as_raw_fd();
}
fn wait_for_frame(
    client: &mut toshi_pty_holder::client::Client,
    timeout: Duration,
    mut pred: impl FnMut(&toshi_pty_holder::proto::HolderFrame) -> bool,
) -> toshi_pty_holder::proto::HolderFrame {
    let deadline = Instant::now() + timeout;
    must(
        client
            .stream()
            .set_read_timeout(Some(Duration::from_millis(200))),
        "set read timeout",
    );
    loop {
        match client.recv() {
            Ok(frame) if pred(&frame) => {
                must(client.stream().set_read_timeout(None), "clear read timeout");
                return frame;
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if Instant::now() >= deadline {
                    panic!("timed out waiting for expected holder frame");
                }
            }
            Err(e) => panic!("unexpected recv error: {e}"),
        }
    }
}

#[test]
fn unified_client_round_trips_live_holder_and_discovers_lifecycle() {
    use toshi_pty_holder::client::{self, Client, Dirs, OwnerKind, ShareMode, SpawnSpec};
    use toshi_pty_holder::proto::HolderFrame;

    let scratch = Scratch::new();
    let dirs = Dirs::new(scratch.0.join("s"), scratch.0.join("k"));
    must(dirs.ensure(), "dirs ensure");
    let pane_id = "p_unified";
    must(client::write_token(&dirs, pane_id, &TOKEN), "write token");

    let spec = SpawnSpec {
        pane_id: pane_id.to_owned(),
        cols: 80,
        rows: 24,
        title: "initial".to_owned(),
        owner_kind: OwnerKind::Agent,
        owner_principal_id: "agent-test".to_owned(),
        share_mode: ShareMode::UserOnly,
        sandboxed: false,
        command: vec!["/bin/sh".to_owned()],
        ..SpawnSpec::default()
    };
    let ready = must(
        client::spawn_holder(Path::new(BIN), &dirs, &spec, &TOKEN),
        "spawn holder",
    );
    assert_eq!(ready.sock_path, dirs.sock_path(pane_id));
    assert_eq!(client::lock_held(&dirs, pane_id).ok(), Some(true));

    let found = client::discover(&dirs);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].manifest.pane_id, pane_id);
    assert_eq!(found[0].manifest.title, "initial");
    assert_eq!(found[0].manifest.share_mode, ShareMode::UserOnly);
    assert_eq!(found[0].token, TOKEN);
    assert_eq!(found[0].sock_path, ready.sock_path);

    let mut cli = must(Client::connect(&ready.sock_path, &TOKEN), "client connect");
    let _snap = wait_for_frame(&mut cli, Duration::from_secs(5), |f| {
        matches!(
            f,
            HolderFrame::Snapshot {
                resync_required: false,
                ..
            }
        )
    });

    must(
        cli.update_metadata(ShareMode::AgentShared, "roundtrip"),
        "update_metadata",
    );
    let meta_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let m = must(
            client::read_manifest(&dirs.state_file(pane_id, "json")),
            "read manifest",
        );
        if m.share_mode == ShareMode::AgentShared && m.title == "roundtrip" {
            break;
        }
        assert!(
            Instant::now() < meta_deadline,
            "manifest did not update: {m:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    must(cli.resize(100, 30), "resize");
    must(
        cli.send_input(b"echo UNI\"\"FIED; stty size\n"),
        "send input",
    );
    let mut out = Vec::new();
    let _ = wait_for_frame(&mut cli, Duration::from_secs(5), |f| {
        if let HolderFrame::OutputDelta { data, .. } = f {
            out.extend_from_slice(data);
        }
        contains(&out, b"UNIFIED") && contains(&out, b"30 100")
    });

    must(cli.request_snapshot(), "request_snapshot");
    let snap = wait_for_frame(&mut cli, Duration::from_secs(5), |f| {
        matches!(
            f,
            HolderFrame::Snapshot {
                cols: 100,
                rows: 30,
                ..
            }
        )
    });
    assert!(matches!(
        snap,
        HolderFrame::Snapshot {
            cols: 100,
            rows: 30,
            ..
        }
    ));

    must(cli.read_screen(1, 50, false), "read_screen");
    let screen = wait_for_frame(&mut cli, Duration::from_secs(5), |f| f.req_id() == Some(1));
    match screen {
        HolderFrame::ScreenResult(r) => {
            assert!(r.text.contains("UNIFIED"), "screen text: {}", r.text);
        }
        other => panic!("expected ScreenResult, got {other:?}"),
    }

    must(cli.get_terminal_state(2), "get_terminal_state");
    let state = wait_for_frame(&mut cli, Duration::from_secs(5), |f| f.req_id() == Some(2));
    assert!(matches!(
        state,
        HolderFrame::TerminalState { req_id: 2, .. }
    ));

    must(cli.check_foreground(3), "check_foreground");
    let fg = wait_for_frame(&mut cli, Duration::from_secs(5), |f| f.req_id() == Some(3));
    assert!(matches!(
        fg,
        HolderFrame::ForegroundStatus {
            req_id: 3,
            tripped: false,
            ..
        }
    ));

    // Detach and reattach proves the holder persists across client connections.
    drop(cli);
    let mut cli2 = must(Client::connect(&ready.sock_path, &TOKEN), "reconnect");
    let _snap2 = wait_for_frame(&mut cli2, Duration::from_secs(5), |f| {
        matches!(f, HolderFrame::Snapshot { .. })
    });

    must(cli2.close(false), "close");
    let _exited = wait_for_frame(&mut cli2, Duration::from_secs(5), |f| {
        matches!(f, HolderFrame::Exited { .. })
    });
    drop(cli2);

    let exit_deadline = Instant::now() + Duration::from_secs(5);
    while client::lock_held(&dirs, pane_id).ok() != Some(false) {
        assert!(
            Instant::now() < exit_deadline,
            "holder lock stayed held after exit"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(client::discover(&dirs).is_empty());
    assert!(!dirs.state_file(pane_id, "json").exists());
    assert!(!ready.sock_path.exists());
}

#[test]
fn unified_client_malformed_and_oversized_frames_drop_live_connection() {
    use toshi_pty_holder::client::{self, Client, Dirs, OwnerKind, ShareMode, SpawnSpec};
    use toshi_pty_holder::proto::{self, HolderFrame};

    let scratch = Scratch::new();
    let dirs = Dirs::new(scratch.0.join("s"), scratch.0.join("k"));
    must(dirs.ensure(), "dirs ensure");
    let pane_id = "p_badframe";
    let spec = SpawnSpec {
        pane_id: pane_id.to_owned(),
        cols: 80,
        rows: 24,
        owner_kind: OwnerKind::Human,
        owner_principal_id: "u1".to_owned(),
        share_mode: ShareMode::UserOnly,
        command: vec!["/bin/sh".to_owned()],
        ..SpawnSpec::default()
    };
    let ready = must(
        client::spawn_holder(Path::new(BIN), &dirs, &spec, &TOKEN),
        "spawn holder",
    );

    // Oversized frame header causes the holder to drop the client connection.
    let mut cli = must(Client::connect(&ready.sock_path, &TOKEN), "connect 1");
    let _ = wait_for_frame(&mut cli, Duration::from_secs(5), |f| {
        matches!(f, HolderFrame::Snapshot { .. })
    });
    let mut header = ((proto::MAX_INBOUND_FRAME + 1) as u32)
        .to_be_bytes()
        .to_vec();
    header.push(proto::T_INPUT);
    must(
        cli.stream_mut().write_all(&header),
        "write oversized header",
    );
    must(
        cli.stream().set_read_timeout(Some(Duration::from_secs(5))),
        "set timeout",
    );
    assert!(cli.recv().is_err(), "oversized frame must drop connection");

    // Zero-dimension Resize is rejected and drops the connection.
    let mut cli2 = must(Client::connect(&ready.sock_path, &TOKEN), "connect 2");
    let _ = wait_for_frame(&mut cli2, Duration::from_secs(5), |f| {
        matches!(f, HolderFrame::Snapshot { .. })
    });
    let mut bad_resize = 4u32.to_be_bytes().to_vec();
    bad_resize.push(proto::T_RESIZE);
    bad_resize.extend_from_slice(&[0, 0, 0, 24]);
    must(cli2.stream_mut().write_all(&bad_resize), "write bad resize");
    must(
        cli2.stream().set_read_timeout(Some(Duration::from_secs(5))),
        "set timeout",
    );
    assert!(cli2.recv().is_err(), "zero resize must drop connection");

    // Holder remains healthy after dropping malformed clients.
    let mut cli3 = must(Client::connect(&ready.sock_path, &TOKEN), "connect 3");
    let _ = wait_for_frame(&mut cli3, Duration::from_secs(5), |f| {
        matches!(f, HolderFrame::Snapshot { .. })
    });
    must(cli3.close(true), "close");
    let _ = wait_for_frame(&mut cli3, Duration::from_secs(5), |f| {
        matches!(f, HolderFrame::Exited { .. })
    });
}
