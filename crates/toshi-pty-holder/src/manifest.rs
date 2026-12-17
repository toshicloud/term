//! `<pane_id>.json` manifest, lock file and private directories.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::args::{OwnerKind, ShareMode};

/// The pane metadata written atomically by the holder.
#[derive(Clone, Debug)]
pub(crate) struct Manifest {
    pub(crate) pane_id: String,
    pub(crate) pid: i32,
    pub(crate) sock_path: String,
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    pub(crate) created_at_ms: u64,
    pub(crate) owner_kind: OwnerKind,
    pub(crate) owner_principal_id: String,
    pub(crate) share_mode: ShareMode,
    pub(crate) title: String,
    pub(crate) cwd: String,
    pub(crate) exited: bool,
    pub(crate) exit_code: i32,
}

/// Appends `s` as a JSON string literal.
pub(crate) fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' || c == '\u{2028}' || c == '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

impl Manifest {
    /// Serializes the manifest as one JSON object with the SPEC field order.
    pub(crate) fn to_json(&self) -> String {
        let mut o = String::with_capacity(320);
        o.push_str("{\"pane_id\":");
        json_str(&mut o, &self.pane_id);
        o.push_str(&format!(",\"pid\":{},\"sock_path\":", self.pid));
        json_str(&mut o, &self.sock_path);
        o.push_str(&format!(
            ",\"cols\":{},\"rows\":{},\"created_at_ms\":{},\"owner_kind\":",
            self.cols, self.rows, self.created_at_ms
        ));
        json_str(&mut o, self.owner_kind.as_str());
        o.push_str(",\"owner_principal_id\":");
        json_str(&mut o, &self.owner_principal_id);
        o.push_str(",\"share_mode\":");
        json_str(&mut o, self.share_mode.as_str());
        o.push_str(",\"title\":");
        json_str(&mut o, &self.title);
        o.push_str(",\"cwd\":");
        json_str(&mut o, &self.cwd);
        o.push_str(&format!(
            ",\"exited\":{},\"exit_code\":{}}}\n",
            self.exited, self.exit_code
        ));
        o
    }

    /// Writes `<dir>/<pane_id>.json` via `<pane_id>.json.tmp` + rename, mode `0600`.
    pub(crate) fn write_atomic(&self, dir: &Path) -> std::io::Result<()> {
        let fin = dir.join(format!("{}.json", self.pane_id));
        let tmp = dir.join(format!("{}.json.tmp", self.pane_id));
        let _ = fs::remove_file(&tmp);
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
            .open(&tmp)?;
        let res = f
            .write_all(self.to_json().as_bytes())
            .and_then(|()| f.sync_all())
            .and_then(|()| fs::rename(&tmp, &fin));
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }
}

/// Creates `dir` (and parents) and forces it to an owner-only `0700` directory we own.
pub(crate) fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("create {}: {e}", dir.display()))?;
    let meta = fs::symlink_metadata(dir).map_err(|e| format!("stat {}: {e}", dir.display()))?;
    if !meta.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    if meta.uid() != euid {
        return Err(format!("{} is not owned by uid {euid}", dir.display()));
    }
    if meta.mode() & 0o777 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("chmod {}: {e}", dir.display()))?;
    }
    Ok(())
}

/// Opens `<dir>/<pane_id>.lock` (`0600`) and takes `flock(LOCK_EX | LOCK_NB)` on it.
///
/// The returned file must live as long as the holder: closing it drops the lock.
pub(crate) fn acquire_lock(dir: &Path, pane_id: &str) -> Result<File, String> {
    let path: PathBuf = dir.join(format!("{pane_id}.lock"));
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    // SAFETY: the descriptor is owned by `f` and valid for this call.
    let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let e = std::io::Error::last_os_error();
        return Err(format!(
            "lock {}: {e} (another holder owns this pane)",
            path.display()
        ));
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_has_exact_fields_and_escapes() {
        let m = Manifest {
            pane_id: "p1".into(),
            pid: 42,
            sock_path: "/tmp/ta-1/p1.sock".into(),
            cols: 80,
            rows: 24,
            created_at_ms: 7,
            owner_kind: OwnerKind::Agent,
            owner_principal_id: "a\"b".into(),
            share_mode: ShareMode::AgentSandboxed,
            title: "t\u{1}".into(),
            cwd: "/h".into(),
            exited: true,
            exit_code: 130,
        };
        assert_eq!(
            m.to_json(),
            "{\"pane_id\":\"p1\",\"pid\":42,\"sock_path\":\"/tmp/ta-1/p1.sock\",\"cols\":80,\
             \"rows\":24,\"created_at_ms\":7,\"owner_kind\":\"agent\",\"owner_principal_id\":\
             \"a\\\"b\",\"share_mode\":\"agent_sandboxed\",\"title\":\"t\\u0001\",\"cwd\":\"/h\",\
             \"exited\":true,\"exit_code\":130}\n"
        );
    }
}
