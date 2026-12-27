//! Command-line parsing for the holder.

use std::ffi::OsString;
use std::path::PathBuf;

/// Who owns the pane: a human user or an agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OwnerKind {
    /// A human principal.
    #[default]
    Human,
    /// An agent principal.
    Agent,
}

impl OwnerKind {
    /// Returns the manifest string token for this owner kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Agent => "agent",
        }
    }

    /// Parses a manifest string token (`"human"` or `"agent"`).
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "human" => Some(Self::Human),
            "agent" => Some(Self::Agent),
            _ => None,
        }
    }
}

/// How the pane is shared with agents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShareMode {
    /// Only the owning user.
    #[default]
    UserOnly,
    /// Others may read.
    ReadOnly,
    /// Agents may read and write under a lease.
    AgentShared,
    /// Agent-owned sandboxed pane.
    AgentSandboxed,
}

impl ShareMode {
    /// Returns the manifest string token for this share mode.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserOnly => "user_only",
            Self::ReadOnly => "read_only",
            Self::AgentShared => "agent_shared",
            Self::AgentSandboxed => "agent_sandboxed",
        }
    }

    /// Parses a manifest string token (`"user_only"`, `"read_only"`, `"agent_shared"`, or
    /// `"agent_sandboxed"`).
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "user_only" => Some(Self::UserOnly),
            "read_only" => Some(Self::ReadOnly),
            "agent_shared" => Some(Self::AgentShared),
            "agent_sandboxed" => Some(Self::AgentSandboxed),
            _ => None,
        }
    }

    /// Parses a manifest string token, failing closed to [`Self::UserOnly`] for unknown values.
    pub fn from_str_lossy(s: &str) -> Self {
        Self::parse(s).unwrap_or(Self::UserOnly)
    }

    /// Encodes the share mode as its `UpdateMetadata` wire byte (`1..=4`).
    pub fn to_wire(self) -> u8 {
        match self {
            Self::UserOnly => 1,
            Self::ReadOnly => 2,
            Self::AgentShared => 3,
            Self::AgentSandboxed => 4,
        }
    }

    /// Decodes the `UpdateMetadata` wire byte (`1..=4`).
    pub fn from_wire(b: u8) -> Option<Self> {
        match b {
            1 => Some(Self::UserOnly),
            2 => Some(Self::ReadOnly),
            3 => Some(Self::AgentShared),
            4 => Some(Self::AgentSandboxed),
            _ => None,
        }
    }
}

/// Parsed holder arguments.
#[derive(Debug)]
pub(crate) struct Args {
    pub(crate) pane_id: String,
    pub(crate) state_dir: PathBuf,
    pub(crate) sock_dir: PathBuf,
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) title: Option<String>,
    pub(crate) owner_kind: OwnerKind,
    pub(crate) owner_principal_id: String,
    pub(crate) share_mode: ShareMode,
    pub(crate) token_fd: i32,
    pub(crate) ready_fd: Option<i32>,
    pub(crate) sandboxed: bool,
    /// Test-only opt-out from Linux `bwrap` OS sandbox wrapping (inspected by `pty::SpawnPlan`).
    #[allow(dead_code)]
    pub(crate) no_os_sandbox: bool,
    /// The child command; empty means `$SHELL` or `/bin/sh`.
    pub(crate) cmd: Vec<OsString>,
}

/// Returns `true` if `id` is a safe pane identifier for file names: `[A-Za-z0-9._-]`,
/// 1..=64 bytes, not starting with `.`.
pub fn valid_pane_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn utf8(flag: &str, v: OsString) -> Result<String, String> {
    v.into_string()
        .map_err(|_| format!("{flag}: value is not valid UTF-8"))
}

fn num<T: std::str::FromStr>(flag: &str, v: &str) -> Result<T, String> {
    v.parse::<T>()
        .map_err(|_| format!("{flag}: invalid number {v:?}"))
}

fn dims(flag: &str, v: &str) -> Result<u16, String> {
    let n: u16 = num(flag, v)?;
    if n == 0 {
        return Err(format!("{flag}: must be > 0"));
    }
    Ok(n)
}

/// A parsed command line.
pub(crate) enum Invocation {
    /// Run the holder with these arguments.
    Run(Args),
    /// Print the version and exit successfully.
    Version,
}

impl Invocation {
    /// Parses the arguments after the program name.
    ///
    /// `--version` or `-V` anywhere before `--` asks for the version line instead of a run.
    pub(crate) fn parse<I: IntoIterator<Item = OsString>>(argv: I) -> Result<Self, String> {
        let mut it = argv.into_iter();
        let mut pane_id = None;
        let mut state_dir = None;
        let mut sock_dir = None;
        let mut cols = None;
        let mut rows = None;
        let mut cwd = None;
        let mut title = None;
        let mut owner_kind = None;
        let mut owner_principal_id = None;
        let mut share_mode = None;
        let mut token_fd = None;
        let mut ready_fd = None;
        let mut sandboxed = false;
        let mut no_os_sandbox = false;
        let mut cmd = Vec::new();
        while let Some(arg) = it.next() {
            let flag = arg.as_encoded_bytes();
            if flag == b"--" {
                cmd.extend(it.by_ref());
                break;
            }
            if flag == b"--version" || flag == b"-V" {
                return Ok(Self::Version);
            }
            if flag == b"--sandboxed" {
                sandboxed = true;
                continue;
            }
            if flag == b"--no-os-sandbox" {
                no_os_sandbox = true;
                continue;
            }
            let flag = utf8("argument", arg)?;
            let Some(value) = it.next() else {
                return Err(format!("{flag}: missing value"));
            };
            match flag.as_str() {
                "--state-dir" => state_dir = Some(PathBuf::from(value)),
                "--sock-dir" => sock_dir = Some(PathBuf::from(value)),
                "--cwd" => cwd = Some(PathBuf::from(value)),
                _ => {
                    let v = utf8(&flag, value)?;
                    match flag.as_str() {
                        "--pane-id" => pane_id = Some(v),
                        "--cols" => cols = Some(dims(&flag, &v)?),
                        "--rows" => rows = Some(dims(&flag, &v)?),
                        "--title" => title = Some(v),
                        "--owner-kind" => {
                            owner_kind = Some(
                                OwnerKind::parse(&v)
                                    .ok_or_else(|| format!("{flag}: invalid value {v:?}"))?,
                            );
                        }
                        "--owner-principal-id" => owner_principal_id = Some(v),
                        "--share-mode" => {
                            share_mode = Some(
                                ShareMode::parse(&v)
                                    .ok_or_else(|| format!("{flag}: invalid value {v:?}"))?,
                            );
                        }
                        "--token-fd" => token_fd = Some(num::<i32>(&flag, &v)?),
                        "--ready-fd" => ready_fd = Some(num::<i32>(&flag, &v)?),
                        _ => return Err(format!("unknown argument {flag:?}")),
                    }
                }
            }
        }
        let pane_id = pane_id.ok_or("--pane-id is required")?;
        if !valid_pane_id(&pane_id) {
            return Err(format!("--pane-id: invalid pane id {pane_id:?}"));
        }
        let token_fd = token_fd.ok_or("--token-fd is required")?;
        if token_fd < 0 || ready_fd.is_some_and(|fd| fd < 0 || fd == token_fd) {
            return Err("--token-fd/--ready-fd: invalid descriptor".to_string());
        }
        Ok(Self::Run(Args {
            pane_id,
            state_dir: state_dir.ok_or("--state-dir is required")?,
            sock_dir: sock_dir.ok_or("--sock-dir is required")?,
            cols: cols.ok_or("--cols is required")?,
            rows: rows.ok_or("--rows is required")?,
            cwd,
            title,
            owner_kind: owner_kind.ok_or("--owner-kind is required")?,
            owner_principal_id: owner_principal_id.ok_or("--owner-principal-id is required")?,
            share_mode: share_mode.ok_or("--share-mode is required")?,
            token_fd,
            ready_fd,
            sandboxed,
            no_os_sandbox,
            cmd,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    const BASE: &[&str] = &[
        "--pane-id",
        "p1",
        "--state-dir",
        "/s",
        "--sock-dir",
        "/k",
        "--cols",
        "80",
        "--rows",
        "24",
        "--owner-kind",
        "human",
        "--owner-principal-id",
        "u1",
        "--share-mode",
        "user_only",
        "--token-fd",
        "3",
    ];

    fn parse_args(v: &[&str]) -> Args {
        match Invocation::parse(os(v)) {
            Ok(Invocation::Run(a)) => a,
            Ok(Invocation::Version) => panic!("unexpected --version"),
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn parses_full_command_line() {
        let mut v = BASE.to_vec();
        v.extend([
            "--sandboxed",
            "--no-os-sandbox",
            "--ready-fd",
            "4",
            "--",
            "sh",
            "-c",
            "--x",
        ]);
        let a = parse_args(&v);
        assert_eq!(a.pane_id, "p1");
        assert_eq!((a.cols, a.rows), (80, 24));
        assert!(a.sandboxed);
        assert!(a.no_os_sandbox);
        assert_eq!(a.ready_fd, Some(4));
        assert_eq!(a.cmd, os(&["sh", "-c", "--x"]));
    }

    #[test]
    fn rejects_bad_values() {
        let mut v = BASE.to_vec();
        v[1] = "../evil";
        assert!(Invocation::parse(os(&v)).is_err());
        let mut v = BASE.to_vec();
        v[15] = "everyone";
        assert!(Invocation::parse(os(&v)).is_err());
        assert!(Invocation::parse(os(&BASE[..16])).is_err());
    }

    #[test]
    fn version_flags_short_circuit_parsing() {
        for v in [&["--version"][..], &["-V"][..]] {
            assert!(matches!(Invocation::parse(os(v)), Ok(Invocation::Version)));
        }
        let mut v = vec!["--version"];
        v.extend_from_slice(BASE);
        assert!(matches!(Invocation::parse(os(&v)), Ok(Invocation::Version)));
        let mut v = BASE.to_vec();
        v.extend(["--", "--version"]);
        assert_eq!(parse_args(&v).cmd, os(&["--version"]));
    }
}
