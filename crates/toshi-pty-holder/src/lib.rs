//! Standalone per-PTY holder owning an authoritative [`toshi_vt`] terminal instance.
//!
//! One holder runs one child on one PTY and serves one authenticated client over a private Unix
//! socket, in a single-threaded `poll` loop, so the pane survives daemon restarts.
//!
//! Binary wrappers can delegate directly to [`run`].

// This crate implements a standalone daemon process whose diagnostic channel is stderr.
#![allow(clippy::print_stderr)]

mod args;
pub mod client;
mod event_loop;
mod foreground;
mod hardening;
mod manifest;
pub mod proto;
mod pty;
mod vt_guard;

use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::args::{Args, Invocation};
use crate::hardening::TOKEN_LEN;
use crate::manifest::{Manifest, json_str};

/// Largest child-environment block accepted after the token on `--token-fd`.
pub(crate) const MAX_ENV_BLOCK: usize = 64 * 1024;
/// Most entries the child-environment block may carry.
pub(crate) const MAX_ENV_ENTRIES: u32 = 256;

/// Variables set only in the PTY child's environment.
type ChildEnv = Vec<(OsString, OsString)>;

/// Runs the `toshi-pty-holder` process until its child exits or startup fails.
///
/// Hardens the process, parses CLI arguments from [`std::env::args_os`], prints `toshi-pty-holder
/// <version>` and exits `0` for `--version`/`-V`, spawns the child on a new PTY, serves the
/// authenticated Unix-socket protocol until exit, and terminates the process with an appropriate
/// exit code (`0` after child exit, `1` on startup failure, `2` on invalid CLI arguments).
pub fn run() -> ! {
    hardening::harden_process();
    let args = match Invocation::parse(std::env::args_os().skip(1)) {
        Ok(Invocation::Run(a)) => a,
        Ok(Invocation::Version) => {
            print_version();
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("toshi-pty-holder: {e}");
            std::process::exit(2);
        }
    };
    let mut ready = match args.ready_fd.map(open_ready).transpose() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("toshi-pty-holder: {e}");
            std::process::exit(2);
        }
    };
    let mut sock_bound: Option<PathBuf> = None;
    match start(&args, &mut sock_bound) {
        Ok((holder, _lock)) => {
            if let Some(mut f) = ready.take() {
                let mut line = format!("{{\"ok\":true,\"pid\":{},\"sock_path\":", holder.child);
                json_str(&mut line, &holder.manifest.sock_path);
                line.push_str("}\n");
                let _ = f.write_all(line.as_bytes());
            }
            let code = event_loop::serve(holder);
            eprintln!("toshi-pty-holder: child exited with {code}");
            std::process::exit(0);
        }
        Err(e) => {
            if let Some(p) = sock_bound {
                let _ = std::fs::remove_file(p);
            }
            eprintln!("toshi-pty-holder: {e}");
            if let Some(mut f) = ready.take() {
                let mut line = String::from("{\"ok\":false,\"error\":");
                json_str(&mut line, &e);
                line.push_str("}\n");
                let _ = f.write_all(line.as_bytes());
            }
            std::process::exit(1);
        }
    }
}

/// Writes the `toshi-pty-holder <version>` line to stdout.
fn print_version() {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "toshi-pty-holder {}", env!("CARGO_PKG_VERSION"));
    let _ = out.flush();
}

/// Takes ownership of `--ready-fd` and keeps it out of the child (`FD_CLOEXEC`).
fn open_ready(fd: i32) -> Result<File, String> {
    hardening::set_cloexec(fd).map_err(|e| format!("--ready-fd {fd}: {e}"))?;
    // SAFETY: the caller hands us `fd`; `File` closes it on drop.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn cwd_string(cwd: Option<&Path>) -> String {
    cwd.map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Reads the token, then the optional child-environment block, from `--token-fd` until EOF.
///
/// A writer sending only the 32-byte token gets an empty child environment.
fn read_secret(fd: i32) -> Result<([u8; TOKEN_LEN], ChildEnv), String> {
    // SAFETY: F_DUPFD_CLOEXEC only duplicates the descriptor; the copy shares its file offset.
    let rest_fd = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if rest_fd < 0 {
        return Err(format!("--token-fd {fd}: not an open descriptor"));
    }
    // SAFETY: `rest_fd` is a fresh descriptor we own; `File` closes it on drop.
    let rest = unsafe { File::from_raw_fd(rest_fd) };
    let token = hardening::read_token(fd)?;
    let mut block = Vec::new();
    rest.take(MAX_ENV_BLOCK as u64 + 1)
        .read_to_end(&mut block)
        .map_err(|e| format!("--token-fd {fd}: reading child environment: {e}"))?;
    if block.len() > MAX_ENV_BLOCK {
        return Err(format!(
            "--token-fd {fd}: child environment over {MAX_ENV_BLOCK} bytes"
        ));
    }
    let env = parse_env_block(&block).map_err(|e| format!("--token-fd {fd}: {e}"))?;
    Ok((token, env))
}

/// Decodes `[count: u32 BE]` then `count` x `[key_len: u32 BE][key][val_len: u32 BE][val]`.
fn parse_env_block(b: &[u8]) -> Result<ChildEnv, String> {
    if b.is_empty() {
        return Ok(Vec::new());
    }
    let mut at = 0usize;
    let u32_be =
        |at: &mut usize| take(b, at, 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]));
    let count = u32_be(&mut at)?;
    if count > MAX_ENV_ENTRIES {
        return Err(format!("child environment over {MAX_ENV_ENTRIES} entries"));
    }
    let mut env = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let kl = u32_be(&mut at)? as usize;
        let key = take(b, &mut at, kl)?.to_vec();
        let vl = u32_be(&mut at)? as usize;
        let val = take(b, &mut at, vl)?.to_vec();
        if key.is_empty() || key.contains(&b'=') || key.contains(&0) {
            return Err("child environment key is empty or contains '=' or NUL".to_string());
        }
        if val.contains(&0) {
            return Err("child environment value contains NUL".to_string());
        }
        env.push((OsString::from_vec(key), OsString::from_vec(val)));
    }
    if at != b.len() {
        return Err("trailing bytes after child environment".to_string());
    }
    Ok(env)
}

/// The next `n` bytes of `b` from `*at`, advancing it.
fn take<'a>(b: &'a [u8], at: &mut usize, n: usize) -> Result<&'a [u8], String> {
    let end = at
        .checked_add(n)
        .filter(|&e| e <= b.len())
        .ok_or_else(|| "child environment truncated".to_string())?;
    let s = &b[*at..end];
    *at = end;
    Ok(s)
}

/// Startup in SPEC order; the ready line is written by the caller only once this succeeds.
fn start(
    args: &Args,
    sock_bound: &mut Option<PathBuf>,
) -> Result<(event_loop::Holder, File), String> {
    let (token, child_env) = read_secret(args.token_fd)?;
    manifest::ensure_private_dir(&args.state_dir)?;
    manifest::ensure_private_dir(&args.sock_dir)?;
    let lock = manifest::acquire_lock(&args.state_dir, &args.pane_id)?;
    let sock_path = args.sock_dir.join(format!("{}.sock", args.pane_id));
    hardening::validate_sock_path(&sock_path)?;
    let plan = pty::SpawnPlan::new(&args.cmd, args.cwd.as_deref(), args.sandboxed, &child_env)?;
    drop(child_env);
    let (cols, rows) = vt_guard::clamp_size(args.cols, args.rows);
    let pty = pty::open_pty(cols, rows)?;
    let listener = hardening::bind_listener(&sock_path)?;
    *sock_bound = Some(sock_path.clone());
    let sig = pty::install_signal_pipe()?;
    let child = pty::spawn_child(&pty, &plan)?;
    let pty::Pty { master, slave } = pty;
    drop(slave);
    let manifest = Manifest {
        pane_id: args.pane_id.clone(),
        pid: child,
        sock_path: sock_path.to_string_lossy().into_owned(),
        cols,
        rows,
        created_at_ms: now_ms(),
        owner_kind: args.owner_kind,
        owner_principal_id: args.owner_principal_id.clone(),
        share_mode: args.share_mode,
        title: args.title.clone().unwrap_or_else(|| plan.program_name()),
        cwd: cwd_string(args.cwd.as_deref()),
        exited: false,
        exit_code: 0,
    };
    if let Err(e) = manifest.write_atomic(&args.state_dir) {
        pty::signal_group(child, libc::SIGKILL);
        let _ = pty::wait_child(child, 0);
        return Err(format!("writing manifest: {e}"));
    }
    debug_assert!(lock.as_raw_fd() >= 0);
    let holder = event_loop::Holder {
        token,
        master,
        listener,
        sig,
        child,
        manifest,
        state_dir: args.state_dir.clone(),
        sock_path,
    };
    Ok((holder, lock))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(b: &mut Vec<u8>, k: &[u8], v: &[u8]) {
        for part in [k, v] {
            b.extend_from_slice(&u32::try_from(part.len()).unwrap_or(0).to_be_bytes());
            b.extend_from_slice(part);
        }
    }

    #[test]
    fn env_block_parses_and_rejects_bad_entries() {
        assert_eq!(parse_env_block(&[]), Ok(Vec::new()));
        let mut b = 2u32.to_be_bytes().to_vec();
        entry(&mut b, b"A", b"1");
        entry(&mut b, b"B_KEY", b"");
        assert_eq!(
            parse_env_block(&b),
            Ok(vec![("A".into(), "1".into()), ("B_KEY".into(), "".into())])
        );
        b.push(0);
        assert!(parse_env_block(&b).is_err(), "trailing bytes");
        for (k, v) in [
            (&b""[..], &b"x"[..]),
            (&b"A=B"[..], &b"x"[..]),
            (&b"A\0"[..], &b"x"[..]),
            (&b"A"[..], &b"x\0"[..]),
        ] {
            let mut b = 1u32.to_be_bytes().to_vec();
            entry(&mut b, k, v);
            assert!(parse_env_block(&b).is_err(), "{k:?}={v:?}");
        }
        assert!(parse_env_block(&257u32.to_be_bytes()).is_err(), "count cap");
        assert!(
            parse_env_block(&[0, 0, 0, 1, 0, 0, 0, 9, b'A']).is_err(),
            "truncated"
        );
    }
}
