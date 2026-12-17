//! The single-threaded `poll` loop: PTY master, listener, client, signal pipe.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use toshi_vt::{Scrollback, VtParser};

use crate::args::ShareMode;
use crate::foreground;
use crate::hardening::{TOKEN_LEN, peer_uid_ok, token_eq};
use crate::manifest::Manifest;
use crate::proto::{
    self, Client, ClientFrame, HANDSHAKE_LEN, MAGIC, ScreenResult, attention_frame,
};
use crate::pty::{reap_all, set_winsize, signal_group};
use crate::vt_guard;

/// Input bytes queued for a PTY that is not reading; beyond it input is dropped.
///
/// Client input never gets here: reads stop at [`PTY_OUT_HIGH_WATER`], and one wake adds at
/// most one maximal frame plus [`READS_PER_WAKE`] reads on top of it.
const PTY_OUT_CAP: usize = 8 * 1024 * 1024;
/// At or above this many queued PTY input bytes the client socket is not read, so the
/// client sees socket backpressure instead of dropped input.
const PTY_OUT_HIGH_WATER: usize = 1024 * 1024;
/// History rows retained by the authoritative scrollback.
const SCROLLBACK_ROWS: usize = 10_000;
/// Drain grace after the child exits while the PTY is still open.
const EXIT_DRAIN: Duration = Duration::from_millis(200);
/// Time to flush the client queue before exiting.
const EXIT_FLUSH: Duration = Duration::from_millis(500);
/// Time a new connection has to finish the handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// After the holder is told to stop, SIGKILL follows this long after SIGTERM.
const TERM_GRACE: Duration = Duration::from_secs(2);
/// PTY reads per wake-up, so one busy child cannot starve the client.
const READS_PER_WAKE: usize = 16;

/// A connection still sending its handshake.
struct Pending {
    stream: UnixStream,
    buf: Vec<u8>,
    deadline: Instant,
}

/// What the holder owns once startup succeeded.
pub(crate) struct Holder {
    pub(crate) token: [u8; TOKEN_LEN],
    pub(crate) master: OwnedFd,
    pub(crate) listener: UnixListener,
    pub(crate) sig: OwnedFd,
    pub(crate) child: libc::pid_t,
    pub(crate) manifest: Manifest,
    pub(crate) state_dir: PathBuf,
    pub(crate) sock_path: PathBuf,
}

struct Loop {
    h: Holder,
    parser: VtParser,
    sb: Scrollback,
    seq: u64,
    cols: u16,
    rows: u16,
    start: Instant,
    client: Option<Client>,
    pending: Option<Pending>,
    pty_out: VecDeque<Vec<u8>>,
    pty_out_off: usize,
    pty_out_bytes: usize,
    pty_closed: bool,
    exit_code: Option<i32>,
    drain_deadline: Option<Instant>,
    kill_deadline: Option<Instant>,
}

/// Runs the holder until the child is gone; returns the child's exit code.
pub(crate) fn serve(mut h: Holder) -> i32 {
    let (cols, rows) = vt_guard::clamp_size(h.manifest.cols, h.manifest.rows);
    h.manifest.cols = cols;
    h.manifest.rows = rows;
    let mut l = Loop {
        h,
        parser: VtParser::new(),
        sb: Scrollback::new(cols, rows, SCROLLBACK_ROWS),
        seq: 0,
        cols,
        rows,
        start: Instant::now(),
        client: None,
        pending: None,
        pty_out: VecDeque::new(),
        pty_out_off: 0,
        pty_out_bytes: 0,
        pty_closed: false,
        exit_code: None,
        drain_deadline: None,
        kill_deadline: None,
    };
    l.run()
}

fn pfd(fd: i32, events: libc::c_short) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}

const IN: libc::c_short = libc::POLLIN;
const OUT: libc::c_short = libc::POLLOUT;
const BAD: libc::c_short = libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;

impl Loop {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn finished(&self) -> bool {
        self.exit_code.is_some()
            && (self.pty_closed || self.drain_deadline.is_some_and(|d| Instant::now() >= d))
    }

    fn run(&mut self) -> i32 {
        while !self.finished() {
            self.poll_once();
        }
        self.shutdown()
    }

    fn timeout_ms(&self) -> i32 {
        let now = Instant::now();
        let mut next: Option<Instant> = None;
        let mut consider = |d: Option<Instant>| {
            if let Some(d) = d {
                next = Some(next.map_or(d, |n| n.min(d)));
            }
        };
        consider(self.drain_deadline);
        consider(self.kill_deadline);
        consider(self.pending.as_ref().map(|p| p.deadline));
        consider(
            self.parser
                .sync_deadline()
                .map(|ms| self.start + Duration::from_millis(ms)),
        );
        match next {
            None => -1,
            Some(d) => {
                let ms = d.saturating_duration_since(now).as_millis() + 1;
                i32::try_from(ms).unwrap_or(i32::MAX)
            }
        }
    }

    fn poll_once(&mut self) {
        let master = self.h.master.as_raw_fd();
        let mut fds = vec![
            pfd(self.h.sig.as_raw_fd(), IN),
            pfd(self.h.listener.as_raw_fd(), IN),
        ];
        let master_ix = (!self.pty_closed).then(|| {
            let ev = if self.pty_out.is_empty() {
                IN
            } else {
                IN | OUT
            };
            fds.push(pfd(master, ev));
            fds.len() - 1
        });
        let read_ok = self.pty_out_bytes < PTY_OUT_HIGH_WATER;
        let client_ix = self.client.as_ref().map(|c| {
            let mut ev = if read_ok { IN } else { 0 };
            if !c.drained() {
                ev |= OUT;
            }
            fds.push(pfd(c.stream.as_raw_fd(), ev));
            fds.len() - 1
        });
        let pending_ix = self.pending.as_ref().map(|p| {
            fds.push(pfd(p.stream.as_raw_fd(), IN));
            fds.len() - 1
        });
        let timeout = self.timeout_ms();
        // SAFETY: `fds` is a valid array of `fds.len()` pollfd entries.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if n < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() != ErrorKind::Interrupted {
                eprintln!("toshi-pty-holder: poll: {e}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        if fds[0].revents & IN != 0 {
            self.on_signals();
        }
        if let Some(i) = master_ix {
            let r = fds[i].revents;
            if r & OUT != 0 {
                self.write_pty();
            }
            if r & (IN | BAD) != 0 {
                self.read_pty();
            }
        }
        if fds[1].revents & IN != 0 {
            self.accept();
        }
        if let Some(i) = pending_ix
            && fds[i].revents & (IN | BAD) != 0
        {
            self.read_pending();
        }
        if let Some(i) = client_ix
            && fds[i].revents & (IN | BAD) != 0
        {
            self.read_client();
        }
        self.on_timers();
        self.flush_client();
    }

    fn on_signals(&mut self) {
        let mut buf = [0u8; 64];
        loop {
            // SAFETY: `buf` is valid for writes of its length.
            let n = unsafe { libc::read(self.h.sig.as_raw_fd(), buf.as_mut_ptr().cast(), 64) };
            if n <= 0 {
                break;
            }
            for &s in &buf[..n as usize] {
                let s = i32::from(s);
                if s == libc::SIGCHLD {
                    self.reap();
                } else if s == libc::SIGTERM || s == libc::SIGINT {
                    self.stop_child();
                }
            }
        }
    }

    fn reap(&mut self) {
        if self.exit_code.is_some() {
            reap_all(-1);
            return;
        }
        if let Some(code) = reap_all(self.h.child) {
            self.exit_code = Some(code);
            self.kill_deadline = None;
            self.drain_deadline = Some(Instant::now() + EXIT_DRAIN);
        }
    }

    fn stop_child(&mut self) {
        if self.exit_code.is_some() {
            return;
        }
        if self.kill_deadline.is_some() {
            signal_group(self.h.child, libc::SIGKILL);
            return;
        }
        signal_group(self.h.child, libc::SIGHUP);
        signal_group(self.h.child, libc::SIGTERM);
        self.kill_deadline = Some(Instant::now() + TERM_GRACE);
    }

    fn on_timers(&mut self) {
        let now = Instant::now();
        if self.kill_deadline.is_some_and(|d| now >= d) {
            signal_group(self.h.child, libc::SIGKILL);
            self.kill_deadline = None;
        }
        if self.pending.as_ref().is_some_and(|p| now >= p.deadline) {
            self.pending = None;
        }
        let now_ms = self.now_ms();
        let (parser, sb) = (&mut self.parser, &mut self.sb);
        let _ = catch_unwind(AssertUnwindSafe(|| {
            parser.expire_sync(now_ms, sb.as_sink())
        }));
    }

    fn read_pty(&mut self) {
        let mut buf = vec![0u8; 64 * 1024];
        for _ in 0..READS_PER_WAKE {
            // SAFETY: `buf` is valid for writes of its length.
            let n = unsafe {
                libc::read(
                    self.h.master.as_raw_fd(),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                )
            };
            if n > 0 {
                self.on_output(&buf[..n as usize]);
                continue;
            }
            if n < 0 {
                let e = std::io::Error::last_os_error();
                match e.kind() {
                    ErrorKind::WouldBlock => return,
                    ErrorKind::Interrupted => continue,
                    _ => {}
                }
            }
            // EOF (macOS) or EIO (Linux): every slave descriptor is closed.
            self.pty_closed = true;
            self.pty_out.clear();
            self.pty_out_bytes = 0;
            if self.exit_code.is_none() {
                self.reap();
            }
            return;
        }
    }

    /// Feeds PTY output to the authoritative VT and fans it out to the client.
    fn on_output(&mut self, bytes: &[u8]) {
        let now_ms = self.now_ms();
        let (parser, sb) = (&mut self.parser, &mut self.sb);
        if catch_unwind(AssertUnwindSafe(|| {
            parser.feed_at(bytes, now_ms, sb.as_sink())
        }))
        .is_err()
        {
            eprintln!("toshi-pty-holder: VT parser panicked; parser reset");
            self.parser = VtParser::new();
        }
        for reply in self.sb.take_replies() {
            if vt_guard::is_allowed_vt_reply(&reply) {
                self.queue_pty(reply);
            }
        }
        let events = self.sb.take_agent_status_events();
        let _ = (
            self.sb.take_effects(),
            self.sb.take_notifications(),
            self.sb.take_host_events(),
        );
        self.seq += 1;
        let delta = proto::output_delta(self.seq, self.cols, self.rows, bytes);
        if let Some(c) = self.client.as_mut() {
            c.push_delta(delta);
        }
        for ev in events {
            self.send(attention_frame(ev.current.as_ref()), proto::T_ATTENTION);
        }
    }

    fn queue_pty(&mut self, bytes: Vec<u8>) {
        if self.pty_closed || bytes.is_empty() {
            return;
        }
        if self.pty_out_bytes + bytes.len() > PTY_OUT_CAP {
            eprintln!(
                "toshi-pty-holder: PTY input backlog full; dropping {} bytes",
                bytes.len()
            );
            return;
        }
        self.pty_out_bytes += bytes.len();
        self.pty_out.push_back(bytes);
        self.write_pty();
    }

    fn write_pty(&mut self) {
        while let Some(front) = self.pty_out.front() {
            let rest = &front[self.pty_out_off..];
            // SAFETY: `rest` is valid for reads of its length.
            let n =
                unsafe { libc::write(self.h.master.as_raw_fd(), rest.as_ptr().cast(), rest.len()) };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == ErrorKind::Interrupted {
                    continue;
                }
                if e.kind() != ErrorKind::WouldBlock {
                    self.pty_out.clear();
                    self.pty_out_off = 0;
                    self.pty_out_bytes = 0;
                }
                return;
            }
            let n = n as usize;
            self.pty_out_bytes -= n;
            self.pty_out_off += n;
            if self.pty_out_off == front.len() {
                self.pty_out.pop_front();
                self.pty_out_off = 0;
            }
        }
    }

    /// Queues a non-droppable frame for the client, disconnecting a hopelessly slow one.
    fn send(&mut self, frame: Vec<u8>, kind: u8) {
        if let Some(c) = self.client.as_mut()
            && !c.push(kind, frame)
        {
            eprintln!("toshi-pty-holder: client backlog over hard cap; disconnecting");
            self.client = None;
        }
    }

    fn snapshot_frame(&self, resync: bool) -> Vec<u8> {
        let (sb, seq, cols, rows) = (&self.sb, self.seq, self.cols, self.rows);
        vt_guard::run_snapshot_guarded(seq, cols, rows, || {
            proto::snapshot_of(sb, seq, cols, rows, resync)
        })
    }

    fn flush_client(&mut self) {
        let Some(c) = self.client.as_mut() else {
            return;
        };
        if c.flush().is_err() {
            self.client = None;
            return;
        }
        if c.resync && c.out_bytes == 0 {
            c.resync = false;
            let snap = self.snapshot_frame(true);
            self.send(snap, proto::T_SNAPSHOT);
            if let Some(c) = self.client.as_mut()
                && c.flush().is_err()
            {
                self.client = None;
            }
        }
    }

    fn accept(&mut self) {
        loop {
            match self.h.listener.accept() {
                Ok((s, _)) => {
                    if !peer_uid_ok(&s) || s.set_nonblocking(true).is_err() {
                        continue; // dropped: closes the connection
                    }
                    self.pending = Some(Pending {
                        stream: s,
                        buf: Vec::with_capacity(HANDSHAKE_LEN),
                        deadline: Instant::now() + HANDSHAKE_TIMEOUT,
                    });
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return,
            }
        }
    }

    fn read_pending(&mut self) {
        let Some(mut p) = self.pending.take() else {
            return;
        };
        let mut buf = [0u8; HANDSHAKE_LEN];
        let want = HANDSHAKE_LEN - p.buf.len();
        match p.stream.read(&mut buf[..want]) {
            Ok(0) => return,
            Ok(n) => p.buf.extend_from_slice(&buf[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                self.pending = Some(p);
                return;
            }
            Err(_) => return,
        }
        let magic_len = p.buf.len().min(MAGIC.len());
        if p.buf[..magic_len] != MAGIC[..magic_len] {
            let _ = p.stream.write(&[0x00]);
            return;
        }
        if p.buf.len() < HANDSHAKE_LEN {
            self.pending = Some(p);
            return;
        }
        if !token_eq(&self.h.token, &p.buf[MAGIC.len()..]) {
            let _ = p.stream.write(&[0x00]);
            return;
        }
        // Replace any previous client: dropping it closes its socket.
        let mut c = Client::new(p.stream);
        c.push(0, vec![0x01]);
        c.push(proto::T_SNAPSHOT, self.snapshot_frame(false));
        if let Some(s) = self.sb.agent_status() {
            c.push(proto::T_ATTENTION, attention_frame(Some(s)));
        }
        self.client = Some(c);
    }

    fn read_client(&mut self) {
        let Some(c) = self.client.as_mut() else {
            return;
        };
        let mut buf = vec![0u8; 64 * 1024];
        let mut closed = false;
        for _ in 0..READS_PER_WAKE {
            match c.stream.read(&mut buf) {
                Ok(0) => {
                    closed = true;
                    break;
                }
                Ok(n) => c.inbuf.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => {
                    closed = true;
                    break;
                }
            }
        }
        let frames = proto::drain_frames(&mut c.inbuf);
        match frames {
            Ok(frames) => {
                for f in frames {
                    if !self.on_frame(f) {
                        closed = true;
                        break;
                    }
                }
            }
            Err(e) => {
                eprintln!("toshi-pty-holder: dropping client: {e}");
                closed = true;
            }
        }
        if closed {
            self.client = None;
        }
    }

    /// Handles one client frame; `false` drops the connection.
    fn on_frame(&mut self, f: ClientFrame) -> bool {
        match f {
            ClientFrame::Input(b) => self.queue_pty(b),
            ClientFrame::Resize { cols, rows } => self.resize(cols, rows),
            ClientFrame::RequestSnapshot => {
                let snap = self.snapshot_frame(false);
                self.send(snap, proto::T_SNAPSHOT);
            }
            ClientFrame::ReadScreen {
                req_id,
                max_lines,
                include_scrollback,
            } => {
                let r = self.read_screen(req_id, max_lines, include_scrollback);
                self.send(proto::screen_reply(&r), proto::T_SCREEN_REPLY);
            }
            ClientFrame::CheckForeground { req_id } => {
                let (tripped, reason) = foreground::check(self.h.master.as_raw_fd());
                let frame = proto::foreground_status(req_id, tripped, &reason);
                self.send(frame, proto::T_FOREGROUND_STATUS);
            }
            ClientFrame::Close { force } => {
                if self.exit_code.is_none() {
                    if force {
                        signal_group(self.h.child, libc::SIGKILL);
                    } else {
                        signal_group(self.h.child, libc::SIGHUP);
                        signal_group(self.h.child, libc::SIGTERM);
                    }
                }
            }
            ClientFrame::UpdateMetadata { share_mode, title } => {
                let Some(mode) = ShareMode::from_wire(share_mode) else {
                    return false;
                };
                self.h.manifest.share_mode = mode;
                self.h.manifest.title = title;
                self.write_manifest();
            }
            ClientFrame::GetTerminalState { req_id } => {
                let alt_screen_active = self.sb.in_alt();
                let snap = if self.pty_closed {
                    foreground::ForegroundSnapshot::default()
                } else {
                    foreground::snapshot(self.h.master.as_raw_fd())
                };
                let frame = proto::terminal_state(
                    req_id,
                    alt_screen_active,
                    snap.password_prompt,
                    snap.foreground_process.as_deref().unwrap_or(""),
                );
                self.send(frame, proto::T_TERMINAL_STATE);
            }
            ClientFrame::Unknown(_) => {}
        }
        true
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let (cols, rows) = vt_guard::clamp_size(cols, rows);
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        if let Err(e) = set_winsize(self.h.master.as_raw_fd(), cols, rows) {
            eprintln!("toshi-pty-holder: TIOCSWINSZ: {e}");
            return;
        }
        let sb = &mut self.sb;
        let resized = vt_guard::run_resize_guarded(|| sb.resize(cols, rows));
        (self.cols, self.rows) = (cols, rows);
        if !resized {
            eprintln!(
                "toshi-pty-holder: scrollback resize({cols}x{rows}) panicked; resetting scrollback"
            );
            self.sb = Scrollback::new(cols, rows, SCROLLBACK_ROWS);
            self.parser = VtParser::new();
            let snap = self.snapshot_frame(true);
            self.send(snap, proto::T_SNAPSHOT);
        }
        self.h.manifest.cols = cols;
        self.h.manifest.rows = rows;
        self.write_manifest();
    }

    fn read_screen(&self, req_id: u32, max_lines: u32, include_scrollback: bool) -> ScreenResult {
        let sb = &self.sb;
        vt_guard::run_read_screen_guarded(req_id, || {
            proto::read_screen(sb, req_id, max_lines, include_scrollback)
        })
    }

    fn write_manifest(&self) {
        if let Err(e) = self.h.manifest.write_atomic(&self.h.state_dir) {
            eprintln!("toshi-pty-holder: writing manifest: {e}");
        }
    }

    /// Exit drain: report the exit, persist it, flush briefly, remove the socket.
    fn shutdown(&mut self) -> i32 {
        let code = self.exit_code.unwrap_or(255);
        let (parser, sb) = (&mut self.parser, &mut self.sb);
        let _ = catch_unwind(AssertUnwindSafe(|| parser.finish(sb.as_sink())));
        self.send(proto::exited(code), proto::T_EXITED);
        self.h.manifest.exited = true;
        self.h.manifest.exit_code = code;
        self.write_manifest();
        let _ = std::fs::remove_file(&self.h.sock_path);
        let deadline = Instant::now() + EXIT_FLUSH;
        while let Some(c) = self.client.as_mut() {
            if c.flush().is_err() || c.drained() {
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let mut fds = [pfd(c.stream.as_raw_fd(), OUT)];
            let ms = i32::try_from(left.as_millis() + 1).unwrap_or(i32::MAX);
            // SAFETY: `fds` is a valid one-element pollfd array.
            unsafe { libc::poll(fds.as_mut_ptr(), 1, ms) };
        }
        code
    }
}
