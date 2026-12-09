use super::core::VtParser;
use super::scan::append_control;
use super::sink::VtSink;
use super::state::State;

impl VtParser {
    pub(super) fn push_inter(&mut self, b: u8) {
        if (self.ninter as usize) < self.intermediates.len() {
            self.intermediates[self.ninter as usize] = b;
            self.ninter += 1;
        } else {
            self.ignored = true;
        }
    }

    pub(super) fn consume_ground_special(&mut self, b: u8, sink: &mut dyn VtSink) {
        match b {
            0x1B => {
                self.reset_params();
                self.state = State::Esc;
            }
            0x9B => {
                self.reset_params();
                self.state = State::CsiEntry;
            }
            0x9D => {
                self.osc.clear();
                self.string_overflow = false;
                self.state = State::OscString;
            }
            0x00..=0x1A | 0x1C..=0x1F | 0x7F => self.emit_exec(b, sink),
            b if b >= 0x80 => self.start_utf8(b, sink),
            _ => self.emit_print(b as char, sink),
        }
    }

    pub(super) fn start_utf8(&mut self, b: u8, sink: &mut dyn VtSink) {
        // RFC 3629 §4: valid leads and the range of their first continuation byte,
        // which excludes overlongs (E0, F0), surrogates (ED) and > U+10FFFF (F4).
        let (need, acc, lo, hi) = match b {
            0xC2..=0xDF => (1, b & 0x1F, 0x80, 0xBF),
            0xE0 => (2, b & 0x0F, 0xA0, 0xBF),
            0xED => (2, b & 0x0F, 0x80, 0x9F),
            0xE1..=0xEF => (2, b & 0x0F, 0x80, 0xBF),
            0xF0 => (3, b & 0x07, 0x90, 0xBF),
            0xF4 => (3, b & 0x07, 0x80, 0x8F),
            0xF1..=0xF3 => (3, b & 0x07, 0x80, 0xBF),
            // C0/C1 (overlong), F5..=FF and stray continuation bytes.
            _ => {
                self.emit_print('\u{FFFD}', sink);
                return;
            }
        };
        self.state = State::Utf8 {
            need,
            acc: acc as u32,
            lo,
            hi,
        };
    }

    /// VT500 C0 handling shared by the escape and control-sequence states.
    /// Returns whether `b` was consumed: C0 controls execute without leaving
    /// the sequence, CAN/SUB execute and abort it, ESC restarts an escape and
    /// DEL is ignored.
    pub(super) fn consume_c0_in_sequence(&mut self, b: u8, sink: &mut dyn VtSink) -> bool {
        match b {
            0x18 | 0x1A => {
                self.reset_params();
                self.emit_exec(b, sink);
                self.state = State::Ground;
            }
            0x1B => {
                self.reset_params();
                self.state = State::Esc;
            }
            0x00..=0x17 | 0x19 | 0x1C..=0x1F => self.emit_exec(b, sink),
            0x7F => {}
            _ => return false,
        }
        true
    }

    pub(super) fn consume_esc(&mut self, b: u8, sink: &mut dyn VtSink) {
        if self.consume_c0_in_sequence(b, sink) {
            return;
        }
        match b {
            b'[' => {
                self.reset_params();
                self.state = State::CsiEntry;
            }
            b']' => {
                self.osc.clear();
                self.string_overflow = false;
                self.state = State::OscString;
            }
            b'_' => {
                self.apc.clear();
                self.string_overflow = false;
                self.state = State::ApcString;
            }
            b'P' => {
                self.reset_params();
                self.dcs.clear();
                self.string_overflow = false;
                self.state = State::DcsEntry;
            }
            b'^' | b'X' => self.state = State::IgnoreString { tail: [0; 3] },
            0x20..=0x2F => {
                self.push_inter(b);
                self.state = State::EscIntermediate;
            }
            _ => {
                self.flush_esc(b, sink);
                self.state = State::Ground;
            }
        }
    }

    pub(super) fn consume_csi_entry(&mut self, b: u8, sink: &mut dyn VtSink) {
        if self.consume_c0_in_sequence(b, sink) {
            return;
        }
        match b {
            b'0'..=b'9' => {
                self.push_param_digit(b);
                self.state = State::CsiParam;
            }
            b';' => {
                self.param_sep(false);
                self.state = State::CsiParam;
            }
            b':' => {
                self.param_sep(true);
                self.state = State::CsiParam;
            }
            b'<'..=b'?' => {
                self.push_inter(b);
                self.state = State::CsiParam;
            }
            0x20..=0x2F => self.csi_collect_intermediate(b),
            0x40..=0x7E => {
                self.flush_csi(b, sink);
                self.state = State::Ground;
            }
            _ => self.state = State::Ground,
        }
    }

    pub(super) fn consume_csi_param(&mut self, b: u8, sink: &mut dyn VtSink) {
        if self.consume_c0_in_sequence(b, sink) {
            return;
        }
        match b {
            b'0'..=b'9' => self.push_param_digit(b),
            b';' => self.param_sep(false),
            b':' => self.param_sep(true),
            // A private marker after the first parameter byte is malformed.
            b'<'..=b'?' => self.state = State::CsiIgnore,
            0x20..=0x2F => self.csi_collect_intermediate(b),
            0x40..=0x7E => {
                self.flush_csi(b, sink);
                self.state = State::Ground;
            }
            _ => self.state = State::Ground,
        }
    }

    pub(super) fn consume_csi_intermediate(&mut self, b: u8, sink: &mut dyn VtSink) {
        if self.consume_c0_in_sequence(b, sink) {
            return;
        }
        match b {
            0x20..=0x2F => self.csi_collect_intermediate(b),
            // Parameter bytes after an intermediate are malformed.
            0x30..=0x3F => self.state = State::CsiIgnore,
            0x40..=0x7E => {
                self.flush_csi(b, sink);
                self.state = State::Ground;
            }
            _ => self.state = State::Ground,
        }
    }

    pub(super) fn consume_csi_ignore(&mut self, b: u8, sink: &mut dyn VtSink) {
        if self.consume_c0_in_sequence(b, sink) {
            return;
        }
        match b {
            0x20..=0x3F => {}
            _ => {
                // Final byte (or a non-7-bit byte): drop the sequence undispatched.
                self.reset_params();
                self.state = State::Ground;
            }
        }
    }

    pub(super) fn csi_collect_intermediate(&mut self, b: u8) {
        self.push_inter(b);
        self.state = if self.ignored {
            State::CsiIgnore
        } else {
            State::CsiIntermediate
        };
    }

    /// `DcsEntry` / `DcsParam` / `DcsIntermediate`: the header bytes are kept
    /// raw in `self.dcs` so the sink receives header and payload together
    /// (`$qm`, `+q544e`), as before the header was validated.
    pub(super) fn consume_dcs_header(&mut self, b: u8, sink: &mut dyn VtSink) {
        let state = self.state;
        match b {
            0x18 | 0x1A => {
                self.reset_params();
                self.dcs.clear();
                self.emit_exec(b, sink);
                self.state = State::Ground;
            }
            0x1B => {
                // `ESC \` ends the (empty) string; any other byte aborts it.
                self.ignored = true;
                self.state = State::DcsEsc;
            }
            // 8-bit ST ends the header without dispatching.
            0x9C => {
                self.reset_params();
                self.dcs.clear();
                self.ignored = false;
                self.state = State::Ground;
            }
            // VT500: C0 and DEL are ignored while the header is collected.
            0x00..=0x1F | 0x7F => {}
            b'0'..=b'9' | b';' if state != State::DcsIntermediate => {
                append_control(&mut self.dcs, &[b], &mut self.string_overflow);
                self.state = State::DcsParam;
            }
            b'<'..=b'?' if state == State::DcsEntry => {
                self.push_inter(b);
                append_control(&mut self.dcs, &[b], &mut self.string_overflow);
                self.state = State::DcsParam;
            }
            0x20..=0x2F => {
                self.push_inter(b);
                append_control(&mut self.dcs, &[b], &mut self.string_overflow);
                self.state = State::DcsIntermediate;
                if self.ignored {
                    self.enter_dcs_ignore();
                }
            }
            0x40..=0x7E => {
                append_control(&mut self.dcs, &[b], &mut self.string_overflow);
                self.state = State::DcsString;
            }
            // `:`, a late private marker, a parameter after an intermediate,
            // or a non-7-bit byte.
            _ => self.enter_dcs_ignore(),
        }
    }

    pub(super) fn enter_dcs_ignore(&mut self) {
        self.dcs.clear();
        self.ignored = true;
        self.state = State::DcsIgnore;
    }
}
