/// Receives parsed operations. Implemented by [`crate::Scrollback`].
pub trait VtSink {
    /// Prints one character.
    fn print(&mut self, c: char);
    /// Prints a run of ASCII bytes.
    fn print_ascii(&mut self, bytes: &[u8]);
    /// Prints a run of well-formed, non-ASCII UTF-8 text decoded in ground
    /// state. The default prints each character through [`Self::print`].
    fn print_utf8_run(&mut self, text: &str) {
        for c in text.chars() {
            self.print(c);
        }
    }
    /// Executes a C0 or C1 control byte.
    fn execute(&mut self, byte: u8);
    /// Handles a control sequence (CSI).
    fn csi(&mut self, params: &[i32], intermediates: &[u8], action: u8);
    /// CSI with colon-separator bitmask: bit `i` is set when the separator
    /// after `params[i]` was `:`. Default drops seps and calls [`Self::csi`].
    fn csi_with_seps(
        &mut self,
        params: &[i32],
        colon_after: u16,
        intermediates: &[u8],
        action: u8,
    ) {
        let _ = colon_after;
        self.csi(params, intermediates, action);
    }
    /// Handles an operating system command (OSC).
    fn osc(&mut self, payload: &[u8]);
    /// Handles an OSC along with whether BEL terminated it. Defaults to [`Self::osc`].
    fn osc_terminated(&mut self, payload: &[u8], _bel: bool) {
        self.osc(payload);
    }
    /// Handles a device control string (DCS). The default ignores it.
    fn dcs(&mut self, _payload: &[u8]) {}
    /// Handles an escape sequence.
    fn esc(&mut self, intermediates: &[u8], byte: u8);
    /// APC / Kitty graphics (`ESC _ … ST`). Default ignores the payload.
    fn apc(&mut self, payload: &[u8]) {
        let _ = payload;
    }
    /// DECSET 2026: freeze the published snapshot. Ops keep applying live.
    fn begin_synchronized_output(&mut self) {}
    /// DECRST 2026 / deadline / resize / EOF: publish the live grid.
    fn end_synchronized_output(&mut self) {}
}
