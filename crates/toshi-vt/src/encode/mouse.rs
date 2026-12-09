//! Mouse, focus, size and DECRPM mode reports.

use crate::{MAX_MOUSE_WHEEL_STEPS, MouseButton, MouseEvent, MouseEventKind, MouseTracking};

/// Largest cell coordinate (zero-based, exclusive) the legacy X10 encoding can carry.
const X10_LIMIT: u16 = 223;

/// Encode a mouse event as the report the application asked for.
///
/// * `mode` filters which events are reported: `Off` reports nothing, `PressRelease`
///   reports buttons and wheel, `ButtonMotion` adds motion with a button held and
///   `AnyMotion` adds all motion.
/// * `sgr` selects SGR 1006 (`ESC [ < b ; x ; y M|m`); otherwise the legacy X10
///   form (`ESC [ M b x y`) is used, which cannot address cells at column or row 223
///   and beyond and releases without naming the button.
/// * `sgr_pixels` selects SGR-Pixels 1016: the SGR form carrying `pixel_pos`
///   exactly as given. Without a pixel position it falls back to cell coordinates.
///
/// A wheel event produces one report per step, vertical then horizontal.
/// Returns `None` when nothing is reported, including a wheel magnitude above
/// [`MAX_MOUSE_WHEEL_STEPS`].
pub fn encode_mouse(
    ev: &MouseEvent,
    mode: MouseTracking,
    sgr: bool,
    sgr_pixels: bool,
    pixel_pos: Option<(u32, u32)>,
) -> Option<Vec<u8>> {
    if mode == MouseTracking::Off {
        return None;
    }
    let button = |b: MouseButton| match b {
        MouseButton::Left => 0u8,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let position = match (sgr_pixels, pixel_pos) {
        (true, Some((x, y))) => (x, y),
        _ => (u32::from(ev.col) + 1, u32::from(ev.row) + 1),
    };
    let sgr_format = sgr || sgr_pixels;
    let modifiers =
        (u8::from(ev.mods.shift) * 4) | (u8::from(ev.mods.alt) * 8) | (u8::from(ev.mods.ctrl) * 16);
    let mut out = Vec::new();
    let mut report = |code: u8, release: bool| {
        let code = code | modifiers;
        if sgr_format {
            out.extend_from_slice(
                format!(
                    "\x1b[<{code};{};{}{}",
                    position.0,
                    position.1,
                    if release { 'm' } else { 'M' }
                )
                .as_bytes(),
            );
        } else if ev.col < X10_LIMIT && ev.row < X10_LIMIT {
            let code = if release { (code & !3) | 3 } else { code };
            out.extend_from_slice(&[
                0x1b,
                b'[',
                b'M',
                code + 32,
                ev.col as u8 + 33,
                ev.row as u8 + 33,
            ]);
        }
    };
    match ev.kind {
        MouseEventKind::Press(b) => report(button(b), false),
        MouseEventKind::Release(b) => report(button(b), true),
        MouseEventKind::Move { held } => {
            if mode == MouseTracking::AnyMotion
                || (mode == MouseTracking::ButtonMotion && held.is_some())
            {
                report(32 + held.map(button).unwrap_or(3), false);
            }
        }
        MouseEventKind::Wheel {
            horizontal,
            vertical,
        } => {
            if horizontal.unsigned_abs() > MAX_MOUSE_WHEEL_STEPS
                || vertical.unsigned_abs() > MAX_MOUSE_WHEEL_STEPS
            {
                return None;
            }
            for _ in 0..vertical.unsigned_abs() {
                report(if vertical > 0 { 64 } else { 65 }, false);
            }
            for _ in 0..horizontal.unsigned_abs() {
                report(if horizontal > 0 { 67 } else { 66 }, false);
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Focus-reporting sequence (mode 1004): `CSI I` for focus in, `CSI O` for out.
pub fn encode_focus(focused: bool) -> &'static [u8] {
    if focused { b"\x1b[I" } else { b"\x1b[O" }
}

/// In-band size report (mode 2048):
/// `CSI 48 ; rows ; cols ; height_px ; width_px t`.
pub fn encode_size_report(rows: u16, cols: u16, height_px: u32, width_px: u32) -> Vec<u8> {
    format!("\x1b[48;{rows};{cols};{height_px};{width_px}t").into_bytes()
}

/// DECRPM mode report: `CSI ? mode ; status $ y` for a private (DEC) mode,
/// `CSI mode ; status $ y` for an ANSI mode. `status` is 0 unknown, 1 set,
/// 2 reset, 3 permanently set, 4 permanently reset.
pub fn encode_decrpm(mode: u16, private: bool, status: u8) -> Vec<u8> {
    let marker = if private { "?" } else { "" };
    format!("\x1b[{marker}{mode};{status}$y").into_bytes()
}
