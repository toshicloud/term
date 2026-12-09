use std::sync::Arc;

use crate::{ColorOverrides, ProgressState, Rgb, TerminalEffect};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};

use crate::scrollback::Scrollback;

const CLIPBOARD_LIMIT: usize = 512 * 1024;
/// Longest accepted OSC 8 `id=` value.
const MAX_LINK_ID_BYTES: usize = 256;
/// Separator in a stored link key. URIs and ids never contain control
/// characters (OSC 8 rejects them), so it cannot collide with either.
const LINK_SEP: char = '\x1f';

/// Per-cell hyperlink key stored in `Row::links`: the bare URI, or
/// `\x1f<id>\x1f<uri>` when OSC 8 carried an `id=` parameter. Keeping one
/// interned string preserves the history chunk format and lets reflow, edits
/// and eviction treat links as opaque.
pub(super) fn encode_link(uri: &str, id: Option<&str>) -> Arc<str> {
    match id {
        Some(id) => Arc::from(format!("{LINK_SEP}{id}{LINK_SEP}{uri}")),
        None => Arc::from(uri),
    }
}

/// Split a stored link key into `(uri, id)`.
pub(super) fn split_link(key: &str) -> (&str, Option<&str>) {
    if let Some(rest) = key.strip_prefix(LINK_SEP)
        && let Some((id, uri)) = rest.split_once(LINK_SEP)
    {
        return (uri, Some(id));
    }
    (key, None)
}

impl Scrollback {
    pub(super) fn osc_protocol(&mut self, payload: &[u8]) -> bool {
        let Ok(payload) = std::str::from_utf8(payload) else {
            return false;
        };
        let (command, body) = payload.split_once(';').unwrap_or((payload, ""));
        match command {
            "8" => {
                self.hyperlink = match parse_hyperlink(body) {
                    LinkParse::Malformed => return true,
                    LinkParse::Close => None,
                    LinkParse::Open { id, uri } => Some(encode_link(uri, id)),
                };
            }
            "52" => {
                let Some((selection, value)) = parse_clipboard(body) else {
                    return true;
                };
                if value == "?" {
                    if self.clipboard_policy.read {
                        self.effects.push(TerminalEffect::ClipboardRead {
                            selection: selection.into(),
                            bel: self.osc_bel,
                        });
                    }
                } else if self.clipboard_policy.write
                    && value.len() <= CLIPBOARD_LIMIT * 4 / 3 + 4
                    && let Ok(bytes) = STANDARD
                        .decode(value)
                        .or_else(|_| STANDARD_NO_PAD.decode(value))
                    && let Ok(text) = String::from_utf8(bytes)
                {
                    self.effects.push(TerminalEffect::ClipboardWrite {
                        selection: selection.into(),
                        text,
                    });
                }
            }
            "4" => {
                for (index, spec) in palette_pairs(body) {
                    if let ColorSpec::Query = spec {
                        let color = self
                            .colors
                            .as_ref()
                            .map(|c| c.indexed(&self.base_palette, index))
                            .unwrap_or_else(|| self.base_palette.indexed(index));
                        self.replies.push(
                            format!(
                                "\x1b]4;{index};{}{}",
                                format_rgb(color),
                                terminator(self.osc_bel)
                            )
                            .into_bytes(),
                        );
                    } else if let ColorSpec::Set(color) = spec {
                        let colors = self
                            .colors
                            .get_or_insert_with(|| Arc::new(ColorOverrides::default()));
                        let colors = Arc::make_mut(colors);
                        if let Some((_, c)) = colors.indexed.iter_mut().find(|(i, _)| *i == index) {
                            *c = color;
                        } else {
                            colors.indexed.push((index, color));
                        }
                    }
                }
            }
            "10" | "11" | "12" => {
                let first: u8 = match command {
                    "10" => 10,
                    "11" => 11,
                    _ => 12,
                };
                for (i, value) in body.split(';').enumerate().take(3 - (first - 10) as usize) {
                    let code = first + i as u8;
                    let Some(spec) = color_spec(value) else {
                        continue;
                    };
                    if let ColorSpec::Query = spec {
                        let palette = self
                            .colors
                            .as_ref()
                            .map(|c| c.palette(self.base_palette))
                            .unwrap_or(self.base_palette);
                        let color = match code {
                            10 => palette.fg,
                            11 => palette.bg,
                            _ => palette.cursor,
                        };
                        self.replies.push(
                            format!(
                                "\x1b]{code};{}{}",
                                format_rgb(color),
                                terminator(self.osc_bel)
                            )
                            .into_bytes(),
                        );
                    } else if let ColorSpec::Set(color) = spec {
                        let colors = Arc::make_mut(
                            self.colors
                                .get_or_insert_with(|| Arc::new(ColorOverrides::default())),
                        );
                        match code {
                            10 => colors.foreground = Some(color),
                            11 => colors.background = Some(color),
                            _ => colors.cursor = Some(color),
                        }
                    }
                }
            }
            "104" => {
                if let Some(colors) = self.colors.as_mut() {
                    let colors = Arc::make_mut(colors);
                    if body.is_empty() {
                        colors.indexed.clear();
                    } else {
                        for index in body.split(';').filter_map(|s| s.parse::<u8>().ok()) {
                            colors.indexed.retain(|(i, _)| *i != index);
                        }
                    }
                }
            }
            "110" | "111" | "112" => {
                if let Some(colors) = self.colors.as_mut() {
                    let colors = Arc::make_mut(colors);
                    match command {
                        "110" => colors.foreground = None,
                        "111" => colors.background = None,
                        _ => colors.cursor = None,
                    }
                }
            }
            _ => return false,
        }
        self.dirty = true;
        true
    }

    pub(super) fn encode_clipboard_reply(
        &self,
        selection: &str,
        text: &str,
        bel: bool,
    ) -> Option<Vec<u8>> {
        if !self.clipboard_policy.read {
            return None;
        }
        clipboard_reply_bytes(selection, text, bel)
    }
}

/// The OSC 52 reply carrying `text` for `selection`, ended like the query
/// (BEL or ST); `None` for text over the clipboard limit or a selection
/// name outside `cps0-7`. No policy is checked here.
pub(super) fn clipboard_reply_bytes(selection: &str, text: &str, bel: bool) -> Option<Vec<u8>> {
    if text.len() > CLIPBOARD_LIMIT || !selection.chars().all(|c| "cps01234567".contains(c)) {
        return None;
    }
    Some(
        format!(
            "\x1b]52;{selection};{}{}",
            STANDARD.encode(text),
            terminator(bel)
        )
        .into_bytes(),
    )
}

fn terminator(bel: bool) -> &'static str {
    if bel { "\x07" } else { "\x1b\\" }
}

/// Outcome of parsing the body of an OSC 8 sequence (`params;uri`).
enum LinkParse<'a> {
    /// No `;` between params and URI: the sequence is ignored.
    Malformed,
    /// Empty, oversized or control-character URI: the current link ends.
    Close,
    /// Start (or continue) a link.
    Open { id: Option<&'a str>, uri: &'a str },
}

fn parse_hyperlink(body: &str) -> LinkParse<'_> {
    let Some((params, uri)) = body.split_once(';') else {
        return LinkParse::Malformed;
    };
    if uri.is_empty() || uri.len() > 8192 || uri.chars().any(char::is_control) {
        return LinkParse::Close;
    }
    let id = params
        .split(':')
        .find_map(|kv| kv.strip_prefix("id="))
        .filter(|id| {
            !id.is_empty() && id.len() <= MAX_LINK_ID_BYTES && !id.chars().any(char::is_control)
        });
    LinkParse::Open { id, uri }
}

/// Split an OSC 52 body into `(selection, value)`. An empty selection means
/// `c`; a selection naming anything outside `cps0-7` is rejected.
fn parse_clipboard(body: &str) -> Option<(&str, &str)> {
    let (selection, value) = body.split_once(';')?;
    if !selection.chars().all(|c| "cps01234567".contains(c)) {
        return None;
    }
    Some((if selection.is_empty() { "c" } else { selection }, value))
}

/// A color argument of OSC 4 / 10-12.
#[derive(Clone, Copy)]
enum ColorSpec {
    /// `?`: report the current color.
    Query,
    /// Set the color.
    Set(Rgb),
}

fn color_spec(value: &str) -> Option<ColorSpec> {
    if value == "?" {
        Some(ColorSpec::Query)
    } else {
        parse_color(value).map(ColorSpec::Set)
    }
}

/// The `index;spec` pairs of an OSC 4 body, skipping pairs with an invalid
/// index or color.
fn palette_pairs(body: &str) -> impl Iterator<Item = (u8, ColorSpec)> + '_ {
    let mut args = body.split(';');
    std::iter::from_fn(move || {
        loop {
            let index = args.next()?;
            let value = args.next()?;
            if let (Ok(index), Some(spec)) = (index.parse::<u8>(), color_spec(value)) {
                return Some((index, spec));
            }
        }
    })
}

/// A decoded OSC (Operating System Command) sequence.
///
/// Sequences that carry several arguments (OSC 4 / 10-12 with chained colors)
/// decode to their first valid argument; the grid itself applies all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(
    unreachable_pub,
    reason = "re-exported from the crate root when the module wiring lands"
)]
pub enum OscCommand {
    /// OSC 2: set the window title.
    WindowTitle(String),
    /// OSC 0: set the icon name and window title.
    IconAndTitle(String),
    /// OSC 7: the shell's working directory, decoded to a path.
    WorkingDirectory(String),
    /// OSC 8: an empty `uri` ends the current link.
    Hyperlink {
        /// The `id=` parameter, if any.
        id: Option<String>,
        /// Link target; empty (also for invalid targets) closes the link.
        uri: String,
    },
    /// OSC 4 `index;color`: set a palette entry.
    SetPaletteColor {
        /// Palette index.
        index: u8,
        /// New color.
        color: Rgb,
    },
    /// OSC 4 `index;?`: report a palette entry.
    QueryPaletteColor(u8),
    /// OSC 104: reset one palette entry, or all of them for `None`.
    ResetPaletteColor(Option<u8>),
    /// OSC 10 / 11 / 12 `color`: set a dynamic color.
    SetDynamicColor {
        /// 10 foreground, 11 background, 12 cursor.
        kind: u8,
        /// New color.
        color: Rgb,
    },
    /// OSC 10 / 11 / 12 `?`: report a dynamic color.
    QueryDynamicColor(u8),
    /// OSC 110 / 111 / 112: reset a dynamic color (the kind is 10 / 11 / 12).
    ResetDynamicColor(u8),
    /// OSC 52 `selection;data`: write the clipboard.
    ClipboardWrite {
        /// Selection name (`c` when the sequence left it empty).
        selection: String,
        /// Base64 payload, not decoded or size-checked.
        data_b64: String,
    },
    /// OSC 52 `selection;?`: read the clipboard.
    ClipboardQuery {
        /// Selection name (`c` when the sequence left it empty).
        selection: String,
    },
    /// OSC 9 or OSC 777;notify: a desktop notification.
    Notification {
        /// Title, when the sequence carried a non-empty one.
        title: Option<String>,
        /// Body text.
        body: String,
    },
    /// OSC 9;4: progress report.
    Progress {
        /// Reported state.
        state: ProgressState,
        /// Percentage (0-100), when the state carries one.
        value: Option<u8>,
    },
    /// OSC 133: a semantic prompt mark; the text after `133;`.
    PromptMark(String),
    /// Anything unrecognized or malformed, verbatim.
    Unknown(Vec<u8>),
}

/// Decode the payload of an OSC sequence (the bytes between `ESC ]` and the
/// terminator) into an [`OscCommand`].
#[allow(
    unreachable_pub,
    dead_code,
    reason = "re-exported from the crate root when the module wiring lands"
)]
pub fn parse_osc(payload: &[u8]) -> OscCommand {
    let unknown = || OscCommand::Unknown(payload.to_vec());
    let Ok(text) = std::str::from_utf8(payload) else {
        return unknown();
    };
    let has_body = text.contains(';');
    let (command, body) = text.split_once(';').unwrap_or((text, ""));
    match command {
        "0" if has_body => OscCommand::IconAndTitle(body.to_string()),
        "2" if has_body => OscCommand::WindowTitle(body.to_string()),
        "7" if has_body => OscCommand::WorkingDirectory(super::vt_sink::osc7_path(body)),
        "8" => match parse_hyperlink(body) {
            LinkParse::Malformed => unknown(),
            LinkParse::Close => OscCommand::Hyperlink {
                id: None,
                uri: String::new(),
            },
            LinkParse::Open { id, uri } => OscCommand::Hyperlink {
                id: id.map(str::to_string),
                uri: uri.to_string(),
            },
        },
        "52" => match parse_clipboard(body) {
            None => unknown(),
            Some((selection, "?")) => OscCommand::ClipboardQuery {
                selection: selection.to_string(),
            },
            Some((selection, data)) => OscCommand::ClipboardWrite {
                selection: selection.to_string(),
                data_b64: data.to_string(),
            },
        },
        "4" => match palette_pairs(body).next() {
            Some((index, ColorSpec::Query)) => OscCommand::QueryPaletteColor(index),
            Some((index, ColorSpec::Set(color))) => OscCommand::SetPaletteColor { index, color },
            None => unknown(),
        },
        "104" => {
            if body.is_empty() {
                OscCommand::ResetPaletteColor(None)
            } else {
                match body.split(';').find_map(|s| s.parse::<u8>().ok()) {
                    Some(index) => OscCommand::ResetPaletteColor(Some(index)),
                    None => unknown(),
                }
            }
        }
        "10" | "11" | "12" => {
            let kind: u8 = command.parse().unwrap_or(10);
            match body.split(';').next().and_then(color_spec) {
                Some(ColorSpec::Query) => OscCommand::QueryDynamicColor(kind),
                Some(ColorSpec::Set(color)) => OscCommand::SetDynamicColor { kind, color },
                None => unknown(),
            }
        }
        "110" | "111" | "112" => OscCommand::ResetDynamicColor(match command {
            "110" => 10,
            "111" => 11,
            _ => 12,
        }),
        "9" if has_body => parse_osc9(body).unwrap_or_else(unknown),
        // Mirrors `vt_sink`: an optional `notify;` prefix, then `[title;]body`.
        // A missing or empty title is the default `Trex`.
        "777" if has_body => {
            let rest = body.strip_prefix("notify;").unwrap_or(body);
            let (title, body) = match rest.split_once(';') {
                Some((title, body)) if !title.is_empty() => (title, body),
                Some((_, body)) => ("Trex", body),
                None => ("Trex", rest),
            };
            OscCommand::Notification {
                title: Some(title.to_string()),
                body: body.to_string(),
            }
        }
        "133" if has_body => OscCommand::PromptMark(body.to_string()),
        _ => unknown(),
    }
}

/// Body of OSC 9: `4[;state[;percent]]` is progress, anything else a notification.
fn parse_osc9(body: &str) -> Option<OscCommand> {
    let Some(rest) = (body == "4")
        .then_some("")
        .or_else(|| body.strip_prefix("4;"))
    else {
        return Some(OscCommand::Notification {
            title: None,
            body: body.to_string(),
        });
    };
    let mut parts = rest.split(';');
    let state = parts.next().unwrap_or("").trim();
    let mut percent = || {
        parts
            .next()
            .and_then(|p| p.trim().parse::<u32>().ok())
            .map(|p| p.min(100) as u8)
    };
    let (state, value) = match state {
        "" | "0" => (ProgressState::Clear, None),
        "1" => (ProgressState::Normal, Some(percent().unwrap_or(0))),
        "2" => (ProgressState::Error, percent()),
        "3" => (ProgressState::Indeterminate, None),
        "4" => (ProgressState::Paused, percent()),
        _ => return None,
    };
    Some(OscCommand::Progress { state, value })
}

fn format_rgb(color: Rgb) -> String {
    format!(
        "rgb:{:04x}/{:04x}/{:04x}",
        u16::from(color.r()) * 257,
        u16::from(color.g()) * 257,
        u16::from(color.b()) * 257
    )
}

fn parse_color(text: &str) -> Option<Rgb> {
    let component = |s: &str| {
        if s.is_empty() || s.len() > 4 {
            return None;
        }
        let value = u32::from_str_radix(s, 16).ok()?;
        Some((value * 255 / ((1u32 << (s.len() * 4)) - 1)) as u8)
    };
    if let Some(rgb) = text.strip_prefix("rgb:") {
        let parts: Vec<_> = rgb.split('/').collect();
        if parts.len() != 3 {
            return None;
        }
        return Some(Rgb::new(
            component(parts[0])?,
            component(parts[1])?,
            component(parts[2])?,
        ));
    }
    let hex = text.strip_prefix('#')?;
    if ![3, 6, 9, 12].contains(&hex.len()) || !hex.is_ascii() {
        return None;
    }
    let size = hex.len() / 3;
    Some(Rgb::new(
        component(&hex[..size])?,
        component(&hex[size..size * 2])?,
        component(&hex[size * 2..])?,
    ))
}

#[cfg(test)]
mod tests;
