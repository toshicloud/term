//! Holder discovery, binary resolution, spawning, manifest/lock management, and `TPTH` client.
//!
//! All paths, binary names, and environment variable overrides are parameterized so callers can
//! reuse the exact protocol, manifest format, and startup handshake implemented by the holder
//! daemon without pulling in any external dependencies.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub use crate::args::{OwnerKind, ShareMode, valid_pane_id};
pub use crate::hardening::MAX_SOCK_PATH;
pub use crate::manifest::Manifest;
pub use crate::proto::{
    ClientFrame, HANDSHAKE_LEN, HolderFrame, MAGIC, MAX_INBOUND_FRAME, ScreenResult, TOKEN_LEN,
};
pub use crate::vt_guard::{MAX_COLS, MAX_ROWS, MIN_COLS, MIN_ROWS};

/// Default holder executable name installed by this crate.
pub const DEFAULT_HOLDER_BIN: &str = "toshi-pty-holder";
/// Maximum number of child environment entries carried on `--token-fd`.
pub const MAX_CHILD_ENV: usize = crate::MAX_ENV_ENTRIES as usize;
/// Maximum byte length of the encoded child environment block on `--token-fd`.
pub const MAX_CHILD_ENV_BYTES: usize = crate::MAX_ENV_BLOCK;
/// Default timeout for a newly spawned holder to emit its ready line.
pub const DEFAULT_READY_TIMEOUT: Duration = Duration::from_secs(10);
/// Default timeout for the `TPTH` client handshake.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum accepted ready-line length in bytes.
const MAX_READY_LINE_BYTES: usize = 4096;

/// Parameterization for [`Dirs::resolve`] and [`Dirs::resolve_from`].
#[derive(Clone, Copy, Debug)]
pub struct DirsConfig<'a> {
    /// Environment variable that scopes both state and socket directories when set.
    pub home_env: Option<&'a str>,
    /// Subdirectory appended under `$XDG_STATE_HOME` or `$HOME/.local/state` when `home_env` is
    /// unset (for example `"my-app/panes"`).
    pub default_state_subdir: &'a str,
    /// Subdirectory appended under `home_env` when set (for example `"panes"`).
    pub scoped_state_subdir: &'a str,
    /// Prefix used for runtime socket directories (for example `"ph"` -> `ph-<hash>`).
    pub sock_prefix: &'a str,
    /// Representative pane ID used to verify socket paths fit within [`MAX_SOCK_PATH`].
    pub sample_pane_id: &'a str,
}

impl Default for DirsConfig<'_> {
    fn default() -> Self {
        Self {
            home_env: None,
            default_state_subdir: "toshi-pty/panes",
            scoped_state_subdir: "panes",
            sock_prefix: "tp",
            sample_pane_id: "p_0000000000000000",
        }
    }
}

/// Private directories holding pane state and Unix sockets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dirs {
    /// Durable `0700` state directory storing `<pane_id>.lock`, `.token`, and `.json`.
    pub state_dir: PathBuf,
    /// Short `0700` socket directory storing `<pane_id>.sock`.
    pub sock_dir: PathBuf,
}

impl Dirs {
    /// Creates a [`Dirs`] value from explicit state and socket directories.
    pub fn new(state_dir: impl Into<PathBuf>, sock_dir: impl Into<PathBuf>) -> Self {
        Self {
            state_dir: state_dir.into(),
            sock_dir: sock_dir.into(),
        }
    }

    /// Resolves directories from the current process environment using `config`.
    pub fn resolve(config: &DirsConfig<'_>) -> Self {
        Self::resolve_from(
            config,
            |key| {
                std::env::var_os(key)
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            },
            euid(),
        )
    }

    /// Resolves directories from a caller-supplied environment lookup function and UID.
    ///
    /// When `config.home_env` resolves to a path, the path is normalized (canonicalizing the
    /// longest existing ancestor so symlinks and `..` match OS resolution) and hashed into a
    /// short socket folder name under `$XDG_RUNTIME_DIR` if it fits [`MAX_SOCK_PATH`], falling
    /// back to `/tmp/<prefix>-<uid>-<hash>`.
    pub fn resolve_from(
        config: &DirsConfig<'_>,
        env: impl Fn(&str) -> Option<PathBuf>,
        uid: u32,
    ) -> Self {
        if let Some(home_env) = config.home_env
            && let Some(home) = env(home_env)
        {
            let norm = normalize_home_path(&home);
            let hash = home_hash(&norm);
            let state_dir = norm.join(config.scoped_state_subdir);
            let sock_dir = env("XDG_RUNTIME_DIR")
                .map(|run| run.join(format!("{}-{hash}", config.sock_prefix)))
                .filter(|cand| {
                    cand.join(format!("{}.sock", config.sample_pane_id))
                        .as_os_str()
                        .as_encoded_bytes()
                        .len()
                        <= MAX_SOCK_PATH
                })
                .unwrap_or_else(|| {
                    PathBuf::from(format!("/tmp/{}-{uid}-{hash}", config.sock_prefix))
                });
            return Self {
                state_dir,
                sock_dir,
            };
        }
        let state_dir = match env("XDG_STATE_HOME") {
            Some(state) => state.join(config.default_state_subdir),
            None => env("HOME")
                .unwrap_or_else(|| PathBuf::from("/nonexistent"))
                .join(".local/state")
                .join(config.default_state_subdir),
        };
        let sock_dir = match env("XDG_RUNTIME_DIR") {
            Some(run) => run.join(config.sock_prefix),
            None => PathBuf::from(format!("/tmp/{}-{uid}", config.sock_prefix)),
        };
        Self {
            state_dir,
            sock_dir,
        }
    }

    /// Returns `<state_dir>/<pane_id>.<ext>`.
    pub fn state_file(&self, pane_id: &str, ext: &str) -> PathBuf {
        self.state_dir.join(format!("{pane_id}.{ext}"))
    }

    /// Returns `<sock_dir>/<pane_id>.sock`.
    pub fn sock_path(&self, pane_id: &str) -> PathBuf {
        self.sock_dir.join(format!("{pane_id}.sock"))
    }

    /// Creates both directories with mode `0700` and verifies both are owned by this user and
    /// inaccessible to group/other users.
    pub fn ensure(&self) -> io::Result<()> {
        ensure_private_dir(&self.state_dir)?;
        ensure_private_dir(&self.sock_dir)
    }
}

fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
}

/// Resolves a holder executable by explicit override environment variable, next to the current
/// executable, under sibling install subdirectories, or on a trusted `PATH`.
///
/// An explicit override path must be absolute and executable; relative overrides fail closed and
/// return `None`. Directories on `PATH` must be absolute, free of `..`, and not world-writable.
pub fn find_holder_bin(
    bin_name: &str,
    env_override: Option<&str>,
    extra_subdirs: &[&str],
) -> Option<PathBuf> {
    if let Some(var) = env_override
        && let Some(bin) = std::env::var_os(var).filter(|v| !v.is_empty())
    {
        let path = Path::new(&bin);
        if !path.is_absolute() {
            return None;
        }
        return path.canonicalize().ok().filter(|p| is_executable(p));
    }
    let name = format!("{bin_name}{}", std::env::consts::EXE_SUFFIX);
    if let Ok(exe) = std::env::current_exe() {
        let exe = exe.canonicalize().unwrap_or(exe);
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(&name);
            if is_executable(&sibling) {
                return Some(sibling);
            }
            if let Some(prefix) = dir.parent() {
                for folder in extra_subdirs {
                    let bin = if folder.is_empty() {
                        prefix.join(&name)
                    } else {
                        prefix.join(folder).join(&name)
                    };
                    if is_executable(&bin) {
                        return Some(bin);
                    }
                }
            }
        }
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| {
            dir.is_absolute() && !dir.components().any(|part| part == Component::ParentDir)
        })
        .filter(|dir| {
            dir.metadata()
                .is_ok_and(|m| m.is_dir() && m.mode() & 0o002 == 0)
        })
        .map(|dir| dir.join(&name))
        .find(|bin| is_executable(bin))
}

/// Resolves [`DEFAULT_HOLDER_BIN`] using an optional override environment variable name and the
/// standard `["libexec", ""]` sibling layout.
pub fn default_holder_bin(env_override: Option<&str>) -> Option<PathBuf> {
    find_holder_bin(DEFAULT_HOLDER_BIN, env_override, &["libexec", ""])
}

/// Returns this process's effective UID.
pub fn euid() -> u32 {
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    check_private_dir(dir)
}

/// Fails unless `dir` is a non-symlink directory owned by this user with mode `0700`.
pub fn check_private_dir(dir: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != euid() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is not a private 0700 folder of this user",
                dir.display()
            ),
        ));
    }
    Ok(())
}

/// Returns `true` if `sock` is absolute, within [`MAX_SOCK_PATH`], and inside a private `0700`
/// directory owned by this user.
pub fn sock_in_private_dir(sock: &Path) -> bool {
    sock.is_absolute()
        && sock.as_os_str().len() <= MAX_SOCK_PATH
        && sock
            .parent()
            .is_some_and(|dir| check_private_dir(dir).is_ok())
}

/// Writes `<pane_id>.token` atomically with mode `0600`.
pub fn write_token(dirs: &Dirs, pane_id: &str, token: &[u8; TOKEN_LEN]) -> io::Result<()> {
    let path = dirs.state_file(pane_id, "token");
    let tmp = dirs.state_file(pane_id, "token.tmp");
    let _ = fs::remove_file(&tmp);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(&tmp)?;
    let res = file
        .write_all(token)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&tmp, &path));
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Reads `<pane_id>.token`, requiring a non-symlink `0600` file owned by this user containing
/// exactly [`TOKEN_LEN`] bytes.
pub fn read_token(dirs: &Dirs, pane_id: &str) -> io::Result<[u8; TOKEN_LEN]> {
    let path = dirs.state_file(pane_id, "token");
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(&path)?;
    let meta = file.metadata()?;
    if meta.uid() != euid()
        || meta.permissions().mode() & 0o777 != 0o600
        || meta.len() != TOKEN_LEN as u64
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a 0600 {TOKEN_LEN}-byte token", path.display()),
        ));
    }
    let mut token = [0u8; TOKEN_LEN];
    file.read_exact(&mut token)?;
    Ok(token)
}

/// Reads and parses a `<pane_id>.json` [`Manifest`].
pub fn read_manifest(path: &Path) -> io::Result<Manifest> {
    let text = fs::read_to_string(path)?;
    Manifest::from_json(&text)
}

/// Attempts a non-blocking exclusive `flock` on `path`.
///
/// Returns `Ok(Some(file))` if acquired (released when `file` is dropped), or `Ok(None)` when
/// another open file description currently holds the lock.
pub fn try_lock(path: &Path) -> io::Result<Option<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path)?;
    // SAFETY: `file` owns a valid open descriptor for the duration of the call.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        return Ok(Some(file));
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
        Ok(None)
    } else {
        Err(err)
    }
}

/// Returns `true` if a live holder currently holds `<pane_id>.lock`.
///
/// A missing lock file is reported as `Ok(false)`.
pub fn lock_held(dirs: &Dirs, pane_id: &str) -> io::Result<bool> {
    match try_lock(&dirs.state_file(pane_id, "lock")) {
        Ok(lock) => Ok(lock.is_none()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Opens (or creates `0600`) `<pane_id>.lock` and takes a non-blocking exclusive `flock`.
///
/// Returns `Ok(Some(file))` when acquired, `Ok(None)` when another open file description holds the
/// lock, or `Err` on other I/O errors (for example missing `state_dir`).
fn try_lock_for_cleanup(dirs: &Dirs, pane_id: &str) -> io::Result<Option<File>> {
    let path = dirs.state_file(pane_id, "lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path)?;
    // SAFETY: `file` owns a valid open descriptor for the duration of the call.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        return Ok(Some(file));
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
        Ok(None)
    } else {
        Err(err)
    }
}

fn is_unix_socket(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket())
}

fn remove_socket_if_owned(path: &Path) {
    if is_unix_socket(path) {
        let _ = fs::remove_file(path);
    }
}

fn matches_pane_socket(dirs: &Dirs, pane_id: &str, candidate: &Path) -> bool {
    let expected = dirs.sock_path(pane_id);
    if candidate == expected {
        return true;
    }
    if candidate.file_name() != expected.file_name() {
        return false;
    }
    let (Some(cand_parent), Some(exp_parent)) = (candidate.parent(), expected.parent()) else {
        return false;
    };
    match (fs::canonicalize(cand_parent), fs::canonicalize(exp_parent)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Removes a dead holder's state files and socket path while holding an exclusive `flock` on
/// `<pane_id>.lock`.
///
/// The lock file itself is intentionally kept so concurrent starters and cleaners always
/// synchronize on the same inode. Only Unix sockets matching `dirs.sock_path(pane_id)` are ever
/// unlinked; unrelated sockets and regular files are left untouched.
pub fn remove_dead_files(dirs: &Dirs, pane_id: &str, sock_path: Option<&Path>) {
    let Ok(Some(_lock)) = try_lock_for_cleanup(dirs, pane_id) else {
        return;
    };
    for ext in ["token", "json", "json.tmp", "token.tmp"] {
        let _ = fs::remove_file(dirs.state_file(pane_id, ext));
    }
    remove_socket_if_owned(&dirs.sock_path(pane_id));
    if let Some(sock) = sock_path
        && matches_pane_socket(dirs, pane_id, sock)
    {
        remove_socket_if_owned(sock);
    }
}

/// Arguments used to spawn a holder process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnSpec {
    /// Safe pane identifier.
    pub pane_id: String,
    /// Initial column count.
    pub cols: u16,
    /// Initial row count.
    pub rows: u16,
    /// Optional initial working directory.
    pub cwd: String,
    /// Optional initial display title.
    pub title: String,
    /// Pane owner kind.
    pub owner_kind: OwnerKind,
    /// Pane owner principal identifier.
    pub owner_principal_id: String,
    /// Pane sharing mode.
    pub share_mode: ShareMode,
    /// Whether to run the child with `--sandboxed` hardening.
    pub sandboxed: bool,
    /// Whether to pass `--no-os-sandbox` (primarily for isolated tests).
    pub no_os_sandbox: bool,
    /// Child command and arguments (empty uses `$SHELL` or `/bin/sh`).
    pub command: Vec<String>,
    /// Environment variables passed to the PTY child over `--token-fd` (never in argv/env).
    pub env: Vec<(String, String)>,
}

/// Metadata emitted on the holder's `--ready-fd` once startup succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ready {
    /// Child process ID reported by the holder.
    pub pid: i64,
    /// Unix domain socket path bound by the holder.
    pub sock_path: PathBuf,
}

/// Owns a newly spawned holder process until the caller detaches it into a background reaper.
///
/// Dropping a [`SpawnedHolder`] before calling [`Self::detach_reaper`] terminates and reaps the
/// spawned process group.
pub struct SpawnedHolder {
    ready: Ready,
    child: Option<ChildGuard>,
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(Some(_))) {
            return;
        }
        // SAFETY: `setsid` in `pre_exec` made our unreaped child leader of its own process group.
        unsafe { libc::kill(-(self.0.id() as libc::pid_t), libc::SIGKILL) };
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl SpawnedHolder {
    /// Returns the parsed ready line reported by the holder.
    pub fn ready(&self) -> &Ready {
        &self.ready
    }

    /// Transfers child reaping to a background thread and returns the [`Ready`] metadata.
    pub fn detach_reaper(self) -> io::Result<Ready> {
        if let Some(mut child) = self.child {
            std::thread::Builder::new()
                .name("pty-holder-reap".into())
                .spawn(move || {
                    let _ = child.0.wait();
                })?;
        }
        Ok(self.ready)
    }
}

/// Creates an `O_CLOEXEC` pipe returning `(read_end, write_end)`.
fn cloexec_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as RawFd; 2];
    #[cfg(target_os = "linux")]
    // SAFETY: `fds` points to storage for two descriptors.
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    #[cfg(not(target_os = "linux"))]
    // SAFETY: `fds` points to storage for two descriptors; both are marked `FD_CLOEXEC`.
    let rc = unsafe {
        let rc = libc::pipe(fds.as_mut_ptr());
        if rc == 0 {
            libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(fds[1], libc::F_SETFD, libc::FD_CLOEXEC);
        }
        rc
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel just returned two uniquely owned open descriptors.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// Builds the holder argv following the executable path (never includes the token).
pub fn holder_args(dirs: &Dirs, spec: &SpawnSpec, token_fd: RawFd, ready_fd: RawFd) -> Vec<String> {
    let mut args = vec![
        "--pane-id".into(),
        spec.pane_id.clone(),
        "--state-dir".into(),
        dirs.state_dir.display().to_string(),
        "--sock-dir".into(),
        dirs.sock_dir.display().to_string(),
        "--cols".into(),
        spec.cols.to_string(),
        "--rows".into(),
        spec.rows.to_string(),
    ];
    if !spec.cwd.is_empty() {
        args.extend(["--cwd".into(), spec.cwd.clone()]);
    }
    if !spec.title.is_empty() {
        args.extend(["--title".into(), spec.title.clone()]);
    }
    args.extend([
        "--owner-kind".into(),
        spec.owner_kind.as_str().into(),
        "--owner-principal-id".into(),
        spec.owner_principal_id.clone(),
        "--share-mode".into(),
        spec.share_mode.as_str().into(),
        "--token-fd".into(),
        token_fd.to_string(),
        "--ready-fd".into(),
        ready_fd.to_string(),
    ]);
    if spec.sandboxed {
        args.push("--sandboxed".into());
    }
    if spec.no_os_sandbox {
        args.push("--no-os-sandbox".into());
    }
    if !spec.command.is_empty() {
        args.push("--".into());
        args.extend(spec.command.iter().cloned());
    }
    args
}

/// Encodes child environment variables for transmission after the token on `--token-fd`.
///
/// An empty slice encodes to zero bytes; otherwise encodes `[count: u32 BE]` followed by
/// `count` pairs of `[key_len: u32 BE][key][val_len: u32 BE][val]`.
pub fn encode_child_env(env: &[(String, String)]) -> Result<Vec<u8>, &'static str> {
    if env.len() > MAX_CHILD_ENV {
        return Err("over 256 env entries");
    }
    let mut out = Vec::new();
    if env.is_empty() {
        return Ok(out);
    }
    out.extend_from_slice(&(env.len() as u32).to_be_bytes());
    for (k, v) in env {
        if k.is_empty() || k.contains(['=', '\0']) || v.contains('\0') {
            return Err("env names must be non-empty, without '=' or NUL, and values without NUL");
        }
        if out.len() + 8 + k.len() + v.len() > MAX_CHILD_ENV_BYTES {
            return Err("env over 64 KiB");
        }
        for part in [k, v] {
            out.extend_from_slice(&(part.len() as u32).to_be_bytes());
            out.extend_from_slice(part.as_bytes());
        }
    }
    Ok(out)
}

/// Validates a sandboxed pane's working directory: absolute, free of `..`, free of symlink
/// components, and pointing to a directory.
pub fn validate_sandboxed_cwd(cwd: &Path) -> io::Result<()> {
    if !cwd.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("sandboxed cwd must be absolute: {}", cwd.display()),
        ));
    }
    let mut cur = PathBuf::new();
    for comp in cwd.components() {
        match comp {
            Component::ParentDir => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("sandboxed cwd must not contain '..': {}", cwd.display()),
                ));
            }
            Component::CurDir => {}
            Component::RootDir => cur.push(comp.as_os_str()),
            Component::Normal(part) => {
                cur.push(part);
                let meta = fs::symlink_metadata(&cur)?;
                if meta.file_type().is_symlink() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("sandboxed cwd must not traverse symlink {}", cur.display()),
                    ));
                }
            }
            Component::Prefix(p) => cur.push(p.as_os_str()),
        }
    }
    if !fs::symlink_metadata(&cur)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("sandboxed cwd is not a directory: {}", cur.display()),
        ));
    }
    Ok(())
}

/// Spawns `bin` using [`DEFAULT_READY_TIMEOUT`] and detaches its reaper on success.
pub fn spawn_holder(
    bin: &Path,
    dirs: &Dirs,
    spec: &SpawnSpec,
    token: &[u8; TOKEN_LEN],
) -> io::Result<Ready> {
    spawn_holder_with_timeout(bin, dirs, spec, token, DEFAULT_READY_TIMEOUT)
}

/// Spawns `bin` with an explicit ready-line timeout and detaches its reaper on success.
pub fn spawn_holder_with_timeout(
    bin: &Path,
    dirs: &Dirs,
    spec: &SpawnSpec,
    token: &[u8; TOKEN_LEN],
    ready_timeout: Duration,
) -> io::Result<Ready> {
    spawn_managed_holder(bin, dirs, spec, token, ready_timeout)?.detach_reaper()
}

/// Spawns `bin` and returns a [`SpawnedHolder`] guard that terminates the child on drop until
/// [`SpawnedHolder::detach_reaper`] is called.
pub fn spawn_managed_holder(
    bin: &Path,
    dirs: &Dirs,
    spec: &SpawnSpec,
    token: &[u8; TOKEN_LEN],
    ready_timeout: Duration,
) -> io::Result<SpawnedHolder> {
    if !bin.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected absolute holder path",
        ));
    }
    if spec.sandboxed && !spec.cwd.is_empty() {
        validate_sandboxed_cwd(Path::new(&spec.cwd))?;
    }
    let env =
        encode_child_env(&spec.env).map_err(|m| io::Error::new(io::ErrorKind::InvalidInput, m))?;
    let (token_r, token_w) = cloexec_pipe()?;
    let (ready_r, ready_w) = cloexec_pipe()?;
    let (child_token, child_ready) = (token_r.as_raw_fd(), ready_w.as_raw_fd());
    let mut cmd = Command::new(bin);
    cmd.args(holder_args(dirs, spec, child_token, child_ready))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: runs after fork and before exec; calls only async-signal-safe `setsid` and `fcntl`.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            for fd in [child_token, child_ready] {
                if libc::fcntl(fd, libc::F_SETFD, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let child = ChildGuard(cmd.spawn()?);
    drop((token_r, ready_w));
    let deadline = Instant::now() + ready_timeout;
    write_pipe_with_deadline(token_w, &[token, &env], deadline)?;
    let line = read_ready_line(ready_r, deadline)?;
    let ready = parse_ready(&line, &dirs.sock_path(&spec.pane_id))?;
    Ok(SpawnedHolder {
        ready,
        child: Some(child),
    })
}

/// Writes `chunks` sequentially to `fd` using non-blocking I/O and `poll(POLLOUT)` bounded by
/// `deadline`, closing `fd` before returning so the holder observes EOF.
fn write_pipe_with_deadline(fd: OwnedFd, chunks: &[&[u8]], deadline: Instant) -> io::Result<()> {
    crate::hardening::set_nonblocking(fd.as_raw_fd())?;
    let mut file = File::from(fd);
    for chunk in chunks {
        let mut off = 0usize;
        while off < chunk.len() {
            let now = Instant::now();
            if now >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "holder did not read token pipe in time",
                ));
            }
            let left = deadline.saturating_duration_since(now);
            let mut pfd = libc::pollfd {
                fd: file.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            };
            // SAFETY: `pfd` points to one valid `pollfd` struct for the duration of the call.
            let rc =
                unsafe { libc::poll(&mut pfd, 1, left.as_millis().min(i32::MAX as u128) as i32) };
            if rc == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "holder did not read token pipe in time",
                ));
            }
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            if pfd.revents & libc::POLLNVAL != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "token pipe descriptor invalid",
                ));
            }
            match file.write(&chunk[off..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "short write to token pipe",
                    ));
                }
                Ok(n) => off += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

fn read_ready_line(fd: OwnedFd, deadline: Instant) -> io::Result<String> {
    let mut file = File::from(fd);
    let mut line = Vec::new();
    let mut buf = [0u8; 512];
    while !line.contains(&b'\n') {
        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "holder wrote no ready line in time",
            ));
        }
        let left = deadline.saturating_duration_since(now);
        let mut pfd = libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` points to one valid `pollfd` struct for the duration of the call.
        let rc = unsafe { libc::poll(&mut pfd, 1, left.as_millis().min(i32::MAX as u128) as i32) };
        if rc == 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "holder wrote no ready line in time",
            ));
        }
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "holder exited before it was ready",
            ));
        }
        line.extend_from_slice(&buf[..n]);
        if line.len() > MAX_READY_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "holder ready line too long",
            ));
        }
    }
    let end = line.iter().position(|&b| b == b'\n').unwrap_or(line.len());
    Ok(String::from_utf8_lossy(&line[..end]).into_owned())
}

/// Parses a ready line `{"ok":true,"pid":..,"sock_path":".."}` and verifies it matches
/// `expected_sock`.
pub fn parse_ready(line: &str, expected_sock: &Path) -> io::Result<Ready> {
    let bad = |e: io::Error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("holder ready line: {e}"),
        )
    };
    let (pid, sock_str) = crate::manifest::parse_ready_json(line).map_err(bad)?;
    let sock_path = PathBuf::from(sock_str);
    if sock_path != expected_sock {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "holder ready line: sock_path is not this pane's socket",
        ));
    }
    Ok(Ready { pid, sock_path })
}

/// Connects to `sock_path` and completes the `TPTH` handshake using [`DEFAULT_HANDSHAKE_TIMEOUT`].
pub fn connect_stream(sock_path: &Path, token: &[u8; TOKEN_LEN]) -> io::Result<UnixStream> {
    connect_stream_with_timeout(sock_path, token, DEFAULT_HANDSHAKE_TIMEOUT)
}

/// Connects to `sock_path` and completes the `TPTH` handshake with an explicit timeout.
pub fn connect_stream_with_timeout(
    sock_path: &Path,
    token: &[u8; TOKEN_LEN],
    timeout: Duration,
) -> io::Result<UnixStream> {
    let mut stream = UnixStream::connect(sock_path)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    crate::proto::client_handshake(&mut stream, token)?;
    stream.set_read_timeout(None)?;
    stream.set_write_timeout(None)?;
    Ok(stream)
}

/// Typed synchronous client over an authenticated `TPTH` Unix domain socket.
#[derive(Debug)]
pub struct Client {
    stream: UnixStream,
}

impl Client {
    /// Connects to `sock_path` and authenticates with `token`.
    pub fn connect(sock_path: &Path, token: &[u8; TOKEN_LEN]) -> io::Result<Self> {
        Ok(Self::from_stream(connect_stream(sock_path, token)?))
    }

    /// Connects to `sock_path` and authenticates with `token` using an explicit handshake timeout.
    pub fn connect_with_timeout(
        sock_path: &Path,
        token: &[u8; TOKEN_LEN],
        timeout: Duration,
    ) -> io::Result<Self> {
        Ok(Self::from_stream(connect_stream_with_timeout(
            sock_path, token, timeout,
        )?))
    }

    /// Wraps an already authenticated [`UnixStream`].
    pub fn from_stream(stream: UnixStream) -> Self {
        Self { stream }
    }

    /// Borrows the underlying [`UnixStream`].
    pub fn stream(&self) -> &UnixStream {
        &self.stream
    }

    /// Mutably borrows the underlying [`UnixStream`].
    pub fn stream_mut(&mut self) -> &mut UnixStream {
        &mut self.stream
    }

    /// Consumes this client and returns the underlying [`UnixStream`].
    pub fn into_stream(self) -> UnixStream {
        self.stream
    }

    /// Sends a typed [`ClientFrame`].
    pub fn send(&mut self, frame: &ClientFrame) -> io::Result<()> {
        crate::proto::write_client_frame(&mut self.stream, frame)
    }

    /// Receives and decodes the next [`HolderFrame`].
    pub fn recv(&mut self) -> io::Result<HolderFrame> {
        crate::proto::read_holder_frame(&mut self.stream)
    }

    /// Sends raw PTY input bytes (`0x01`).
    pub fn send_input(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(&ClientFrame::Input(data.to_vec()))
    }

    /// Sends a terminal resize (`0x02`).
    pub fn resize(&mut self, cols: u16, rows: u16) -> io::Result<()> {
        self.send(&ClientFrame::Resize { cols, rows })
    }

    /// Requests a viewport snapshot (`0x03`).
    pub fn request_snapshot(&mut self) -> io::Result<()> {
        self.send(&ClientFrame::RequestSnapshot)
    }

    /// Requests sanitized plain-text screen contents (`0x04`).
    pub fn read_screen(
        &mut self,
        req_id: u32,
        max_lines: u32,
        include_scrollback: bool,
    ) -> io::Result<()> {
        self.send(&ClientFrame::ReadScreen {
            req_id,
            max_lines,
            include_scrollback,
        })
    }

    /// Requests a foreground process tripwire check (`0x05`).
    pub fn check_foreground(&mut self, req_id: u32) -> io::Result<()> {
        self.send(&ClientFrame::CheckForeground { req_id })
    }

    /// Requests best-effort terminal state metadata (`0x08`).
    pub fn get_terminal_state(&mut self, req_id: u32) -> io::Result<()> {
        self.send(&ClientFrame::GetTerminalState { req_id })
    }

    /// Updates manifest share mode and title (`0x07`).
    pub fn update_metadata(&mut self, share_mode: ShareMode, title: &str) -> io::Result<()> {
        self.send(&ClientFrame::UpdateMetadata {
            share_mode: share_mode.to_wire(),
            title: title.to_owned(),
        })
    }

    /// Requests termination of the child process group (`0x06`).
    pub fn close(&mut self, force: bool) -> io::Result<()> {
        self.send(&ClientFrame::Close { force })
    }
}

/// A live holder discovered by scanning `state_dir`.
#[derive(Debug)]
pub struct Found {
    /// Parsed manifest from `<pane_id>.json`.
    pub manifest: Manifest,
    /// Bearer token loaded from `<pane_id>.token`.
    pub token: [u8; TOKEN_LEN],
    /// Verified private Unix socket path.
    pub sock_path: PathBuf,
}

/// Scans `dirs.state_dir` for pane manifests.
///
/// Holders whose `<pane_id>.lock` is actively held and whose socket/token pass privacy checks are
/// returned for reattachment. Dead holders' stale files are removed.
pub fn discover(dirs: &Dirs) -> Vec<Found> {
    let Ok(entries) = fs::read_dir(&dirs.state_dir) else {
        return Vec::new();
    };
    if check_private_dir(&dirs.state_dir).is_err() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pane_id) = name.to_str().and_then(|n| n.strip_suffix(".json")) else {
            continue;
        };
        if !valid_pane_id(pane_id) {
            continue;
        }
        let manifest = read_manifest(&entry.path())
            .ok()
            .filter(|m| m.pane_id == pane_id);
        let sock_path = manifest.as_ref().map(|m| PathBuf::from(&m.sock_path));
        match lock_held(dirs, pane_id) {
            Ok(true) => {}
            Ok(false) => {
                remove_dead_files(
                    dirs,
                    pane_id,
                    sock_path.as_deref().filter(|p| {
                        sock_in_private_dir(p) && matches_pane_socket(dirs, pane_id, p)
                    }),
                );
                continue;
            }
            Err(_) => continue,
        }
        let (Some(manifest), Some(sock_path)) = (manifest, sock_path) else {
            continue;
        };
        if !sock_in_private_dir(&sock_path) {
            continue;
        }
        let Ok(token) = read_token(dirs, pane_id) else {
            continue;
        };
        found.push(Found {
            manifest,
            token,
            sock_path,
        });
    }
    found
}

/// Normalizes a home path by canonicalizing its longest existing ancestor so symlinks and `..`
/// match OS resolution without unsafe lexical collapsing.
fn normalize_home_path(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(canon) = fs::canonicalize(&abs) {
        return canon;
    }
    let mut cur = abs.as_path();
    let mut tail = Vec::new();
    while let Some(name) = cur.file_name() {
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent;
        if let Ok(canon) = fs::canonicalize(cur) {
            let mut out = canon;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
    }
    let mut out = PathBuf::new();
    for comp in abs.components() {
        if comp != Component::CurDir {
            out.push(comp.as_os_str());
        }
    }
    out
}

/// Deterministic 8-hex-char folded 64-bit FNV-1a hash of a normalized path.
fn home_hash(normalized: &Path) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut h = FNV_OFFSET;
    for &b in normalized.as_os_str().as_encoded_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    let folded = (h ^ (h >> 32)) as u32;
    format!("{folded:08x}")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    fn must<T, E: std::fmt::Display>(res: Result<T, E>, what: &str) -> T {
        match res {
            Ok(v) => v,
            Err(e) => panic!("{what}: {e}"),
        }
    }

    struct Scratch {
        root: PathBuf,
        dirs: Dirs,
    }

    impl Scratch {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let name = format!(
                "tpc-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            );
            let mut base = std::env::temp_dir();
            if base
                .join(&name)
                .join("k/p_0000000000000000.sock")
                .as_os_str()
                .len()
                > MAX_SOCK_PATH
            {
                base = PathBuf::from("/tmp");
            }
            let root = base.join(name);
            must(fs::create_dir_all(&root), "create scratch root");
            let dirs = Dirs::new(root.join("s"), root.join("k"));
            Self { root, dirs }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn token_file_is_private_and_validated() {
        let fx = Scratch::new();
        must(fx.dirs.ensure(), "dirs");
        let token = [7u8; TOKEN_LEN];
        must(write_token(&fx.dirs, "p_t", &token), "write_token");
        let path = fx.dirs.state_file("p_t", "token");
        let mode = must(fs::metadata(&path), "meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(must(read_token(&fx.dirs, "p_t"), "read_token"), token);

        must(
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)),
            "chmod",
        );
        assert!(
            read_token(&fx.dirs, "p_t").is_err(),
            "readable token refused"
        );
        assert!(
            parse_ready(
                r#"{"ok":true,"pid":3,"sock_path":"/elsewhere.sock"}"#,
                &fx.dirs.sock_path("p_t"),
            )
            .is_err()
        );
        assert!(!valid_pane_id("../etc"));
        assert!(!valid_pane_id(".hidden"));
        assert!(valid_pane_id("p_0a1b"));
    }

    #[test]
    fn resolve_dirs_isolates_scoped_homes_within_sock_path_limit() {
        let cfg = DirsConfig {
            home_env: Some("TEST_APP_HOME"),
            default_state_subdir: "app/panes",
            scoped_state_subdir: "panes",
            sock_prefix: "tp",
            sample_pane_id: "p_0000000000000000",
        };
        let env_for = |home: Option<&str>, xdg_run: Option<&str>, xdg_state: Option<&str>| {
            let home = home.map(PathBuf::from);
            let xdg_run = xdg_run.map(PathBuf::from);
            let xdg_state = xdg_state.map(PathBuf::from);
            move |key: &str| match key {
                "TEST_APP_HOME" => home.clone().filter(|p| !p.as_os_str().is_empty()),
                "XDG_RUNTIME_DIR" => xdg_run.clone().filter(|p| !p.as_os_str().is_empty()),
                "XDG_STATE_HOME" => xdg_state.clone().filter(|p| !p.as_os_str().is_empty()),
                "HOME" => Some(PathBuf::from("/tmp/test-home")),
                _ => None,
            }
        };

        let unset = Dirs::resolve_from(&cfg, env_for(None, Some("/run/user/1000"), None), 1000);
        assert_eq!(
            unset.state_dir,
            PathBuf::from("/tmp/test-home/.local/state/app/panes")
        );
        assert_eq!(unset.sock_dir, PathBuf::from("/run/user/1000/tp"));

        let empty = Dirs::resolve_from(&cfg, env_for(Some(""), None, Some("/var/state")), 1000);
        assert_eq!(empty.state_dir, PathBuf::from("/var/state/app/panes"));
        assert_eq!(empty.sock_dir, PathBuf::from("/tmp/tp-1000"));

        let a = Dirs::resolve_from(
            &cfg,
            env_for(
                Some("/nonexistent-test/home-a"),
                Some("/run/user/1000"),
                None,
            ),
            1000,
        );
        let b = Dirs::resolve_from(
            &cfg,
            env_for(
                Some("/nonexistent-test/home-b"),
                Some("/run/user/1000"),
                None,
            ),
            1000,
        );
        assert_ne!(a.state_dir, b.state_dir);
        assert_ne!(a.sock_dir, b.sock_dir);
        assert_ne!(a.sock_dir, unset.sock_dir);

        let a_dup = Dirs::resolve_from(
            &cfg,
            env_for(
                Some("/nonexistent-test/./home-a/"),
                Some("/run/user/1000"),
                None,
            ),
            1000,
        );
        assert_eq!(a, a_dup);

        let long_run = "/var/folders/xx/very-long-runtime-directory/T";
        let fallback = Dirs::resolve_from(
            &cfg,
            env_for(Some("/nonexistent-test/home-a"), Some(long_run), None),
            u32::MAX,
        );
        assert!(
            fallback
                .sock_dir
                .to_string_lossy()
                .starts_with(&format!("/tmp/tp-{}-", u32::MAX)),
            "fallback sock_dir must start with /tmp/tp-<uid>-"
        );
        for dirs in [&a, &b, &fallback] {
            let sock = dirs.sock_path("p_0123456789abcdef");
            let len = sock.as_os_str().as_encoded_bytes().len();
            assert!(
                len <= MAX_SOCK_PATH,
                "sock_path exceeds MAX_SOCK_PATH: {len}"
            );
        }
    }

    #[test]
    fn resolve_dirs_follows_symlink_parent_without_lexical_collapse() {
        let fx = Scratch::new();
        let dir_a = fx.root.join("a");
        let dir_b_child = fx.root.join("b/child");
        must(fs::create_dir_all(&dir_a), "dir_a");
        must(fs::create_dir_all(&dir_b_child), "dir_b_child");
        let link = dir_a.join("link");
        must(std::os::unix::fs::symlink(&dir_b_child, &link), "symlink");

        let cfg = DirsConfig {
            home_env: Some("TEST_APP_HOME"),
            ..DirsConfig::default()
        };
        let env_home = |p: PathBuf| {
            move |key: &str| match key {
                "TEST_APP_HOME" => Some(p.clone()),
                "XDG_RUNTIME_DIR" => Some(PathBuf::from("/run/user/1000")),
                _ => None,
            }
        };
        let via_link_parent = Dirs::resolve_from(&cfg, env_home(link.join("..")), 1000);
        let direct_a = Dirs::resolve_from(&cfg, env_home(dir_a), 1000);
        let direct_b = Dirs::resolve_from(&cfg, env_home(fx.root.join("b")), 1000);
        assert_eq!(via_link_parent, direct_b);
        assert_ne!(via_link_parent.state_dir, direct_a.state_dir);
        assert_ne!(via_link_parent.sock_dir, direct_a.sock_dir);

        let via_link_new = Dirs::resolve_from(&cfg, env_home(link.join("../new-home")), 1000);
        let direct_b_new = Dirs::resolve_from(&cfg, env_home(fx.root.join("b/new-home")), 1000);
        assert_eq!(via_link_new, direct_b_new);
    }

    #[test]
    fn validate_sandboxed_cwd_refuses_symlinks_and_parent_dir() {
        let fx = Scratch::new();
        let ws = fx.root.join("ws");
        let outside = fx.root.join("outside/sub");
        must(fs::create_dir_all(&ws), "ws");
        must(fs::create_dir_all(&outside), "outside");
        let link = ws.join("escape");
        must(
            std::os::unix::fs::symlink(fx.root.join("outside"), &link),
            "symlink",
        );

        assert!(validate_sandboxed_cwd(&ws).is_ok());
        assert_eq!(
            validate_sandboxed_cwd(&link).map_err(|e| e.kind()),
            Err(io::ErrorKind::PermissionDenied)
        );
        assert_eq!(
            validate_sandboxed_cwd(&link.join("sub")).map_err(|e| e.kind()),
            Err(io::ErrorKind::PermissionDenied)
        );
        assert_eq!(
            validate_sandboxed_cwd(&ws.join("../outside")).map_err(|e| e.kind()),
            Err(io::ErrorKind::PermissionDenied)
        );
    }

    #[test]
    fn child_env_round_trips_and_rejects_bad_entries() {
        fn take(rest: &mut &[u8]) -> String {
            let n = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            let s = match std::str::from_utf8(&rest[4..4 + n]) {
                Ok(v) => v.to_owned(),
                Err(e) => panic!("utf8: {e}"),
            };
            *rest = &rest[4 + n..];
            s
        }
        let env = vec![
            ("LD_PRELOAD".to_owned(), "/x.so".to_owned()),
            ("TERM".to_owned(), String::new()),
        ];
        let wire = must(encode_child_env(&env), "encode");
        assert_eq!(&wire[..4], &2u32.to_be_bytes());
        let (mut rest, mut back) = (&wire[4..], Vec::new());
        while !rest.is_empty() {
            back.push((take(&mut rest), take(&mut rest)));
        }
        assert_eq!(back, env);
        assert!(must(encode_child_env(&[]), "empty").is_empty());
        for (k, v) in [("A=B", "v"), ("", "v"), ("A\0", "v"), ("A", "v\0")] {
            assert!(encode_child_env(&[(k.to_owned(), v.to_owned())]).is_err());
        }
        let many: Vec<_> = (0..=MAX_CHILD_ENV)
            .map(|i| (format!("K{i}"), String::new()))
            .collect();
        assert!(encode_child_env(&many).is_err());
        assert!(encode_child_env(&many[..MAX_CHILD_ENV]).is_ok());
        assert!(encode_child_env(&[("BIG".to_owned(), "v".repeat(MAX_CHILD_ENV_BYTES))]).is_err());
    }

    #[test]
    fn discover_returns_live_holders_and_cleans_dead_ones() {
        let fx = Scratch::new();
        must(fx.dirs.ensure(), "dirs");

        let live_id = "p_live";
        let live_tok = [0xAAu8; TOKEN_LEN];
        let live_sock = fx.dirs.sock_path(live_id);
        let live_lock = must(
            crate::manifest::acquire_lock(&fx.dirs.state_dir, live_id),
            "acquire live lock",
        );
        must(
            write_token(&fx.dirs, live_id, &live_tok),
            "write live token",
        );
        let live_manifest = Manifest {
            pane_id: live_id.to_owned(),
            pid: 111,
            sock_path: live_sock.to_string_lossy().into_owned(),
            cols: 80,
            rows: 24,
            created_at_ms: 1,
            owner_kind: OwnerKind::Agent,
            owner_principal_id: "a1".to_owned(),
            share_mode: ShareMode::AgentShared,
            title: "live".to_owned(),
            cwd: "/tmp".to_owned(),
            exited: false,
            exit_code: 0,
        };
        must(
            live_manifest.write_atomic(&fx.dirs.state_dir),
            "write live manifest",
        );

        let dead_id = "p_dead";
        let dead_sock = fx.dirs.sock_path(dead_id);
        let dead_lock_path = fx.dirs.state_file(dead_id, "lock");
        must(
            write_token(&fx.dirs, dead_id, &[0xBBu8; TOKEN_LEN]),
            "dead tok",
        );
        let dead_listener = must(
            std::os::unix::net::UnixListener::bind(&dead_sock),
            "dead sock",
        );
        drop(dead_listener);
        must(fs::write(&dead_lock_path, b""), "dead lock");
        let dead_lock_ino = must(fs::symlink_metadata(&dead_lock_path), "dead lock meta").ino();
        let dead_manifest = Manifest {
            pane_id: dead_id.to_owned(),
            sock_path: dead_sock.to_string_lossy().into_owned(),
            ..live_manifest.clone()
        };
        must(
            dead_manifest.write_atomic(&fx.dirs.state_dir),
            "write dead manifest",
        );

        assert_eq!(lock_held(&fx.dirs, live_id).ok(), Some(true));
        assert_eq!(lock_held(&fx.dirs, dead_id).ok(), Some(false));

        let found = discover(&fx.dirs);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].manifest, live_manifest);
        assert_eq!(found[0].token, live_tok);
        assert_eq!(found[0].sock_path, live_sock);

        // Live files remain intact; dead state/socket were cleaned up while keeping the lock inode.
        assert!(fx.dirs.state_file(live_id, "json").exists());
        assert!(fx.dirs.state_file(live_id, "token").exists());
        assert!(!fx.dirs.state_file(dead_id, "json").exists());
        assert!(!fx.dirs.state_file(dead_id, "token").exists());
        assert!(!dead_sock.exists());
        assert_eq!(
            must(fs::symlink_metadata(&dead_lock_path), "lock kept").ino(),
            dead_lock_ino,
            "lock inode must remain intact for race-free synchronization"
        );

        let live_lock_ino = must(
            fs::symlink_metadata(fx.dirs.state_file(live_id, "lock")),
            "live lock meta",
        )
        .ino();
        remove_dead_files(&fx.dirs, live_id, Some(&live_sock));
        assert!(
            fx.dirs.state_file(live_id, "json").exists(),
            "held lock prevents removal"
        );
        drop(live_lock);
        // Sibling unit tests calling fork/exec in parallel may briefly inherit the O_CLOEXEC fd
        // before exec closes it, keeping flock active for a few milliseconds.
        let deadline = Instant::now() + Duration::from_secs(2);
        while lock_held(&fx.dirs, live_id).ok() != Some(false) {
            assert!(
                Instant::now() < deadline,
                "lock stayed held after dropping live_lock"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        remove_dead_files(&fx.dirs, live_id, Some(&live_sock));
        assert!(!fx.dirs.state_file(live_id, "json").exists());
        assert_eq!(
            must(
                fs::symlink_metadata(fx.dirs.state_file(live_id, "lock")),
                "live lock kept",
            )
            .ino(),
            live_lock_ino,
            "lock inode must remain intact after cleanup"
        );
    }

    #[test]
    fn remove_dead_files_never_unlinks_foreign_socket_or_regular_file() {
        let fx = Scratch::new();
        must(fx.dirs.ensure(), "dirs");

        // (a) Dead pane manifest points at another live pane's Unix socket.
        let live_id = "p_victim";
        let live_sock = fx.dirs.sock_path(live_id);
        let _live_listener = must(
            std::os::unix::net::UnixListener::bind(&live_sock),
            "bind live sock",
        );
        let _live_lock = must(
            crate::manifest::acquire_lock(&fx.dirs.state_dir, live_id),
            "acquire live lock",
        );

        let dead_foreign_id = "p_dead_foreign";
        must(
            write_token(&fx.dirs, dead_foreign_id, &[0x11u8; TOKEN_LEN]),
            "write token",
        );
        let foreign_manifest = Manifest {
            pane_id: dead_foreign_id.to_owned(),
            sock_path: live_sock.to_string_lossy().into_owned(),
            ..Manifest::default()
        };
        must(
            foreign_manifest.write_atomic(&fx.dirs.state_dir),
            "write foreign manifest",
        );

        // (b) Dead pane points at a regular file sitting at its socket path and in runtime dir.
        let dead_reg_id = "p_dead_reg";
        let dead_reg_sock = fx.dirs.sock_path(dead_reg_id);
        must(fs::write(&dead_reg_sock, b"keep-me"), "write regular file");
        let reg_manifest = Manifest {
            pane_id: dead_reg_id.to_owned(),
            sock_path: dead_reg_sock.to_string_lossy().into_owned(),
            ..Manifest::default()
        };
        must(
            reg_manifest.write_atomic(&fx.dirs.state_dir),
            "write reg manifest",
        );

        let _ = discover(&fx.dirs);
        remove_dead_files(&fx.dirs, dead_foreign_id, Some(&live_sock));
        remove_dead_files(&fx.dirs, dead_reg_id, Some(&dead_reg_sock));

        assert!(live_sock.exists(), "foreign live socket must survive");
        assert!(dead_reg_sock.exists(), "regular file must survive");
        assert_eq!(must(fs::read(&dead_reg_sock), "read regular"), b"keep-me");
        assert!(!fx.dirs.state_file(dead_foreign_id, "json").exists());
        assert!(!fx.dirs.state_file(dead_reg_id, "json").exists());
        assert!(fx.dirs.state_file(dead_foreign_id, "lock").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spawn_holder_with_timeout_bounds_stalled_token_pipe_write() {
        let fx = Scratch::new();
        must(fx.dirs.ensure(), "dirs");
        let script = fx.root.join("stalled-holder");
        must(fs::write(&script, "#!/bin/sh\nsleep 30\n"), "write script");
        must(
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)),
            "chmod",
        );
        // 32-byte token + 65,536-byte encoded env block exceeds Linux's 64 KiB pipe buffer.
        let val_len = MAX_CHILD_ENV_BYTES - 4 - 4 - 1 - 4;
        let spec = SpawnSpec {
            pane_id: "p_stall".into(),
            cols: 80,
            rows: 24,
            owner_kind: OwnerKind::Agent,
            owner_principal_id: "agent-1".into(),
            share_mode: ShareMode::UserOnly,
            env: vec![("K".into(), "x".repeat(val_len))],
            ..SpawnSpec::default()
        };
        assert!(must(encode_child_env(&spec.env), "encode env").len() == MAX_CHILD_ENV_BYTES);
        let token = [0x5Au8; TOKEN_LEN];
        let start = Instant::now();
        let err = match spawn_holder_with_timeout(
            &script,
            &fx.dirs,
            &spec,
            &token,
            Duration::from_millis(200),
        ) {
            Ok(_) => panic!("stalled token pipe write must time out"),
            Err(e) => e,
        };
        let elapsed = start.elapsed();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "err={err}");
        assert!(
            elapsed < Duration::from_secs(3),
            "timed out too slowly: {elapsed:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spawned_holder_receives_token_and_env_only_on_token_fd() {
        let fx = Scratch::new();
        must(fx.dirs.ensure(), "dirs");
        let out = fx.root.join("out");
        must(fs::create_dir(&out), "out");
        let script = fx.root.join("fake-holder");
        let body = [
            &format!("#!/bin/sh\nOUT='{}'\n", out.display()),
            "printf '%s\\n' \"$@\" > \"$OUT/args\"\nenv > \"$OUT/env\"\n",
            "while [ $# -gt 0 ]; do case \"$1\" in --token-fd) t=$2;; --ready-fd) r=$2;; --pane-id) id=$2;; --sock-dir) s=$2;; esac; shift; done\n",
            "cat /proc/self/fd/$t > \"$OUT/token\"\n",
            "printf '{\"ok\":true,\"pid\":%s,\"sock_path\":\"%s\"}\\n' $$ \"$s/$id.sock\" > /proc/self/fd/$r\n",
        ]
        .concat();
        must(fs::write(&script, body), "write script");
        must(
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)),
            "chmod",
        );
        let spec = SpawnSpec {
            pane_id: "p_fd".into(),
            cols: 80,
            rows: 24,
            owner_kind: OwnerKind::Agent,
            owner_principal_id: "agent-1".into(),
            share_mode: ShareMode::AgentSandboxed,
            sandboxed: true,
            no_os_sandbox: true,
            command: vec!["bash".into(), "-l".into()],
            env: vec![("LD_PRELOAD".into(), "/nonexistent/ENV-SENTINEL.so".into())],
            ..SpawnSpec::default()
        };
        let token: [u8; TOKEN_LEN] = *b"0123456789abcdefTOKEN-SENTINEL!!";
        let ready = must(
            spawn_holder(&script, &fx.dirs, &spec, &token),
            "spawn_holder",
        );
        assert_eq!(ready.sock_path, fx.dirs.sock_path("p_fd"));
        let expected_pipe = [&token[..], &must(encode_child_env(&spec.env), "env")].concat();
        assert_eq!(must(fs::read(out.join("token")), "token"), expected_pipe);
        let args = must(fs::read_to_string(out.join("args")), "args");
        let env = must(fs::read_to_string(out.join("env")), "env");
        assert!(
            !args.contains("SENTINEL") && !env.contains("SENTINEL") && !env.contains("LD_PRELOAD"),
            "secrets must never appear in argv or holder env"
        );
        let lines: Vec<&str> = args.lines().collect();
        for flag in [
            "--token-fd",
            "--ready-fd",
            "--sandboxed",
            "--no-os-sandbox",
            "--owner-kind",
            "agent",
            "--share-mode",
            "agent_sandboxed",
        ] {
            assert!(lines.contains(&flag), "{flag} missing from {lines:?}");
        }
        assert_eq!(lines[lines.len() - 3..], ["--", "bash", "-l"]);
    }
}
