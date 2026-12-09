use super::core::VtParser;
use super::scan::{
    append_control, find_ignore_end, find_special, find_string_end, leading_utf8_run, next_tail,
};
use super::sink::VtSink;
use super::state::{SYNC_TIMEOUT_MS, State};

impl VtParser {
    /// Sets the parser's monotonic clock (in milliseconds) for subsequent [`feed`](Self::feed) calls.
    pub fn set_now_ms(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
    }

    /// Feeds bytes at caller-supplied monotonic timestamp `now_ms` (in milliseconds).
    pub fn feed_at(&mut self, bytes: &[u8], now_ms: u64, sink: &mut dyn VtSink) {
        self.now_ms = now_ms;
        self.feed(bytes, sink);
    }

    /// Parser-owned presentation deadline. The host arms an event-loop timer;
    /// it must re-read this after feed/expiry rather than cache a timer token.
    pub fn sync_deadline(&self) -> Option<u64> {
        self.sync_started_ms
            .map(|s| s.saturating_add(SYNC_TIMEOUT_MS))
    }

    /// Releases output held past the presentation deadline; returns whether anything expired.
    pub fn expire_sync(&mut self, now_ms: u64, sink: &mut dyn VtSink) -> bool {
        self.now_ms = now_ms;
        if self
            .sync_deadline()
            .is_some_and(|deadline| now_ms >= deadline)
        {
            self.finish(sink)
        } else {
            false
        }
    }

    /// Release withheld presentation before a stream closes. Incomplete
    /// escape sequences remain incomplete; no bytes are invented at EOF.
    pub fn finish(&mut self, sink: &mut dyn VtSink) -> bool {
        if self.sync_depth == 0 {
            return false;
        }
        self.sync_depth = 0;
        self.sync_started_ms = None;
        sink.end_synchronized_output();
        true
    }

    /// Returns the parser to its initial state.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Parses `bytes`, delivering operations to `sink`.
    pub fn feed(&mut self, bytes: &[u8], sink: &mut dyn VtSink) {
        let mut i = 0;
        while i < bytes.len() {
            match self.state {
                State::Ground => {
                    let rest = &bytes[i..];
                    if let Some(rel) = find_special(rest) {
                        if rel > 0 {
                            self.emit_ascii(&rest[..rel], sink);
                            i += rel;
                        }
                        if i >= bytes.len() {
                            break;
                        }
                        let b = bytes[i];
                        if (0xC2..=0xF4).contains(&b) {
                            let run = leading_utf8_run(&bytes[i..]);
                            if !run.is_empty() {
                                i += run.len();
                                self.emit_utf8_run(run, sink);
                                continue;
                            }
                        }
                        i += 1;
                        self.consume_ground_special(b, sink);
                    } else {
                        self.emit_ascii(rest, sink);
                        break;
                    }
                }
                State::Utf8 { need, acc, lo, hi } => {
                    let b = bytes[i];
                    i += 1;
                    if !(lo..=hi).contains(&b) {
                        // Ill-formed: one U+FFFD for the maximal subpart so far, then
                        // reprocess this byte so text, controls, ESC or a new lead survive.
                        self.state = State::Ground;
                        self.emit_print('\u{FFFD}', sink);
                        self.consume_ground_special(b, sink);
                        continue;
                    }
                    let acc = (acc << 6) | (b & 0x3F) as u32;
                    let need = need - 1;
                    if need == 0 {
                        self.state = State::Ground;
                        self.emit_print(char::from_u32(acc).unwrap_or('\u{FFFD}'), sink);
                    } else {
                        self.state = State::Utf8 {
                            need,
                            acc,
                            lo: 0x80,
                            hi: 0xBF,
                        };
                    }
                }
                State::Esc => {
                    let b = bytes[i];
                    i += 1;
                    self.consume_esc(b, sink);
                }
                State::EscIntermediate => {
                    let b = bytes[i];
                    i += 1;
                    if self.consume_c0_in_sequence(b, sink) {
                        // Executed (or aborted) without leaving the sequence.
                    } else if (0x20..=0x2F).contains(&b) {
                        self.push_inter(b);
                    } else {
                        self.flush_esc(b, sink);
                        self.state = State::Ground;
                    }
                }
                State::CsiEntry => {
                    let b = bytes[i];
                    i += 1;
                    self.consume_csi_entry(b, sink);
                }
                State::CsiParam => {
                    let b = bytes[i];
                    i += 1;
                    self.consume_csi_param(b, sink);
                }
                State::CsiIntermediate => {
                    let b = bytes[i];
                    i += 1;
                    self.consume_csi_intermediate(b, sink);
                }
                State::CsiIgnore => {
                    let b = bytes[i];
                    i += 1;
                    self.consume_csi_ignore(b, sink);
                }
                State::OscString => {
                    let rest = &bytes[i..];
                    if let Some(rel) = find_string_end(&self.osc, rest, true) {
                        append_control(&mut self.osc, &rest[..rel], &mut self.string_overflow);
                        let b = rest[rel];
                        i += rel + 1;
                        if b == 0x1B {
                            self.state = State::OscEsc;
                        } else {
                            // BEL or 8-bit ST.
                            let osc = std::mem::take(&mut self.osc);
                            if !self.string_overflow {
                                self.emit_osc(&osc, b == 0x07, sink);
                            }
                            self.state = State::Ground;
                        }
                    } else {
                        append_control(&mut self.osc, rest, &mut self.string_overflow);
                        break;
                    }
                }
                State::OscEsc => {
                    let b = bytes[i];
                    i += 1;
                    if b == b'\\' {
                        let osc = std::mem::take(&mut self.osc);
                        if !self.string_overflow {
                            self.emit_osc(&osc, false, sink);
                        }
                    } else {
                        self.osc.clear();
                    }
                    self.state = State::Ground;
                }
                State::ApcString => {
                    // Terminated by ST only (`ESC \` or 8-bit 0x9C); BEL is payload.
                    let rest = &bytes[i..];
                    if let Some(rel) = find_string_end(&self.apc, rest, false) {
                        append_control(&mut self.apc, &rest[..rel], &mut self.string_overflow);
                        i += rel + 1;
                        if rest[rel] == 0x9C {
                            let apc = std::mem::take(&mut self.apc);
                            if !self.string_overflow {
                                self.emit_apc(&apc, sink);
                            }
                            self.state = State::Ground;
                        } else {
                            self.state = State::ApcEsc;
                        }
                    } else {
                        append_control(&mut self.apc, rest, &mut self.string_overflow);
                        break;
                    }
                }
                State::ApcEsc => {
                    let b = bytes[i];
                    i += 1;
                    if b == b'\\' {
                        let apc = std::mem::take(&mut self.apc);
                        if !self.string_overflow {
                            self.emit_apc(&apc, sink);
                        }
                    } else {
                        self.apc.clear();
                    }
                    self.state = State::Ground;
                }
                State::DcsEntry => {
                    let b = bytes[i];
                    i += 1;
                    self.consume_dcs_header(b, sink);
                }
                State::DcsParam => {
                    let b = bytes[i];
                    i += 1;
                    self.consume_dcs_header(b, sink);
                }
                State::DcsIntermediate => {
                    let b = bytes[i];
                    i += 1;
                    self.consume_dcs_header(b, sink);
                }
                State::DcsIgnore => {
                    let rest = &bytes[i..];
                    match find_ignore_end(&[0; 3], rest) {
                        Some(rel) => {
                            let b = rest[rel];
                            i += rel + 1;
                            match b {
                                0x1B => self.state = State::DcsIgnoreEsc,
                                0x9C => {
                                    self.reset_params();
                                    self.state = State::Ground;
                                }
                                _ => {
                                    self.reset_params();
                                    self.emit_exec(b, sink);
                                    self.state = State::Ground;
                                }
                            }
                        }
                        None => break,
                    }
                }
                State::DcsIgnoreEsc => {
                    let b = bytes[i];
                    i += 1;
                    match b {
                        b'\\' | 0x9C => {
                            self.reset_params();
                            self.ignored = false;
                            self.state = State::Ground;
                        }
                        0x18 | 0x1A => {
                            self.reset_params();
                            self.ignored = false;
                            self.emit_exec(b, sink);
                            self.state = State::Ground;
                        }
                        0x1B => {}
                        _ => self.state = State::DcsIgnore,
                    }
                }
                State::DcsString => {
                    let rest = &bytes[i..];
                    if let Some(end) = find_string_end(&self.dcs, rest, false) {
                        append_control(&mut self.dcs, &rest[..end], &mut self.string_overflow);
                        let b = rest[end];
                        i += end + 1;
                        if b == 0x1B {
                            self.state = State::DcsEsc;
                        } else {
                            // 8-bit ST.
                            if !self.string_overflow && !self.ignored {
                                let payload = std::mem::take(&mut self.dcs);
                                sink.dcs(&payload);
                            } else {
                                self.dcs.clear();
                            }
                            self.ignored = false;
                            self.state = State::Ground;
                        }
                    } else {
                        append_control(&mut self.dcs, rest, &mut self.string_overflow);
                        break;
                    }
                }
                State::DcsEsc => {
                    let b = bytes[i];
                    i += 1;
                    if b == b'\\' && !self.string_overflow && !self.ignored {
                        let payload = std::mem::take(&mut self.dcs);
                        sink.dcs(&payload);
                    } else {
                        self.dcs.clear();
                    }
                    self.ignored = false;
                    self.state = State::Ground;
                }
                State::IgnoreString { tail } => {
                    let rest = &bytes[i..];
                    match find_ignore_end(&tail, rest) {
                        Some(rel) => {
                            let b = rest[rel];
                            i += rel + 1;
                            match b {
                                0x1B => self.state = State::IgnoreEsc,
                                0x9C => self.state = State::Ground,
                                _ => {
                                    self.emit_exec(b, sink);
                                    self.state = State::Ground;
                                }
                            }
                        }
                        None => {
                            self.state = State::IgnoreString {
                                tail: next_tail(tail, rest),
                            };
                            break;
                        }
                    }
                }
                State::IgnoreEsc => {
                    let b = bytes[i];
                    i += 1;
                    match b {
                        b'\\' | 0x9C => self.state = State::Ground,
                        0x18 | 0x1A => {
                            self.emit_exec(b, sink);
                            self.state = State::Ground;
                        }
                        0x1B => {}
                        _ => self.state = State::IgnoreString { tail: [0; 3] },
                    }
                }
            }
        }
    }
}
