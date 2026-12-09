use super::scan::is_sync_update;
use super::sink::VtSink;
use super::state::{MAX_PARAMS, State};

/// Incremental VT/ANSI parser.
pub struct VtParser {
    pub(super) state: State,
    pub(super) params: [i32; MAX_PARAMS],
    pub(super) nparams: u8,
    /// Bit `i` set ⇒ separator after `params[i]` was `:`.
    pub(super) colon_after: u16,
    pub(super) intermediates: [u8; 4],
    pub(super) ninter: u8,
    pub(super) osc: Vec<u8>,
    pub(super) apc: Vec<u8>,
    pub(super) dcs: Vec<u8>,
    pub(super) ignored: bool,
    pub(super) string_overflow: bool,
    /// DECSET 2026: ops apply live; presentation stays frozen until release.
    pub(super) sync_depth: u32,
    pub(super) sync_started_ms: Option<u64>,
    pub(super) now_ms: u64,
}

impl Default for VtParser {
    fn default() -> Self {
        Self::new()
    }
}

impl VtParser {
    /// Creates a parser in the ground state.
    pub fn new() -> Self {
        Self {
            state: State::Ground,
            params: [0; MAX_PARAMS],
            nparams: 0,
            colon_after: 0,
            intermediates: [0; 4],
            ninter: 0,
            osc: Vec::with_capacity(64),
            apc: Vec::with_capacity(64),
            dcs: Vec::with_capacity(64),
            ignored: false,
            string_overflow: false,
            sync_depth: 0,
            sync_started_ms: None,
            now_ms: 0,
        }
    }

    pub(super) fn emit_print(&mut self, c: char, sink: &mut dyn VtSink) {
        sink.print(c);
    }

    pub(super) fn emit_ascii(&mut self, bytes: &[u8], sink: &mut dyn VtSink) {
        sink.print_ascii(bytes);
    }

    pub(super) fn emit_utf8_run(&mut self, text: &str, sink: &mut dyn VtSink) {
        sink.print_utf8_run(text);
    }

    pub(super) fn emit_exec(&mut self, b: u8, sink: &mut dyn VtSink) {
        sink.execute(b);
    }

    pub(super) fn flush_csi(&mut self, action: u8, sink: &mut dyn VtSink) {
        if self.ignored {
            self.reset_params();
            return;
        }
        let p = self.params;
        let np = self.nparams as usize;
        let i = self.intermediates;
        let ni = self.ninter as usize;
        let seps = self.colon_after;
        self.emit_csi(&p[..np], &i[..ni], seps, action, sink);
    }

    pub(super) fn flush_esc(&mut self, byte: u8, sink: &mut dyn VtSink) {
        if self.ignored {
            self.reset_params();
            return;
        }
        let i = self.intermediates;
        let ni = self.ninter as usize;
        self.emit_esc(&i[..ni], byte, sink);
    }

    pub(super) fn emit_csi(
        &mut self,
        params: &[i32],
        inter: &[u8],
        colon_after: u16,
        action: u8,
        sink: &mut dyn VtSink,
    ) {
        if is_sync_update(params, inter, action) {
            // DECSET/DECRST can combine modes. Preserve their parameter order
            // on either side of the sync boundary instead of swallowing them.
            for param in params {
                if *param != 2026 {
                    self.emit_csi(std::slice::from_ref(param), inter, 0, action, sink);
                } else if action == b'h' {
                    if self.sync_depth == 0 {
                        sink.begin_synchronized_output();
                    }
                    self.sync_started_ms = Some(self.now_ms);
                    self.sync_depth = 1;
                } else {
                    self.finish(sink);
                }
            }
            return;
        }
        sink.csi_with_seps(params, colon_after, inter, action);
    }

    pub(super) fn emit_osc(&mut self, payload: &[u8], bel: bool, sink: &mut dyn VtSink) {
        sink.osc_terminated(payload, bel);
    }

    pub(super) fn emit_esc(&mut self, inter: &[u8], byte: u8, sink: &mut dyn VtSink) {
        sink.esc(inter, byte);
    }

    pub(super) fn emit_apc(&mut self, payload: &[u8], sink: &mut dyn VtSink) {
        sink.apc(payload);
    }

    pub(super) fn reset_params(&mut self) {
        self.params = [0; MAX_PARAMS];
        self.nparams = 0;
        self.colon_after = 0;
        self.intermediates = [0; 4];
        self.ninter = 0;
        self.ignored = false;
    }

    pub(super) fn push_param_digit(&mut self, d: u8) {
        if self.nparams == 0 {
            self.nparams = 1;
        }
        let i = (self.nparams as usize).saturating_sub(1);
        if i < MAX_PARAMS {
            let v = self.params[i]
                .saturating_mul(10)
                .saturating_add((d - b'0') as i32);
            self.params[i] = v;
        }
    }

    pub(super) fn param_sep(&mut self, colon: bool) {
        if (self.nparams as usize) < MAX_PARAMS {
            if self.nparams == 0 {
                self.nparams = 2;
                self.params[0] = 0;
                self.params[1] = 0;
                if colon {
                    self.colon_after |= 1;
                }
            } else {
                if colon {
                    self.colon_after |= 1 << (self.nparams - 1);
                }
                self.nparams += 1;
            }
        }
    }
}
