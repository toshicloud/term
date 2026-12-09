//! OSC 133 semantic prompts, command blocks and block text redaction.

use crate::{CommandBlock, GridPosition, PromptMark};

use crate::scrollback::Scrollback;
use crate::scrollback::grid_ops::{bump_pos_from, shift_pos};

/// Kitty/Ghostty OSC 133 `redraw` (semantic_prompt.zig `Redraw`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptRedraw {
    True,
    False,
    Last,
}

/// Cursor semantic content used to decide resize prompt clearing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SemanticContent {
    Output,
    Prompt,
    Input,
}

pub(crate) const MAX_BLOCKS: usize = 256;
/// UTF-8 bytes of command text retained per block.
pub(crate) const MAX_BLOCK_COMMAND_BYTES: usize = 4 * 1024;
/// UTF-8 bytes of output text retained per block.
pub(crate) const MAX_BLOCK_OUTPUT_BYTES: usize = 16 * 1024;
/// Text bytes (command + output + cwd) retained across all blocks.
pub(crate) const MAX_TOTAL_BLOCK_BYTES: usize = 1024 * 1024;

/// Truncates `s` to at most `cap` bytes on a char boundary.
fn truncate_utf8(s: &mut String, cap: usize) {
    if s.len() > cap {
        let end = s.floor_char_boundary(cap);
        s.truncate(end);
        s.shrink_to_fit();
    }
}

fn block_bytes(block: &CommandBlock) -> usize {
    block.command.len() + block.output.len() + block.cwd.len()
}

#[derive(Clone, Debug)]
pub(crate) struct OpenBlock {
    pub(crate) prompt_start: GridPosition,
    pub(crate) prompt_end: GridPosition,
    pub(crate) command_start: GridPosition,
    pub(crate) command_end: Option<GridPosition>,
    pub(crate) output_start: Option<GridPosition>,
    pub(crate) command: String,
    pub(crate) started: Option<u64>,
    pub(crate) cwd: String,
}

impl Scrollback {
    /// Sets the caller-supplied monotonic clock (in milliseconds) used to timestamp OSC 133 command blocks.
    pub fn set_now_ms(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
    }

    /// Bytes after the OSC 133 command letter, e.g. `redraw=0;aid=1`.
    fn osc133_option_str(rest: &[u8]) -> &str {
        let rest = rest.get(1..).unwrap_or(&[]);
        let raw = rest.strip_prefix(b";").unwrap_or(rest);
        std::str::from_utf8(raw).unwrap_or("")
    }

    /// Ghostty `Option::read(.redraw)`: `0` / `1` / `last`; unknown ignored.
    fn parse_osc133_redraw(rest: &[u8]) -> Option<PromptRedraw> {
        for part in Self::osc133_option_str(rest).split(';') {
            if let Some(value) = part.strip_prefix("redraw=") {
                return match value {
                    "0" => Some(PromptRedraw::False),
                    "1" => Some(PromptRedraw::True),
                    "last" => Some(PromptRedraw::Last),
                    _ => None,
                };
            }
        }
        None
    }

    pub(crate) fn osc133(&mut self, rest: &[u8]) {
        let kind = rest.first().copied().unwrap_or(0);
        if self.in_alt {
            // Terminal-wide redraw policy may still change; primary prompt
            // ownership must not move to the alternate screen.
            if matches!(kind, b'A' | b'N')
                && let Some(redraw) = Self::parse_osc133_redraw(rest)
            {
                self.shell_redraws_prompt = redraw;
            }
            return;
        }
        match kind {
            b'A' | b'N' => {
                if let Some(redraw) = Self::parse_osc133_redraw(rest) {
                    self.shell_redraws_prompt = redraw;
                }
                self.semantic_content = SemanticContent::Prompt;
                self.prompt_redraw_start = Some(self.cursor_abs().row);
                self.prompt_marks.push(PromptMark {
                    row_from_bottom: self.rows.saturating_sub(self.cursor.row).saturating_sub(1),
                    start_col: self.cursor.col,
                    end_col: self.cols,
                });
                if self.prompt_marks.len() > 32 {
                    self.prompt_marks.remove(0);
                }
                let pos = self.cursor_abs();
                self.open_block = Some(OpenBlock {
                    prompt_start: pos,
                    prompt_end: pos,
                    command_start: pos,
                    command_end: None,
                    output_start: None,
                    command: String::new(),
                    started: None,
                    cwd: self.cwd.clone(),
                });
                self.pending_cmd = false;
            }
            b'P' => {
                self.semantic_content = SemanticContent::Prompt;
                if self.prompt_redraw_start.is_none() {
                    self.prompt_redraw_start = Some(self.cursor_abs().row);
                }
            }
            b'B' => {
                self.semantic_content = SemanticContent::Input;
                let pos = self.cursor_abs();
                if let Some(open) = &mut self.open_block {
                    open.prompt_end = pos;
                    open.command_start = pos;
                } else {
                    self.open_block = Some(OpenBlock {
                        prompt_start: pos,
                        prompt_end: pos,
                        command_start: pos,
                        command_end: None,
                        output_start: None,
                        command: String::new(),
                        started: None,
                        cwd: self.cwd.clone(),
                    });
                    if self.prompt_redraw_start.is_none() {
                        self.prompt_redraw_start = Some(pos.row);
                    }
                }
            }
            b'C' => {
                self.semantic_content = SemanticContent::Output;
                self.prompt_redraw_start = None;
                let pos = self.cursor_abs();
                let start = self.open_block.as_ref().map(|open| open.command_start);
                let mut command = start
                    .map(|start| self.extract_span(start, pos))
                    .unwrap_or_default();
                truncate_utf8(&mut command, MAX_BLOCK_COMMAND_BYTES);
                if let Some(open) = &mut self.open_block {
                    open.command_end = Some(pos);
                    open.output_start = Some(pos);
                    open.command = command;
                    open.started = Some(self.now_ms);
                }
                self.pending_cmd = true;
            }
            b'D' => {
                self.semantic_content = SemanticContent::Output;
                self.prompt_redraw_start = None;
                let s = std::str::from_utf8(rest).unwrap_or("");
                let exit = s.split(';').nth(1).and_then(|p| p.trim().parse().ok());
                if let Some(n) = exit {
                    self.last_exit = Some(n);
                }
                if self.pending_cmd {
                    if let Some(n) = exit {
                        self.host_events.push(crate::HostEvent::CommandFinished {
                            cwd: self.cwd.clone(),
                            exit: n,
                        });
                    }
                    if let Some(open) = self.open_block.take() {
                        let mut end = self.cursor_abs();
                        if self.wrap_pending && !self.in_alt {
                            // Output exactly filled the row: the exclusive end is `cols`,
                            // not the cursor column parked on the last cell.
                            end.col = self.cols;
                        }
                        let mut output = open
                            .output_start
                            .map(|start| self.extract_span(start, end))
                            .unwrap_or_default();
                        truncate_utf8(&mut output, MAX_BLOCK_OUTPUT_BYTES);
                        let command_end = open.command_end.unwrap_or(end);
                        let output_start = open.output_start.unwrap_or(end);
                        let mut cwd = if self.cwd.is_empty() {
                            open.cwd
                        } else {
                            self.cwd.clone()
                        };
                        truncate_utf8(&mut cwd, MAX_BLOCK_COMMAND_BYTES);
                        self.blocks.push(CommandBlock {
                            id: self.next_block_id,
                            prompt_rows: (open.prompt_start.row, open.prompt_end.row),
                            command_rows: (open.command_start.row, command_end.row),
                            output_rows: (output_start.row, end.row),
                            prompt_start: open.prompt_start,
                            prompt_end: open.prompt_end,
                            command_start: open.command_start,
                            command_end,
                            output_start,
                            output_end: end,
                            command: open.command,
                            output,
                            cwd,
                            exit,
                            started: open.started,
                            finished: Some(self.now_ms),
                        });
                        self.next_block_id = self.next_block_id.saturating_add(1);
                        let mut total: usize = self.blocks.iter().map(block_bytes).sum();
                        while self.blocks.len() > MAX_BLOCKS
                            || (self.blocks.len() > 1 && total > MAX_TOTAL_BLOCK_BYTES)
                        {
                            total -= block_bytes(&self.blocks.remove(0));
                        }
                    }
                }
                self.pending_cmd = false;
            }
            _ => {}
        }
    }
}

pub(crate) fn sync_block_rows(block: &mut CommandBlock) {
    block.prompt_rows = (block.prompt_start.row, block.prompt_end.row);
    block.command_rows = (block.command_start.row, block.command_end.row);
    block.output_rows = (block.output_start.row, block.output_end.row);
}

pub(crate) fn shift_block_rows(block: &mut CommandBlock, delta: i32) -> bool {
    if !shift_pos(&mut block.prompt_start, delta)
        || !shift_pos(&mut block.prompt_end, delta)
        || !shift_pos(&mut block.command_start, delta)
        || !shift_pos(&mut block.command_end, delta)
        || !shift_pos(&mut block.output_start, delta)
        || !shift_pos(&mut block.output_end, delta)
    {
        return false;
    }
    sync_block_rows(block);
    true
}

pub(crate) fn shift_open_rows(open: &mut OpenBlock, delta: i32) -> bool {
    if !shift_pos(&mut open.prompt_start, delta)
        || !shift_pos(&mut open.prompt_end, delta)
        || !shift_pos(&mut open.command_start, delta)
    {
        return false;
    }
    if let Some(pos) = &mut open.command_end
        && !shift_pos(pos, delta)
    {
        return false;
    }
    if let Some(pos) = &mut open.output_start
        && !shift_pos(pos, delta)
    {
        return false;
    }
    true
}

pub(crate) fn bump_block_from(block: &mut CommandBlock, from: u32, delta: i32) {
    bump_pos_from(&mut block.prompt_start, from, delta);
    bump_pos_from(&mut block.prompt_end, from, delta);
    bump_pos_from(&mut block.command_start, from, delta);
    bump_pos_from(&mut block.command_end, from, delta);
    bump_pos_from(&mut block.output_start, from, delta);
    bump_pos_from(&mut block.output_end, from, delta);
    sync_block_rows(block);
}

pub(crate) fn bump_open_from(open: &mut OpenBlock, from: u32, delta: i32) {
    bump_pos_from(&mut open.prompt_start, from, delta);
    bump_pos_from(&mut open.prompt_end, from, delta);
    bump_pos_from(&mut open.command_start, from, delta);
    if let Some(pos) = &mut open.command_end {
        bump_pos_from(pos, from, delta);
    }
    if let Some(pos) = &mut open.output_start {
        bump_pos_from(pos, from, delta);
    }
}

/// Small secret mask for `block_text(redact=true)`. Not a full scanner:
/// `AKIA…`, `ghp_`/`gho_`, `Bearer <tok>`, `password=`/`token=`/`secret=`
/// values, and 32+ hex or base64 runs become `***`.
pub(crate) fn redact_secrets(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if let Some((n, _)) = redact_match(&bytes[i..]) {
            out.push_str("***");
            i += n;
            continue;
        }
        let Some(ch) = input[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_match(rest: &[u8]) -> Option<(usize, ())> {
    if rest.starts_with(b"AKIA") {
        let n = 4 + rest[4..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric())
            .count();
        if n >= 20 {
            return Some((n, ()));
        }
    }
    if rest.starts_with(b"ghp_") || rest.starts_with(b"gho_") {
        let n = 4 + rest[4..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
            .count();
        if n >= 8 {
            return Some((n, ()));
        }
    }
    if rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"Bearer ") {
        let tok = rest[7..]
            .iter()
            .take_while(|b| !b.is_ascii_whitespace())
            .count();
        if tok > 0 {
            return Some((7 + tok, ()));
        }
    }
    for key in [
        b"password=".as_slice(),
        b"token=".as_slice(),
        b"secret=".as_slice(),
    ] {
        if rest.len() >= key.len() && rest[..key.len()].eq_ignore_ascii_case(key) {
            let mut n = key.len();
            if rest.get(n) == Some(&b'"') || rest.get(n) == Some(&b'\'') {
                let quote = rest[n];
                n += 1;
                while n < rest.len() && rest[n] != quote {
                    n += 1;
                }
                if n < rest.len() {
                    n += 1;
                }
            } else {
                n += rest[n..]
                    .iter()
                    .take_while(|b| !b.is_ascii_whitespace() && **b != b'&')
                    .count();
            }
            if n > key.len() {
                return Some((n, ()));
            }
        }
    }
    let hex = rest.iter().take_while(|b| b.is_ascii_hexdigit()).count();
    if hex >= 32 {
        return Some((hex, ()));
    }
    let b64 = rest
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'+' || **b == b'/')
        .count();
    if b64 >= 32 {
        let pad = rest[b64..]
            .iter()
            .take_while(|b| **b == b'=')
            .count()
            .min(2);
        return Some((b64 + pad, ()));
    }
    None
}
