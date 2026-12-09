//! Terminal-generated effects and application color overrides (Rust API only).

use crate::{Palette, Rgb};

/// Colors overridden by the running application.
#[derive(Clone, Debug, Default)]
pub struct ColorOverrides {
    /// Overridden palette entries as (index, color) pairs.
    pub indexed: Vec<(u8, Rgb)>,
    /// Overridden default foreground.
    pub foreground: Option<Rgb>,
    /// Overridden default background.
    pub background: Option<Rgb>,
    /// Overridden cursor color.
    pub cursor: Option<Rgb>,
}

impl ColorOverrides {
    /// Returns `base` with these overrides applied.
    pub fn palette(&self, base: Palette) -> Palette {
        let mut palette = base;
        if let Some(c) = self.foreground {
            palette.fg = c;
        }
        if let Some(c) = self.background {
            palette.bg = c;
        }
        if let Some(c) = self.cursor {
            palette.cursor = c;
        }
        for &(index, color) in &self.indexed {
            if index < 16 {
                palette.ansi[index as usize] = color;
            }
        }
        palette
    }

    /// Color of a palette index, preferring an override over `base`.
    pub fn indexed(&self, base: &Palette, index: u8) -> Rgb {
        self.indexed
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, color)| *color)
            .unwrap_or_else(|| base.indexed(index))
    }

    /// Applies an indexed override to an ANSI-tagged color; other colors pass through.
    pub fn cell_color(&self, color: Rgb) -> Rgb {
        color
            .ansi_index()
            .and_then(|index| {
                self.indexed
                    .iter()
                    .find(|(i, _)| *i == index)
                    .map(|(_, color)| *color)
            })
            .unwrap_or(color)
    }
}

/// Which clipboard operations applications may perform.
#[derive(Clone, Copy, Debug)]
pub struct ClipboardPolicy {
    /// Applications may read the clipboard.
    pub read: bool,
    /// Applications may write the clipboard.
    pub write: bool,
}

impl Default for ClipboardPolicy {
    fn default() -> Self {
        Self {
            read: false,
            write: true,
        }
    }
}

/// Side effect requested by terminal output for the host to carry out.
#[derive(Clone, Debug)]
pub enum TerminalEffect {
    /// Set a clipboard selection.
    ClipboardWrite {
        /// Selection name.
        selection: String,
        /// Text to store.
        text: String,
    },
    /// Read a clipboard selection.
    ClipboardRead {
        /// Selection name.
        selection: String,
        /// Whether the request was terminated by BEL.
        bel: bool,
    },
}

/// Event raised by the terminal or its host.
#[derive(Clone, Debug)]
pub enum HostEvent {
    /// The configuration was reloaded.
    ConfigReloaded,
    /// A tab was created.
    TabSpawned {
        /// Identifier of the tab.
        id: u32,
    },
    /// A tab was closed.
    TabClosed {
        /// Identifier of the tab.
        id: u32,
    },
    /// A tab title changed.
    TitleChanged {
        /// Identifier of the tab.
        id: u32,
        /// New title.
        title: String,
    },
    /// A notification was raised.
    Notification {
        /// Notification title.
        title: String,
        /// Notification body.
        body: String,
    },
    /// A shell command finished.
    CommandFinished {
        /// Working directory of the command.
        cwd: String,
        /// Exit status.
        exit: i32,
    },
}
/// Agent activity state reported via OSC 7501.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentState {
    /// Agent is actively working.
    Working,
    /// Agent is blocked awaiting input.
    Blocked,
    /// Agent is idle.
    Idle,
    /// Agent has finished.
    Done,
    /// Agent encountered an error.
    Error,
}

impl AgentState {
    /// Returns the canonical lowercase name of this state.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Idle => "idle",
            Self::Done => "done",
            Self::Error => "error",
        }
    }
}

/// Status reported by an agent via OSC 7501.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentStatus {
    /// Current agent state.
    pub state: AgentState,
    /// Optional free-form message.
    pub message: Option<String>,
    /// Optional metadata key/value pairs.
    pub metadata: Vec<(String, String)>,
}

impl AgentStatus {
    /// Creates a status with no message and no metadata.
    pub fn new(state: AgentState) -> Self {
        Self {
            state,
            message: None,
            metadata: Vec::new(),
        }
    }
}

/// Change in agent status derived from an OSC 7501 sequence.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Osc7501Event {
    /// Status before the change, if any.
    pub previous: Option<AgentStatus>,
    /// Status after the change, if any.
    pub current: Option<AgentStatus>,
}

/// Command decoded from an OSC 7501 payload.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Osc7501Command {
    /// Set the agent status.
    Set(AgentStatus),
    /// Clear any agent status.
    Clear,
    /// Query the current agent status.
    Query,
}

/// Statistics describing cold-history packing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PackStats {
    /// Number of chunks packed in this operation.
    pub chunks_packed: usize,
    /// Number of chunks stored cold (LZ4-packed).
    pub cold_chunks: usize,
    /// Number of chunks stored packed.
    pub packed_chunks: usize,
    /// Number of chunks stored raw.
    pub raw_chunks: usize,
    /// Number of rows stored in cold chunks.
    pub cold_rows: usize,
    /// Number of rows stored raw.
    pub raw_rows: usize,
    /// Byte size of cold chunk bodies.
    pub cold_body_bytes: usize,
    /// Byte size of raw cell data.
    pub raw_cells_bytes: usize,
}

const OSC7501_MAX_MESSAGE_BYTES: usize = 1024;
const OSC7501_MAX_METADATA_PAIRS: usize = 16;
const OSC7501_MAX_METADATA_KEY_BYTES: usize = 64;
const OSC7501_MAX_METADATA_VALUE_BYTES: usize = 256;

fn osc7501_state_from_alias(token: &str) -> Option<AgentState> {
    match token.trim().to_ascii_lowercase().as_str() {
        "working" | "running" | "busy" => Some(AgentState::Working),
        "blocked" | "needs_input" | "needs-input" | "waiting" | "input" => {
            Some(AgentState::Blocked)
        }
        "idle" => Some(AgentState::Idle),
        "done" | "ready" | "complete" | "completed" => Some(AgentState::Done),
        "error" | "failed" | "fail" => Some(AgentState::Error),
        _ => None,
    }
}

fn osc7501_is_clear_token(token: &str) -> bool {
    matches!(
        token.trim().to_ascii_lowercase().as_str(),
        "clear" | "none" | "reset"
    )
}

fn osc7501_truncate_utf8(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

fn osc7501_is_valid_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| !c.is_whitespace() && !c.is_control() && c != ';')
}

fn osc7501_apply_segment(
    status: &mut AgentStatus,
    message_parts: &mut Vec<String>,
    message_present: &mut bool,
    segment: &str,
) {
    let segment = segment.trim();
    if segment.is_empty() {
        return;
    }
    if let Some((raw_key, raw_value)) = segment.split_once('=') {
        let key = raw_key.trim();
        if osc7501_is_valid_key(key) {
            let value = raw_value.trim();
            let lowered = key.to_ascii_lowercase();
            if lowered == "msg" || lowered == "message" {
                message_parts.push(value.to_string());
                *message_present = true;
            } else if status.metadata.len() < OSC7501_MAX_METADATA_PAIRS {
                status.metadata.push((
                    osc7501_truncate_utf8(key, OSC7501_MAX_METADATA_KEY_BYTES),
                    osc7501_truncate_utf8(value, OSC7501_MAX_METADATA_VALUE_BYTES),
                ));
            }
            return;
        }
    }
    message_parts.push(segment.to_string());
    *message_present = true;
}

fn osc7501_finish(
    mut status: AgentStatus,
    message_parts: Vec<String>,
    message_present: bool,
) -> Osc7501Command {
    if message_present {
        status.message = Some(osc7501_truncate_utf8(
            &message_parts.join("; "),
            OSC7501_MAX_MESSAGE_BYTES,
        ));
    }
    Osc7501Command::Set(status)
}

/// Parses an OSC 7501 payload (the part after the numeric prefix) into a command.
pub fn parse_osc_7501(body: &str) -> Option<Osc7501Command> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Some(Osc7501Command::Clear);
    }
    if trimmed == "?" {
        return Some(Osc7501Command::Query);
    }

    let mut segments = trimmed.split(';');
    let first = segments.next()?.trim();
    if first.is_empty() {
        return None;
    }

    if let Some((raw_key, raw_value)) = first.split_once('=') {
        let key = raw_key.trim().to_ascii_lowercase();
        if key == "state" || key == "status" {
            let value = raw_value.trim();
            if osc7501_is_clear_token(value) {
                return Some(Osc7501Command::Clear);
            }
            let state = osc7501_state_from_alias(value)?;
            let mut status = AgentStatus::new(state);
            let mut message_parts = Vec::new();
            let mut message_present = false;
            for segment in segments {
                osc7501_apply_segment(
                    &mut status,
                    &mut message_parts,
                    &mut message_present,
                    segment,
                );
            }
            return Some(osc7501_finish(status, message_parts, message_present));
        }
        return None;
    }

    if osc7501_is_clear_token(first) {
        return Some(Osc7501Command::Clear);
    }

    let state = osc7501_state_from_alias(first)?;
    let mut status = AgentStatus::new(state);
    let mut message_parts = Vec::new();
    let mut message_present = false;
    for segment in segments {
        osc7501_apply_segment(
            &mut status,
            &mut message_parts,
            &mut message_present,
            segment,
        );
    }
    Some(osc7501_finish(status, message_parts, message_present))
}

/// Formats an OSC 7501 reply sequence for the given optional status.
pub fn format_osc_7501_reply(status: Option<&AgentStatus>, bel: bool) -> Vec<u8> {
    let term = if bel { "\x07" } else { "\x1b\\" };
    match status {
        None => format!("\x1b]7501;none{term}").into_bytes(),
        Some(s) => {
            let mut out = format!("\x1b]7501;state={}", s.state.as_str());
            if let Some(message) = &s.message {
                let sanitized: String = message
                    .chars()
                    .filter(|c| {
                        !c.is_control() && !(('\u{80}'..='\u{9f}').contains(c)) && *c != ';'
                    })
                    .collect();
                out.push_str(";msg=");
                out.push_str(&sanitized);
            }
            out.push_str(term);
            out.into_bytes()
        }
    }
}

#[cfg(test)]
mod osc7501_tests {
    use super::*;

    fn set(body: &str) -> AgentStatus {
        match parse_osc_7501(body) {
            Some(Osc7501Command::Set(s)) => s,
            other => panic!("expected Set for {:?}, got {:?}", body, other),
        }
    }

    #[test]
    fn aliases() {
        for (alias, expected) in [
            ("working", AgentState::Working),
            ("running", AgentState::Working),
            ("busy", AgentState::Working),
            ("blocked", AgentState::Blocked),
            ("needs_input", AgentState::Blocked),
            ("needs-input", AgentState::Blocked),
            ("waiting", AgentState::Blocked),
            ("input", AgentState::Blocked),
            ("idle", AgentState::Idle),
            ("done", AgentState::Done),
            ("ready", AgentState::Done),
            ("complete", AgentState::Done),
            ("completed", AgentState::Done),
            ("error", AgentState::Error),
            ("failed", AgentState::Error),
            ("fail", AgentState::Error),
            ("WORKING", AgentState::Working),
            ("Fail", AgentState::Error),
        ] {
            assert_eq!(set(alias).state, expected, "alias {}", alias);
            assert_eq!(
                set(&format!("state={}", alias)).state,
                expected,
                "kv alias {}",
                alias
            );
        }
        for (state, s) in [
            (AgentState::Working, "working"),
            (AgentState::Blocked, "blocked"),
            (AgentState::Idle, "idle"),
            (AgentState::Done, "done"),
            (AgentState::Error, "error"),
        ] {
            assert_eq!(state.as_str(), s);
        }
    }

    #[test]
    fn positional_and_kv_forms() {
        let s = set("working;hello world");
        assert_eq!(s.message.as_deref(), Some("hello world"));
        assert!(s.metadata.is_empty());

        let s = set("working;hello;world");
        assert_eq!(s.message.as_deref(), Some("hello; world"));

        let s = set("blocked;msg=need input;attempt=2;host=box1");
        assert_eq!(s.state, AgentState::Blocked);
        assert_eq!(s.message.as_deref(), Some("need input"));
        assert_eq!(
            s.metadata,
            vec![
                ("attempt".to_string(), "2".to_string()),
                ("host".to_string(), "box1".to_string())
            ]
        );

        let s = set("idle;message=ready soon");
        assert_eq!(s.message.as_deref(), Some("ready soon"));

        let s = set("state=running;msg=hi;attempt=2");
        assert_eq!(s.state, AgentState::Working);
        assert_eq!(s.message.as_deref(), Some("hi"));
        assert_eq!(s.metadata, vec![("attempt".to_string(), "2".to_string())]);

        let s = set("status=busy;message=yo");
        assert_eq!(s.state, AgentState::Working);
        assert_eq!(s.message.as_deref(), Some("yo"));

        let s = set("state=DONE;progress=100");
        assert_eq!(s.state, AgentState::Done);
        assert_eq!(
            s.metadata,
            vec![("progress".to_string(), "100".to_string())]
        );

        let s = set("working");
        assert_eq!(s.message, None);
        assert!(s.metadata.is_empty());
    }

    #[test]
    fn clear_and_query() {
        for body in ["", "   ", "clear", "CLEAR", "none", "reset", " Reset "] {
            assert_eq!(
                parse_osc_7501(body),
                Some(Osc7501Command::Clear),
                "body {:?}",
                body
            );
        }
        assert_eq!(parse_osc_7501("state=clear"), Some(Osc7501Command::Clear));
        assert_eq!(parse_osc_7501("status=none"), Some(Osc7501Command::Clear));
        assert_eq!(parse_osc_7501("state=reset"), Some(Osc7501Command::Clear));
        assert_eq!(parse_osc_7501("?"), Some(Osc7501Command::Query));
        assert_eq!(parse_osc_7501("  ?  "), Some(Osc7501Command::Query));
    }

    #[test]
    fn unknown_is_none() {
        assert_eq!(parse_osc_7501("frobnicate"), None);
        assert_eq!(parse_osc_7501("state=frob"), None);
        assert_eq!(parse_osc_7501("state="), None);
        assert_eq!(parse_osc_7501("msg=hi"), None);
        assert_eq!(parse_osc_7501(";working"), None);
    }

    #[test]
    fn truncation_caps() {
        let s = set(&format!("working;{}", "a".repeat(1500)));
        assert_eq!(s.message.as_ref().unwrap().len(), 1024);

        let s = set(&format!("working;{}", "é".repeat(600)));
        let msg = s.message.as_ref().unwrap();
        assert_eq!(msg.len(), 1024);
        assert_eq!(msg.chars().count(), 512);

        let s = set(&format!("working;{}", "€".repeat(400)));
        let msg = s.message.as_ref().unwrap();
        assert_eq!(msg.len(), 1023);
        assert_eq!(msg.chars().count(), 341);

        let joined = (0..20)
            .map(|i| format!("k{}=v{}", i, i))
            .collect::<Vec<_>>()
            .join(";");
        let s = set(&format!("working;{}", joined));
        assert_eq!(s.metadata.len(), 16);
        assert_eq!(s.metadata[15], ("k15".to_string(), "v15".to_string()));

        let s = set(&format!("working;{}={}", "k".repeat(100), "v".repeat(300)));
        assert_eq!(s.metadata.len(), 1);
        assert_eq!(s.metadata[0].0.len(), 64);
        assert_eq!(s.metadata[0].1.len(), 256);

        let s = set(&format!("working;{}={}", "é".repeat(40), "€".repeat(100)));
        assert_eq!(s.metadata[0].0.len(), 64);
        assert_eq!(s.metadata[0].1.len(), 255);
    }

    #[test]
    fn reply_formatting() {
        assert_eq!(format_osc_7501_reply(None, true), b"\x1b]7501;none\x07");
        assert_eq!(format_osc_7501_reply(None, false), b"\x1b]7501;none\x1b\\");

        let s = AgentStatus::new(AgentState::Working);
        assert_eq!(
            format_osc_7501_reply(Some(&s), true),
            b"\x1b]7501;state=working\x07"
        );
        assert_eq!(
            format_osc_7501_reply(Some(&s), false),
            b"\x1b]7501;state=working\x1b\\"
        );

        let mut s = AgentStatus::new(AgentState::Blocked);
        s.message = Some("need; input\u{1b}[31m\u{7f}\u{85}now".to_string());
        assert_eq!(
            format_osc_7501_reply(Some(&s), true),
            b"\x1b]7501;state=blocked;msg=need input[31mnow\x07"
        );
    }

    #[test]
    fn round_trip() {
        for (state, msg) in [
            (AgentState::Working, None),
            (AgentState::Done, Some("finished")),
            (AgentState::Error, Some("boom")),
        ] {
            let mut status = AgentStatus::new(state);
            status.message = msg.map(str::to_string);
            for bel in [true, false] {
                let reply = format_osc_7501_reply(Some(&status), bel);
                let text = String::from_utf8(reply).unwrap();
                let body = text
                    .strip_prefix("\x1b]7501;")
                    .expect("reply prefix")
                    .trim_end_matches(['\u{7}', '\u{1b}', '\\']);
                assert_eq!(
                    parse_osc_7501(body),
                    Some(Osc7501Command::Set(status.clone()))
                );
            }
        }
        let reply = format_osc_7501_reply(None, true);
        let text = String::from_utf8(reply).unwrap();
        let body = text
            .strip_prefix("\x1b]7501;")
            .unwrap()
            .trim_end_matches('\u{7}');
        assert_eq!(parse_osc_7501(body), Some(Osc7501Command::Clear));
    }

    #[test]
    fn pack_stats_defaults() {
        let stats = PackStats::default();
        assert_eq!(stats.chunks_packed, 0);
        assert_eq!(stats.cold_body_bytes, 0);
        let stats = PackStats {
            chunks_packed: 3,
            cold_chunks: 2,
            packed_chunks: 3,
            raw_chunks: 1,
            cold_rows: 100,
            raw_rows: 40,
            cold_body_bytes: 10,
            raw_cells_bytes: 20,
        };
        assert_eq!(stats.cold_rows + stats.raw_rows, 140);
    }
}
