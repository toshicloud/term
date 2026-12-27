//! `<pane_id>.json` manifest, ready-line JSON codec, lock file, and private directories.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::args::{OwnerKind, ShareMode};

/// Maximum JSON manifest size accepted by [`Manifest::from_json`].
const MAX_MANIFEST_BYTES: usize = 256 * 1024;
/// Maximum JSON nesting depth accepted when skipping unknown fields.
const MAX_JSON_DEPTH: usize = 16;

/// Pane metadata written atomically by the holder to `<state_dir>/<pane_id>.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    /// Safe pane identifier matching the manifest file stem.
    pub pane_id: String,
    /// Holder child process ID.
    pub pid: i32,
    /// Unix domain socket path bound by the holder.
    pub sock_path: String,
    /// Terminal column count.
    pub cols: u16,
    /// Terminal row count.
    pub rows: u16,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: u64,
    /// Owner kind (`human` or `agent`).
    pub owner_kind: OwnerKind,
    /// Owner principal identifier.
    pub owner_principal_id: String,
    /// Sharing mode.
    pub share_mode: ShareMode,
    /// Display title.
    pub title: String,
    /// Initial working directory.
    pub cwd: String,
    /// Whether the child process has exited.
    pub exited: bool,
    /// Child exit code once [`Self::exited`] is `true`.
    pub exit_code: i32,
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
    /// Serializes the manifest as one JSON object with the canonical field order.
    pub fn to_json(&self) -> String {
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

    /// Parses a manifest JSON object without external dependencies.
    ///
    /// Unknown fields are ignored for forward compatibility, unknown `share_mode` values fail
    /// closed to [`ShareMode::UserOnly`], and invalid types, invalid `owner_kind` values,
    /// oversize payloads, or trailing bytes return [`io::ErrorKind::InvalidData`].
    pub fn from_json(text: &str) -> io::Result<Self> {
        if text.len() > MAX_MANIFEST_BYTES {
            return Err(invalid_json("manifest too large"));
        }
        let mut p = JsonParser::new(text);
        let mut m = Self::default();
        p.parse_object(|key, p| {
            match key {
                "pane_id" => m.pane_id = p.parse_string()?,
                "pid" => m.pid = p.parse_i32()?,
                "sock_path" => m.sock_path = p.parse_string()?,
                "cols" => m.cols = p.parse_u16()?,
                "rows" => m.rows = p.parse_u16()?,
                "created_at_ms" => m.created_at_ms = p.parse_u64()?,
                "owner_kind" => {
                    let s = p.parse_string()?;
                    m.owner_kind =
                        OwnerKind::parse(&s).ok_or_else(|| invalid_json("invalid owner_kind"))?;
                }
                "owner_principal_id" => m.owner_principal_id = p.parse_string()?,
                "share_mode" => {
                    let s = p.parse_string()?;
                    m.share_mode = ShareMode::from_str_lossy(&s);
                }
                "title" => m.title = p.parse_string()?,
                "cwd" => m.cwd = p.parse_string()?,
                "exited" => m.exited = p.parse_bool()?,
                "exit_code" => m.exit_code = p.parse_i32()?,
                _ => p.skip_value(0)?,
            }
            Ok(())
        })?;
        p.finish()?;
        Ok(m)
    }

    /// Writes `<dir>/<pane_id>.json` via `<pane_id>.json.tmp` + rename, mode `0600`.
    pub(crate) fn write_atomic(&self, dir: &Path) -> io::Result<()> {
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

/// Parses a holder ready line `{"ok":true,"pid":...,"sock_path":"..."}`.
pub(crate) fn parse_ready_json(line: &str) -> io::Result<(i64, String)> {
    let mut p = JsonParser::new(line);
    let mut ok: Option<bool> = None;
    let mut pid: Option<i64> = None;
    let mut sock_path: Option<String> = None;
    let mut error: Option<String> = None;
    p.parse_object(|key, p| {
        match key {
            "ok" => ok = Some(p.parse_bool()?),
            "pid" => pid = Some(p.parse_i64()?),
            "sock_path" => sock_path = Some(p.parse_string()?),
            "error" => error = Some(p.parse_string()?),
            _ => p.skip_value(0)?,
        }
        Ok(())
    })?;
    p.finish()?;
    if ok != Some(true) {
        return Err(match error {
            Some(msg) if !msg.is_empty() => io::Error::new(io::ErrorKind::InvalidData, msg),
            _ => invalid_json("not ok"),
        });
    }
    let pid = pid.ok_or_else(|| invalid_json("no pid"))?;
    let sock_path = sock_path.ok_or_else(|| invalid_json("no sock_path"))?;
    Ok((pid, sock_path))
}

fn invalid_json(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

/// Minimal RFC 8259 JSON parser scoped to manifests and holder ready lines.
struct JsonParser<'a> {
    s: &'a str,
    b: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            s,
            b: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while let Some(&ch) = self.b.get(self.pos) {
            if matches!(ch, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    fn expect_byte(&mut self, want: u8) -> io::Result<()> {
        match self.peek() {
            Some(got) if got == want => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(invalid_json("unexpected token")),
        }
    }

    fn finish(&mut self) -> io::Result<()> {
        self.skip_ws();
        if self.pos == self.b.len() {
            Ok(())
        } else {
            Err(invalid_json("trailing JSON data"))
        }
    }

    fn parse_object(
        &mut self,
        mut on_field: impl FnMut(&str, &mut Self) -> io::Result<()>,
    ) -> io::Result<()> {
        self.skip_ws();
        self.expect_byte(b'{')?;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect_byte(b':')?;
            self.skip_ws();
            on_field(&key, self)?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => return Err(invalid_json("expected ',' or '}'")),
            }
        }
    }

    fn parse_string(&mut self) -> io::Result<String> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(&ch) = self.b.get(self.pos) {
            match ch {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = self
                        .b
                        .get(self.pos)
                        .copied()
                        .ok_or_else(|| invalid_json("unterminated escape"))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            let ch = if (0xD800..=0xDBFF).contains(&code) {
                                if self.b.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err(invalid_json("missing low surrogate"));
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(invalid_json("invalid low surrogate"));
                                }
                                let scalar = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                char::from_u32(scalar)
                                    .ok_or_else(|| invalid_json("invalid unicode scalar"))?
                            } else {
                                char::from_u32(u32::from(code))
                                    .ok_or_else(|| invalid_json("invalid unicode scalar"))?
                            };
                            out.push(ch);
                        }
                        _ => return Err(invalid_json("invalid string escape")),
                    }
                }
                0x00..=0x1F => return Err(invalid_json("unescaped control char in string")),
                _ => {
                    let tail = &self.s[self.pos..];
                    let Some(c) = tail.chars().next() else {
                        return Err(invalid_json("unterminated string"));
                    };
                    out.push(c);
                    self.pos += c.len_utf8();
                }
            }
        }
        Err(invalid_json("unterminated string"))
    }

    fn parse_hex4(&mut self) -> io::Result<u16> {
        let slice = self
            .b
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| invalid_json("truncated \\u escape"))?;
        if !slice.iter().all(u8::is_ascii_hexdigit) {
            return Err(invalid_json("invalid \\u hex digits"));
        }
        let text =
            std::str::from_utf8(slice).map_err(|_| invalid_json("invalid \\u escape bytes"))?;
        self.pos += 4;
        u16::from_str_radix(text, 16).map_err(|_| invalid_json("invalid \\u hex digits"))
    }

    fn parse_bool(&mut self) -> io::Result<bool> {
        if self.b[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.b[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(invalid_json("expected boolean"))
        }
    }

    fn consume_int_digits(&mut self, missing_msg: &'static str) -> io::Result<()> {
        if self.peek() == Some(b'0') {
            self.pos += 1;
            if matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(invalid_json("leading zero in number"));
            }
            return Ok(());
        }
        let digits_start = self.pos;
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err(invalid_json(missing_msg));
        }
        Ok(())
    }

    fn parse_int_token(&mut self) -> io::Result<&'a str> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        self.consume_int_digits("expected integer")?;
        let token = &self.s[start..self.pos];
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(invalid_json("expected integer, got float"));
        }
        Ok(token)
    }

    fn parse_i32(&mut self) -> io::Result<i32> {
        self.parse_int_token()?
            .parse::<i32>()
            .map_err(|_| invalid_json("i32 out of range"))
    }

    fn parse_i64(&mut self) -> io::Result<i64> {
        self.parse_int_token()?
            .parse::<i64>()
            .map_err(|_| invalid_json("i64 out of range"))
    }

    fn parse_u16(&mut self) -> io::Result<u16> {
        self.parse_int_token()?
            .parse::<u16>()
            .map_err(|_| invalid_json("u16 out of range"))
    }

    fn parse_u64(&mut self) -> io::Result<u64> {
        self.parse_int_token()?
            .parse::<u64>()
            .map_err(|_| invalid_json("u64 out of range"))
    }

    fn skip_value(&mut self, depth: usize) -> io::Result<()> {
        if depth > MAX_JSON_DEPTH {
            return Err(invalid_json("JSON nesting too deep"));
        }
        self.skip_ws();
        match self.peek() {
            Some(b'"') => {
                let _ = self.parse_string()?;
                Ok(())
            }
            Some(b'{') => self.parse_object(|_, p| p.skip_value(depth + 1)),
            Some(b'[') => {
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err(invalid_json("expected ',' or ']'")),
                    }
                }
            }
            Some(b't') => {
                let _ = self.parse_bool()?;
                Ok(())
            }
            Some(b'f') => {
                let _ = self.parse_bool()?;
                Ok(())
            }
            Some(b'n') => {
                if self.b[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Ok(())
                } else {
                    Err(invalid_json("invalid literal"))
                }
            }
            Some(b'-' | b'0'..=b'9') => self.skip_number(),
            _ => Err(invalid_json("invalid JSON value")),
        }
    }

    fn skip_number(&mut self) -> io::Result<()> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        self.consume_int_digits("invalid number")?;
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let f = self.pos;
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
            if self.pos == f {
                return Err(invalid_json("invalid fraction"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let e = self.pos;
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
            if self.pos == e {
                return Err(invalid_json("invalid exponent"));
            }
        }
        Ok(())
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
        let e = io::Error::last_os_error();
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
    fn json_has_exact_fields_escapes_and_round_trips() {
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
        let encoded = m.to_json();
        assert_eq!(
            encoded,
            "{\"pane_id\":\"p1\",\"pid\":42,\"sock_path\":\"/tmp/ta-1/p1.sock\",\"cols\":80,\
             \"rows\":24,\"created_at_ms\":7,\"owner_kind\":\"agent\",\"owner_principal_id\":\
             \"a\\\"b\",\"share_mode\":\"agent_sandboxed\",\"title\":\"t\\u0001\",\"cwd\":\"/h\",\
             \"exited\":true,\"exit_code\":130}\n"
        );
        let decoded = match Manifest::from_json(&encoded) {
            Ok(v) => v,
            Err(e) => panic!("Manifest::from_json failed: {e}"),
        };
        assert_eq!(decoded, m);
    }

    #[test]
    fn manifest_from_json_handles_surrogates_unknown_fields_and_errors() {
        let raw = r#"{"pane_id":"p2","title":"ok \uD83D\uDE00","share_mode":"future_mode","extra":{"a":[1,2.5e-1,true,false,null]}}"#;
        let m = match Manifest::from_json(raw) {
            Ok(v) => v,
            Err(e) => panic!("parse failed: {e}"),
        };
        assert_eq!(m.pane_id, "p2");
        assert_eq!(m.title, "ok \u{1F600}");
        assert_eq!(m.share_mode, ShareMode::UserOnly);
        assert_eq!(m.owner_kind, OwnerKind::Human);

        assert!(Manifest::from_json(r#"{"owner_kind":"root"}"#).is_err());
        assert!(Manifest::from_json(r#"{"cols":80} trailing"#).is_err());
        assert!(Manifest::from_json(r#"{"cols":80.5}"#).is_err());
        assert!(Manifest::from_json(r#"{"cols":01}"#).is_err());
        assert!(Manifest::from_json(r#"{"exit_code":-01}"#).is_err());
        assert!(Manifest::from_json(r#"{"extra":01}"#).is_err());
        assert!(Manifest::from_json(r#"{"extra":00.5}"#).is_err());
        assert!(Manifest::from_json(r#"{"title":"\u+041"}"#).is_err());
        assert!(Manifest::from_json(r#"{"title":"\u-041"}"#).is_err());
        assert!(Manifest::from_json(r#"{"title":"\uD83D"}"#).is_err());

        // Valid zero/negative-zero/leading-zero-fraction numbers remain accepted.
        let zeros = match Manifest::from_json(r#"{"exit_code":0,"extra":[0,-0,0.5,0e1]}"#) {
            Ok(v) => v,
            Err(e) => panic!("valid zero forms failed: {e}"),
        };
        assert_eq!(zeros.exit_code, 0);

        // Escaped u16::MAX-byte title exceeding 64 KiB round-trips within MAX_MANIFEST_BYTES.
        let escaped_title = "\"".repeat(usize::from(u16::MAX));
        let big = Manifest {
            pane_id: "p_big".into(),
            title: escaped_title,
            ..Manifest::default()
        };
        let big_json = big.to_json();
        assert!(big_json.len() > 64 * 1024);
        assert!(big_json.len() <= MAX_MANIFEST_BYTES);
        let parsed = match Manifest::from_json(&big_json) {
            Ok(v) => v,
            Err(e) => panic!("large escaped manifest failed: {e}"),
        };
        assert_eq!(parsed, big);
    }

    #[test]
    fn ready_json_parses_ok_and_rejects_errors() {
        let ok = match parse_ready_json(r#"{"ok":true,"pid":123,"sock_path":"/tmp/x.sock"}"#) {
            Ok(v) => v,
            Err(e) => panic!("ready parse failed: {e}"),
        };
        assert_eq!(ok, (123, "/tmp/x.sock".to_owned()));
        assert!(parse_ready_json(r#"{"ok":false,"error":"boom"}"#).is_err());
        assert!(parse_ready_json(r#"{"ok":true,"pid":123}"#).is_err());
        assert!(parse_ready_json(r#"{"ok":true,"sock_path":"/tmp/x.sock"}"#).is_err());
    }
}
