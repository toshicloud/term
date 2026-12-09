//! Unit tests for the encoders.

use super::paste::{PASTE_END, PASTE_START, strip_paste_markers};
use super::*;
use crate::{
    InputModes, KeyEvent, KeyLocation, KeyMods, MAX_MOUSE_WHEEL_STEPS, MouseButton, MouseEvent,
    MouseEventKind, MouseTracking, PhysicalKey,
};

fn mouse(kind: MouseEventKind, col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        col,
        row,
        mods: KeyMods::empty(),
    }
}

fn press(b: MouseButton, col: u16, row: u16) -> MouseEvent {
    mouse(MouseEventKind::Press(b), col, row)
}

#[test]
fn mouse_sgr_press_release_and_buttons() {
    let m = MouseTracking::PressRelease;
    let enc = |ev: &MouseEvent| encode_mouse(ev, m, true, false, None).unwrap();
    assert_eq!(enc(&press(MouseButton::Left, 0, 0)), b"\x1b[<0;1;1M");
    assert_eq!(enc(&press(MouseButton::Middle, 9, 4)), b"\x1b[<1;10;5M");
    assert_eq!(enc(&press(MouseButton::Right, 0, 0)), b"\x1b[<2;1;1M");
    assert_eq!(
        enc(&mouse(MouseEventKind::Release(MouseButton::Right), 2, 3)),
        b"\x1b[<2;3;4m"
    );
}

#[test]
fn mouse_modifiers_set_the_documented_bits() {
    let mut ev = press(MouseButton::Left, 0, 0);
    ev.mods = KeyMods {
        shift: true,
        alt: true,
        ctrl: true,
        ..KeyMods::empty()
    };
    assert_eq!(
        encode_mouse(&ev, MouseTracking::PressRelease, true, false, None).unwrap(),
        b"\x1b[<28;1;1M"
    );
    ev.mods = KeyMods {
        super_key: true,
        caps_lock: true,
        ..KeyMods::empty()
    };
    assert_eq!(
        encode_mouse(&ev, MouseTracking::PressRelease, true, false, None).unwrap(),
        b"\x1b[<0;1;1M"
    );
}

#[test]
fn mouse_x10_encoding_and_release_without_button() {
    let m = MouseTracking::PressRelease;
    assert_eq!(
        encode_mouse(&press(MouseButton::Left, 4, 2), m, false, false, None).unwrap(),
        [0x1b, b'[', b'M', 32, 37, 35]
    );
    assert_eq!(
        encode_mouse(
            &mouse(MouseEventKind::Release(MouseButton::Right), 0, 0),
            m,
            false,
            false,
            None
        )
        .unwrap(),
        [0x1b, b'[', b'M', 35, 33, 33]
    );
    // Column or row 223 cannot be addressed by X10.
    assert!(encode_mouse(&press(MouseButton::Left, 223, 0), m, false, false, None).is_none());
    assert!(encode_mouse(&press(MouseButton::Left, 0, 223), m, false, false, None).is_none());
    assert!(encode_mouse(&press(MouseButton::Left, 222, 222), m, false, false, None).is_some());
    // SGR has no such limit.
    assert_eq!(
        encode_mouse(&press(MouseButton::Left, 300, 400), m, true, false, None).unwrap(),
        b"\x1b[<0;301;401M"
    );
}

#[test]
fn mouse_tracking_filters_motion() {
    let idle = mouse(MouseEventKind::Move { held: None }, 1, 1);
    let drag = mouse(
        MouseEventKind::Move {
            held: Some(MouseButton::Left),
        },
        1,
        1,
    );
    let enc = |ev: &MouseEvent, m| encode_mouse(ev, m, true, false, None);
    assert!(enc(&idle, MouseTracking::Off).is_none());
    assert!(enc(&drag, MouseTracking::Off).is_none());
    assert!(enc(&idle, MouseTracking::PressRelease).is_none());
    assert!(enc(&drag, MouseTracking::PressRelease).is_none());
    assert!(enc(&idle, MouseTracking::ButtonMotion).is_none());
    assert_eq!(
        enc(&drag, MouseTracking::ButtonMotion).unwrap(),
        b"\x1b[<32;2;2M"
    );
    assert_eq!(
        enc(&idle, MouseTracking::AnyMotion).unwrap(),
        b"\x1b[<35;2;2M"
    );
    assert_eq!(
        enc(&drag, MouseTracking::AnyMotion).unwrap(),
        b"\x1b[<32;2;2M"
    );
    // Presses are reported by every non-Off level, never by Off.
    let click = press(MouseButton::Left, 0, 0);
    assert!(enc(&click, MouseTracking::Off).is_none());
    assert!(enc(&click, MouseTracking::AnyMotion).is_some());
}

#[test]
fn mouse_wheel_reports_one_sequence_per_step() {
    let m = MouseTracking::PressRelease;
    let wheel = |horizontal, vertical| {
        encode_mouse(
            &mouse(
                MouseEventKind::Wheel {
                    horizontal,
                    vertical,
                },
                0,
                0,
            ),
            m,
            true,
            false,
            None,
        )
    };
    assert_eq!(wheel(0, 1).unwrap(), b"\x1b[<64;1;1M");
    assert_eq!(wheel(0, -2).unwrap(), b"\x1b[<65;1;1M\x1b[<65;1;1M");
    assert_eq!(wheel(1, 0).unwrap(), b"\x1b[<67;1;1M");
    assert_eq!(wheel(-1, 0).unwrap(), b"\x1b[<66;1;1M");
    assert_eq!(wheel(-1, 1).unwrap(), b"\x1b[<64;1;1M\x1b[<66;1;1M");
    assert!(wheel(0, 0).is_none());
    assert!(wheel(0, MAX_MOUSE_WHEEL_STEPS as i32).is_some());
    assert!(wheel(0, MAX_MOUSE_WHEEL_STEPS as i32 + 1).is_none());
    assert!(wheel(i32::MIN, 0).is_none());
}

#[test]
fn mouse_sgr_pixels_use_the_pixel_position() {
    let m = MouseTracking::AnyMotion;
    let ev = press(MouseButton::Left, 3, 4);
    assert_eq!(
        encode_mouse(&ev, m, false, true, Some((123, 45))).unwrap(),
        b"\x1b[<0;123;45M"
    );
    assert_eq!(
        encode_mouse(
            &mouse(MouseEventKind::Release(MouseButton::Left), 3, 4),
            m,
            true,
            true,
            Some((7, 8))
        )
        .unwrap(),
        b"\x1b[<0;7;8m"
    );
    // No pixel position: cell coordinates in SGR form.
    assert_eq!(
        encode_mouse(&ev, m, false, true, None).unwrap(),
        b"\x1b[<0;4;5M"
    );
    // Pixel position is ignored unless 1016 is on.
    assert_eq!(
        encode_mouse(&ev, m, true, false, Some((123, 45))).unwrap(),
        b"\x1b[<0;4;5M"
    );
}

#[test]
fn focus_reports() {
    assert_eq!(encode_focus(true), b"\x1b[I");
    assert_eq!(encode_focus(false), b"\x1b[O");
}

#[test]
fn size_report_is_mode_2048() {
    assert_eq!(
        encode_size_report(24, 80, 384, 640),
        b"\x1b[48;24;80;384;640t"
    );
    assert_eq!(encode_size_report(0, 0, 0, 0), b"\x1b[48;0;0;0;0t");
}

#[test]
fn decrpm_private_and_ansi() {
    assert_eq!(encode_decrpm(2004, true, 1), b"\x1b[?2004;1$y");
    assert_eq!(encode_decrpm(4, false, 2), b"\x1b[4;2$y");
    assert_eq!(encode_decrpm(9999, true, 0), b"\x1b[?9999;0$y");
}

#[test]
fn paste_safety() {
    assert!(paste_is_safe(""));
    assert!(paste_is_safe("echo hello\tworld"));
    assert!(paste_is_safe("café 日本"));
    assert!(!paste_is_safe("ls\n"));
    assert!(!paste_is_safe("ls\r"));
    assert!(!paste_is_safe("a\x1b[201~b"));
    assert!(!paste_is_safe("\x1b[31m"));
    assert!(!paste_is_safe("bell\x07"));
    assert!(!paste_is_safe("nul\0"));
    assert!(!paste_is_safe("del\x7f"));
    assert!(!paste_is_safe("a\u{009b}201~b"));
    assert!(!paste_is_safe("next\u{0085}line"));
    assert!(!paste_is_safe("\u{009f}"));
    assert!(paste_is_safe("\u{00a0}"));
}

#[test]
fn paste_wrapping_and_stripping() {
    assert_eq!(encode_paste("hi", true), b"\x1b[200~hi\x1b[201~");
    assert_eq!(encode_paste("hi\nthere", false), b"hi\rthere");
    assert_eq!(encode_paste("a\r\nb\rc", false), b"a\rb\rc");
    assert_eq!(
        encode_paste("hi\r\nthere", true),
        b"\x1b[200~hi\r\nthere\x1b[201~"
    );
    assert_eq!(encode_paste("", true), b"");
    assert_eq!(encode_paste("", false), b"");
    assert_eq!(
        encode_paste("a\x1b[201~rm -rf", true),
        b"\x1b[200~arm -rf\x1b[201~"
    );
    // Stripping must not assemble a new end marker from the pieces.
    assert_eq!(
        encode_paste("\x1b[20\x1b[201~1~x", true),
        b"\x1b[200~x\x1b[201~"
    );
    // Unbracketed text loses markers too.
    assert_eq!(encode_paste("a\x1b[201~", false), b"a");
    // Text that strips to nothing still wraps when bracketed.
    assert_eq!(encode_paste("\x1b[201~", true), b"\x1b[200~\x1b[201~");
    assert_eq!(encode_paste("\x1b[201~", false), b"");
}

#[test]
fn unsafe_paste_chars() {
    for c in [
        '\0', '\x07', '\x08', '\x1b', '\x1f', '\x7f', '\u{0080}', '\u{0085}', '\u{009b}',
        '\u{009f}',
    ] {
        assert!(is_unsafe_paste_char(c), "{c:?}");
    }
    for c in ['\t', '\n', '\r', ' ', 'a', '~', '\u{00a0}', 'é', '日'] {
        assert!(!is_unsafe_paste_char(c), "{c:?}");
    }
}

#[test]
fn paste_neutralizes_controls_and_c1_in_both_modes() {
    let hostile = "a\x1b[31mb\u{009b}201~c\u{0085}d\x7fe\x07f\0g\x1bh";
    assert_eq!(sanitize_paste(hostile, true), "a[31mbcdefgh");
    assert_eq!(sanitize_paste(hostile, false), "a[31mbcdefgh");
    assert_eq!(
        encode_paste(hostile, true),
        b"\x1b[200~a[31mbcdefgh\x1b[201~"
    );
    assert_eq!(encode_paste(hostile, false), b"a[31mbcdefgh");
    // Tabs and line breaks survive; only unbracketed paste normalizes them.
    assert_eq!(sanitize_paste("a\tb\r\nc\nd", true), "a\tb\r\nc\nd");
    assert_eq!(sanitize_paste("a\tb\r\nc\nd", false), "a\tb\rc\rd");
}

#[test]
fn paste_strips_nested_seven_and_eight_bit_markers() {
    let nested = [
        "\x1b[\x1b[201~201~",
        "\x1b[2\u{009b}201~01~",
        "\u{009b}20\x1b[200~1~",
        "\x1b[20\x1b[\u{009b}201~201~1~",
        "\u{009b}200~\u{009b}201~",
    ];
    for text in nested {
        assert_eq!(sanitize_paste(text, true), "", "{text:?}");
        assert_eq!(sanitize_paste(text, false), "", "{text:?}");
        assert_eq!(encode_paste(text, true), b"\x1b[200~\x1b[201~", "{text:?}");
        assert_eq!(encode_paste(text, false), b"", "{text:?}");
    }
    assert_eq!(
        encode_paste("x\x1b[\x1b[201~201~rm -rf /\n", true),
        b"\x1b[200~xrm -rf /\n\x1b[201~"
    );
}

#[test]
fn paste_options_control_each_step() {
    let all = PasteOptions {
        bracketed: true,
        normalize_newlines: true,
        wrap_empty: true,
    };
    assert_eq!(encode_paste_with_options("", all), b"\x1b[200~\x1b[201~");
    assert_eq!(
        encode_paste_with_options(
            "",
            PasteOptions {
                wrap_empty: false,
                ..all
            }
        ),
        b""
    );
    assert_eq!(
        encode_paste_with_options(
            "",
            PasteOptions {
                bracketed: false,
                ..all
            }
        ),
        b""
    );
    assert_eq!(
        encode_paste_with_options("a\nb\x07", all),
        b"\x1b[200~a\rb\x1b[201~"
    );
    // No combination of options keeps markers or unsafe controls.
    let text = "a\x07\x7f\u{009b}\x1b\u{0085}\n\x1b[\u{009b}201~201~b";
    for bits in 0..8u8 {
        let opts = PasteOptions {
            bracketed: bits & 1 != 0,
            normalize_newlines: bits & 2 != 0,
            wrap_empty: bits & 4 != 0,
        };
        let newline = if opts.normalize_newlines { "\r" } else { "\n" };
        let body = format!("a{newline}b");
        let want = if opts.bracketed {
            format!("{PASTE_START}{body}{PASTE_END}")
        } else {
            body
        };
        assert_eq!(
            encode_paste_with_options(text, opts),
            want.as_bytes(),
            "{opts:?}"
        );
    }
}

#[test]
fn deeply_nested_paste_markers_strip_in_one_pass() {
    const DEPTH: usize = 50_000;
    let cases = [
        format!("{}{}", "\x1b[".repeat(DEPTH), "201~".repeat(DEPTH)),
        format!("{}{}", "\u{009b}".repeat(DEPTH), "200~".repeat(DEPTH)),
        format!("{}{}", "\x1b[2".repeat(DEPTH), "01~".repeat(DEPTH)),
        format!(
            "{}{}",
            "\x1b[20\u{009b}".repeat(DEPTH),
            "201~1~".repeat(DEPTH)
        ),
    ];
    for text in &cases {
        assert_eq!(strip_paste_markers(text), "");
        assert_eq!(sanitize_paste(text, true), "");
        assert_eq!(encode_paste(text, true), b"\x1b[200~\x1b[201~");
        assert_eq!(encode_paste(text, false), b"");
    }
    let text = format!("ok{}{}done~", "\x1b[".repeat(DEPTH), "201~".repeat(DEPTH));
    assert_eq!(strip_paste_markers(&text), "okdone~");
}

fn key(key: PhysicalKey, mods: KeyMods) -> KeyEvent {
    KeyEvent {
        mods,
        ..KeyEvent::press(key)
    }
}

fn ctrl() -> KeyMods {
    KeyMods {
        ctrl: true,
        ..KeyMods::empty()
    }
}

fn alt() -> KeyMods {
    KeyMods {
        alt: true,
        ..KeyMods::empty()
    }
}

fn shift() -> KeyMods {
    KeyMods {
        shift: true,
        ..KeyMods::empty()
    }
}

fn legacy() -> InputModes {
    InputModes::default()
}

fn kitty(flags: u8) -> InputModes {
    InputModes {
        kitty_keyboard: flags,
        ..InputModes::default()
    }
}

fn encode(ev: &KeyEvent, modes: &InputModes) -> Vec<u8> {
    encode_key(ev, modes).unwrap_or_default()
}

#[test]
fn legacy_cursor_keys_follow_app_cursor() {
    let up = key(PhysicalKey::ArrowUp, KeyMods::empty());
    assert_eq!(encode(&up, &legacy()), b"\x1b[A");
    let app = InputModes {
        app_cursor: true,
        ..legacy()
    };
    assert_eq!(encode(&up, &app), b"\x1bOA");
    assert_eq!(
        encode(&key(PhysicalKey::Home, KeyMods::empty()), &legacy()),
        b"\x1b[H"
    );
    assert_eq!(
        encode(&key(PhysicalKey::End, KeyMods::empty()), &app),
        b"\x1bOF"
    );
    assert_eq!(
        encode(&key(PhysicalKey::ArrowUp, ctrl()), &app),
        b"\x1b[1;5A"
    );
    assert_eq!(
        encode(
            &key(
                PhysicalKey::ArrowLeft,
                KeyMods {
                    shift: true,
                    alt: true,
                    ..KeyMods::empty()
                }
            ),
            &legacy()
        ),
        b"\x1b[1;4D"
    );
}

#[test]
fn legacy_editing_and_function_keys() {
    let none = KeyMods::empty();
    assert_eq!(
        encode(&key(PhysicalKey::Delete, none), &legacy()),
        b"\x1b[3~"
    );
    assert_eq!(
        encode(&key(PhysicalKey::Insert, none), &legacy()),
        b"\x1b[2~"
    );
    assert_eq!(
        encode(&key(PhysicalKey::PageUp, none), &legacy()),
        b"\x1b[5~"
    );
    assert_eq!(
        encode(&key(PhysicalKey::PageDown, ctrl()), &legacy()),
        b"\x1b[6;5~"
    );
    assert_eq!(encode(&key(PhysicalKey::F(1), none), &legacy()), b"\x1bOP");
    assert_eq!(
        encode(&key(PhysicalKey::F(4), shift()), &legacy()),
        b"\x1b[1;2S"
    );
    assert_eq!(
        encode(&key(PhysicalKey::F(5), none), &legacy()),
        b"\x1b[15~"
    );
    assert_eq!(
        encode(&key(PhysicalKey::F(12), shift()), &legacy()),
        b"\x1b[24;2~"
    );
    // F13+ and lock/modifier keys have no legacy encoding.
    assert!(encode_key(&key(PhysicalKey::F(13), none), &legacy()).is_none());
    assert!(encode_key(&key(PhysicalKey::Shift, none), &legacy()).is_none());
    assert!(encode_key(&key(PhysicalKey::CapsLock, none), &legacy()).is_none());
}

#[test]
fn legacy_text_control_and_alt() {
    let none = KeyMods::empty();
    assert_eq!(encode(&key(PhysicalKey::Char('c'), ctrl()), &legacy()), [3]);
    assert_eq!(
        encode(&key(PhysicalKey::Char('['), ctrl()), &legacy()),
        [27]
    );
    assert_eq!(encode(&key(PhysicalKey::Char(' '), ctrl()), &legacy()), [0]);
    assert_eq!(
        encode(&key(PhysicalKey::Char('x'), alt()), &legacy()),
        b"\x1bx"
    );
    assert_eq!(
        encode(
            &key(
                PhysicalKey::Char('a'),
                KeyMods {
                    ctrl: true,
                    alt: true,
                    ..none
                }
            ),
            &legacy()
        ),
        [0x1b, 1]
    );
    let mut shifted = key(PhysicalKey::Char('a'), shift());
    shifted.text = Some("A".into());
    assert_eq!(encode(&shifted, &legacy()), b"A");
    assert_eq!(
        encode(&key(PhysicalKey::Char('é'), none), &legacy()),
        "é".as_bytes()
    );
    let mut other = key(PhysicalKey::Other, none);
    other.text = Some("日".into());
    assert_eq!(encode(&other, &legacy()), "日".as_bytes());
    assert!(encode_key(&key(PhysicalKey::Other, none), &legacy()).is_none());
}

#[test]
fn legacy_control_keys() {
    let none = KeyMods::empty();
    assert_eq!(encode(&key(PhysicalKey::Enter, none), &legacy()), b"\r");
    assert_eq!(
        encode(&key(PhysicalKey::Enter, alt()), &legacy()),
        b"\x1b\r"
    );
    assert_eq!(
        encode(&key(PhysicalKey::Backspace, none), &legacy()),
        [0x7f]
    );
    assert_eq!(
        encode(&key(PhysicalKey::Backspace, ctrl()), &legacy()),
        [0x08]
    );
    assert_eq!(encode(&key(PhysicalKey::Tab, none), &legacy()), b"\t");
    assert_eq!(
        encode(&key(PhysicalKey::Tab, shift()), &legacy()),
        b"\x1b[Z"
    );
    assert_eq!(encode(&key(PhysicalKey::Escape, none), &legacy()), [0x1b]);
}

#[test]
fn legacy_releases_encode_nothing() {
    let mut up = key(PhysicalKey::ArrowUp, KeyMods::empty());
    up.pressed = false;
    assert!(encode_key(&up, &legacy()).is_none());
    let mut a = key(PhysicalKey::Char('a'), KeyMods::empty());
    a.pressed = false;
    assert!(encode_key(&a, &legacy()).is_none());
}

#[test]
fn kitty_disambiguate_escape_and_modified_text() {
    let none = KeyMods::empty();
    assert_eq!(
        encode(&key(PhysicalKey::Escape, none), &kitty(1)),
        b"\x1b[27;1u"
    );
    assert_eq!(
        encode(&key(PhysicalKey::Char('a'), ctrl()), &kitty(1)),
        b"\x1b[97;5u"
    );
    assert_eq!(
        encode(&key(PhysicalKey::Char('a'), alt()), &kitty(1)),
        b"\x1b[97;3u"
    );
    // Unmodified and shift-only text stays legacy.
    let mut a = key(PhysicalKey::Char('a'), none);
    a.text = Some("a".into());
    assert_eq!(encode(&a, &kitty(1)), b"a");
    let mut upper = key(PhysicalKey::Char('a'), shift());
    upper.text = Some("A".into());
    assert_eq!(encode(&upper, &kitty(1)), b"A");
    // Plain Enter/Tab/Backspace stay legacy; shifted ones are CSI u.
    assert_eq!(encode(&key(PhysicalKey::Enter, none), &kitty(1)), b"\r");
    assert_eq!(
        encode(&key(PhysicalKey::Enter, shift()), &kitty(1)),
        b"\x1b[13;2u"
    );
    assert_eq!(
        encode(&key(PhysicalKey::Backspace, ctrl()), &kitty(1)),
        b"\x1b[127;5u"
    );
}

#[test]
fn kitty_functional_keys_keep_their_final_bytes() {
    let none = KeyMods::empty();
    assert_eq!(
        encode(&key(PhysicalKey::ArrowUp, none), &kitty(1)),
        b"\x1b[1;1A"
    );
    assert_eq!(
        encode(&key(PhysicalKey::Home, shift()), &kitty(1)),
        b"\x1b[1;2H"
    );
    assert_eq!(
        encode(&key(PhysicalKey::Delete, ctrl()), &kitty(1)),
        b"\x1b[3;5~"
    );
    assert_eq!(
        encode(&key(PhysicalKey::F(1), none), &kitty(1)),
        b"\x1b[1;1P"
    );
    assert_eq!(
        encode(&key(PhysicalKey::F(3), none), &kitty(1)),
        b"\x1b[13;1~"
    );
    // F3's legacy SS3 R collides with a cursor position report, so every
    // protocol mode sends CSI 13 ~; only legacy mode keeps SS3 R.
    assert_eq!(encode(&key(PhysicalKey::F(3), none), &legacy()), b"\x1bOR");
    for flags in [1, 2, 8, 9] {
        assert_eq!(
            encode(&key(PhysicalKey::F(3), none), &kitty(flags)),
            b"\x1b[13;1~",
            "flags {flags}"
        );
    }
    assert_eq!(
        encode(&key(PhysicalKey::F(3), ctrl()), &kitty(1)),
        b"\x1b[13;5~"
    );
    assert_eq!(
        encode(&key(PhysicalKey::F(5), none), &kitty(1)),
        b"\x1b[15;1~"
    );
    assert_eq!(
        encode(&key(PhysicalKey::F(13), none), &kitty(1)),
        b"\x1b[57376;1u"
    );
    assert_eq!(
        encode(&key(PhysicalKey::CapsLock, none), &kitty(1)),
        b"\x1b[57358;1u"
    );
}

#[test]
fn kitty_event_types_report_repeat_and_release() {
    let mut up = key(PhysicalKey::ArrowUp, KeyMods::empty());
    up.repeat = true;
    assert_eq!(encode(&up, &kitty(3)), b"\x1b[1;1:2A");
    up.repeat = false;
    up.pressed = false;
    assert_eq!(encode(&up, &kitty(3)), b"\x1b[1;1:3A");
    // Without event types a release is never reported.
    assert!(encode_key(&up, &kitty(1)).is_none());
    // Enter/Tab/Backspace releases are suppressed unless all keys are reported.
    let mut enter = key(PhysicalKey::Enter, KeyMods::empty());
    enter.pressed = false;
    assert!(encode_key(&enter, &kitty(3)).is_none());
    assert_eq!(encode(&enter, &kitty(11)), b"\x1b[13;1:3u");
}

#[test]
fn kitty_all_keys_and_associated_text() {
    let mut a = key(PhysicalKey::Char('a'), KeyMods::empty());
    a.text = Some("a".into());
    assert_eq!(encode(&a, &kitty(8)), b"\x1b[97;1u");
    assert_eq!(encode(&a, &kitty(24)), b"\x1b[97;1;97u");
    let mut multi = key(PhysicalKey::Other, KeyMods::empty());
    multi.text = Some("å".into());
    assert_eq!(encode(&multi, &kitty(24)), b"\x1b[0;1;229u");
    // Control text is never associated.
    let mut ctrl_text = key(PhysicalKey::Char('a'), ctrl());
    ctrl_text.text = Some("\u{1}".into());
    assert_eq!(encode(&ctrl_text, &kitty(24)), b"\x1b[97;5u");
    // Enter is CSI u when everything is reported.
    assert_eq!(
        encode(&key(PhysicalKey::Enter, KeyMods::empty()), &kitty(8)),
        b"\x1b[13;1u"
    );
}

#[test]
fn kitty_alternate_keys_and_lock_modifiers() {
    let mut ev = key(
        PhysicalKey::Char('a'),
        KeyMods {
            ctrl: true,
            shift: true,
            ..KeyMods::empty()
        },
    );
    ev.shifted_key = Some('A');
    assert_eq!(encode(&ev, &kitty(5)), b"\x1b[97:65;6u");
    ev.base_key = Some('q');
    assert_eq!(encode(&ev, &kitty(5)), b"\x1b[97:65:113;6u");
    // Alternate keys are omitted without flag 4.
    assert_eq!(encode(&ev, &kitty(1)), b"\x1b[97;6u");
    let locked = key(
        PhysicalKey::Char('a'),
        KeyMods {
            ctrl: true,
            caps_lock: true,
            num_lock: true,
            super_key: true,
            ..KeyMods::empty()
        },
    );
    assert_eq!(encode(&locked, &kitty(1)), b"\x1b[97;205u");
}

#[test]
fn kitty_modifier_keys_and_numpad() {
    let shift_key = key(PhysicalKey::Shift, shift());
    // Bare modifier keys are only reported with all keys.
    assert!(encode_key(&shift_key, &kitty(1)).is_none());
    assert_eq!(encode(&shift_key, &kitty(8)), b"\x1b[57441;2u");
    let mut right_ctrl = key(PhysicalKey::Control, ctrl());
    right_ctrl.location = KeyLocation::Right;
    assert_eq!(encode(&right_ctrl, &kitty(8)), b"\x1b[57448;5u");
    let mut kp = key(PhysicalKey::Char('5'), KeyMods::empty());
    kp.location = KeyLocation::Numpad;
    kp.text = Some("5".into());
    assert_eq!(
        encode(&kp, &kitty(1)),
        b"5",
        "unmodified numpad text stays legacy"
    );
    assert_eq!(encode(&kp, &kitty(8)), b"\x1b[57404;1u");
    let mut kp_enter = key(PhysicalKey::Enter, KeyMods::empty());
    kp_enter.location = KeyLocation::Numpad;
    assert_eq!(encode(&kp_enter, &kitty(1)), b"\x1b[57414;1u");
}
