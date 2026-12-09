use super::scan::leading_utf8_run;
use super::*;

struct Rec {
    ascii: Vec<u8>,
    chars: String,
    exec: Vec<u8>,
    csi: Vec<(Vec<i32>, u8)>,
    osc: Vec<Vec<u8>>,
    esc: Vec<u8>,
    apc: Vec<Vec<u8>>,
    dcs: Vec<Vec<u8>>,
    runs: Vec<String>,
    begins: u32,
    ends: u32,
    /// Text and control operations in arrival order (controls as `<...>` markers).
    seq: String,
}
impl Rec {
    fn new() -> Self {
        Self {
            ascii: Vec::new(),
            chars: String::new(),
            exec: Vec::new(),
            csi: Vec::new(),
            osc: Vec::new(),
            esc: Vec::new(),
            apc: Vec::new(),
            dcs: Vec::new(),
            runs: Vec::new(),
            begins: 0,
            ends: 0,
            seq: String::new(),
        }
    }
    fn printed(&self) -> String {
        let mut s = String::from_utf8_lossy(&self.ascii).into_owned();
        s.push_str(&self.chars);
        s
    }
}
impl VtSink for Rec {
    fn print(&mut self, c: char) {
        self.chars.push(c);
        self.seq.push(c);
    }
    fn print_utf8_run(&mut self, text: &str) {
        self.runs.push(text.to_owned());
        self.chars.push_str(text);
        self.seq.push_str(text);
    }
    fn print_ascii(&mut self, bytes: &[u8]) {
        self.ascii.extend_from_slice(bytes);
        self.seq.push_str(&String::from_utf8_lossy(bytes));
    }
    fn execute(&mut self, byte: u8) {
        self.exec.push(byte);
        self.seq.push_str(&format!("<exec {byte:02x}>"));
    }
    fn csi(&mut self, params: &[i32], _inter: &[u8], action: u8) {
        self.csi.push((params.to_vec(), action));
        let params: Vec<String> = params.iter().map(i32::to_string).collect();
        self.seq
            .push_str(&format!("<csi {} {}>", params.join(";"), action as char));
    }
    fn osc(&mut self, payload: &[u8]) {
        self.osc.push(payload.to_vec());
        self.seq
            .push_str(&format!("<osc {}>", String::from_utf8_lossy(payload)));
    }
    fn esc(&mut self, _inter: &[u8], byte: u8) {
        self.esc.push(byte);
        self.seq.push_str(&format!("<esc {}>", byte as char));
    }
    fn apc(&mut self, payload: &[u8]) {
        self.apc.push(payload.to_vec());
    }
    fn dcs(&mut self, payload: &[u8]) {
        self.dcs.push(payload.to_vec());
    }
    fn begin_synchronized_output(&mut self) {
        self.begins += 1;
    }
    fn end_synchronized_output(&mut self) {
        self.ends += 1;
    }
}

#[test]
fn ascii_run() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"hello world", &mut r);
    assert_eq!(r.printed(), "hello world");
}

#[test]
fn quiet_sync_expires_once_and_eof_preserves_buffered_operations() {
    let mut parser = VtParser::new();
    let mut sink = Rec::new();
    parser.feed_at(b"\x1b[?2026hABC\x1b[6n", 0, &mut sink);
    let deadline = parser.sync_deadline().unwrap();
    assert_eq!(deadline, 1000);
    assert_eq!(sink.printed(), "ABC");
    assert_eq!(sink.csi, [(vec![6], b'n')]);
    assert_eq!(sink.begins, 1);
    assert_eq!(sink.ends, 0);
    assert!(!parser.expire_sync(deadline - 1, &mut sink));
    assert!(parser.expire_sync(deadline, &mut sink));
    assert_eq!(sink.ends, 1);
    assert_eq!(parser.sync_deadline(), None);
    assert!(!parser.expire_sync(deadline, &mut sink));
    parser.feed(b"X\x1b[?2026hY\x1b[?2026l", &mut sink);
    assert!(!parser.finish(&mut sink));
    parser.feed(b"\x1b[?2026hZ", &mut sink);
    assert!(parser.finish(&mut sink));
    assert_eq!(sink.printed(), "ABCXYZ");
    assert_eq!(parser.sync_deadline(), None);
    parser.feed(b"\x1b[?2026h", &mut sink);
    parser.reset();
    assert_eq!(parser.sync_deadline(), None);
}

#[test]
fn combined_modes_keep_their_order_across_sync_boundaries() {
    let mut parser = VtParser::new();
    let mut sink = Rec::new();
    parser.feed(b"\x1b[?25;2026;1000hA", &mut sink);
    assert_eq!(sink.csi, [(vec![25], b'h'), (vec![1000], b'h')]);
    assert_eq!(sink.printed(), "A");
    parser.feed(b"\x1b[?1000;2026;25l", &mut sink);
    assert_eq!(
        sink.csi,
        [
            (vec![25], b'h'),
            (vec![1000], b'h'),
            (vec![1000], b'l'),
            (vec![25], b'l'),
        ]
    );
    assert_eq!(sink.printed(), "A");
    assert_eq!(parser.sync_deadline(), None);
}

#[test]
fn fragmented_fish_termcap_probe_is_not_printable_text() {
    let mut parser = VtParser::new();
    let mut sink = Rec::new();
    for byte in b"\x1bP+q696e646e\x1b\\prompt" {
        parser.feed(&[*byte], &mut sink);
    }
    assert_eq!(sink.dcs, [b"+q696e646e".to_vec()]);
    assert_eq!(sink.printed(), "prompt");
}

#[test]
fn stalled_sync_flushes_in_order_and_oversized_strings_do_not_leak() {
    let mut parser = VtParser::new();
    let mut sink = Rec::new();
    parser.feed(b"\x1b[?2026h", &mut sink);
    let data = vec![b'x'; 65536];
    for i in 0..32 {
        parser.feed(&data, &mut sink);
        assert_eq!(sink.ascii.len(), data.len() * (i + 1));
    }
    parser.feed(b"\x1b[?2026l", &mut sink);
    assert_eq!(sink.ascii.len(), data.len() * 32);
    parser.feed(b"\x1b]52;c;", &mut sink);
    for _ in 0..40 {
        parser.feed(&data, &mut sink);
    }
    parser.feed(b"\x07\x1b]2;intact\x07", &mut sink);
    assert_eq!(sink.osc, [b"2;intact".to_vec()]);
}

#[test]
fn sgr_color() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"\x1b[31mred\x1b[0m", &mut r);
    assert_eq!(r.csi.len(), 2);
    assert_eq!(r.csi[0], (vec![31], b'm'));
    assert_eq!(r.csi[1], (vec![0], b'm'));
    assert_eq!(r.printed(), "red");
}

#[test]
fn cursor_cup() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"\x1b[12;40H", &mut r);
    assert_eq!(r.csi, vec![(vec![12, 40], b'H')]);
}

#[test]
fn erase() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"\x1b[2J\x1b[K", &mut r);
    assert_eq!(r.csi[0], (vec![2], b'J'));
    assert_eq!(r.csi[1], (vec![], b'K'));
}

#[test]
fn osc_title_bel() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"\x1b]0;My Title\x07", &mut r);
    assert_eq!(r.osc, vec![b"0;My Title".to_vec()]);
}

#[test]
fn osc_st() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"\x1b]2;x\x1b\\", &mut r);
    assert_eq!(r.osc, vec![b"2;x".to_vec()]);
}

#[test]
fn utf8_snowman() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed("hi ☃".as_bytes(), &mut r);
    assert!(r.printed().contains("hi "));
    assert!(r.chars.contains('☃'));
}

/// RFC 3629 §3/§4: ill-formed UTF-8 (C0/C1 and F5..FF leads, overlongs,
/// surrogates, > U+10FFFF, stray or missing continuations) prints one U+FFFD
/// per maximal ill-formed subpart, as `String::from_utf8_lossy` does, never a
/// decoded scalar. The byte that ends the subpart is reprocessed, so following
/// text, controls, ESC or a new lead are kept. Checked whole, split at every
/// byte boundary, and one byte at a time.
#[test]
fn utf8_rejects_ill_formed_and_recovers_across_feed_splits() {
    // (input, expected ordered sink log); `None` = text only, expect from_utf8_lossy.
    let cases: &[(&[u8], Option<&str>)] = &[
        (b"\xC0\xAF", None),             // overlong '/'
        (b"\xC1\xBF", None),             // overlong U+007F
        (b"\xE0\x80\x80", None),         // overlong U+0000
        (b"\xE0\x9F\xBF", None),         // overlong U+07FF
        (b"\xF0\x80\x80\xAF", None),     // overlong '/'
        (b"\xF0\x8F\xBF\xBF", None),     // overlong U+FFFF
        (b"\xED\xA0\x80", None),         // surrogate U+D800
        (b"\xED\xBF\xBF", None),         // surrogate U+DFFF
        (b"\xF4\x90\x80\x80", None),     // U+110000
        (b"\xF5\x80\x80\x80", None),     // lead F5
        (b"\xF7\xBF\xBF\xBF", None),     // lead F7
        (b"\xF8\x88\x80\x80\x80", None), // old 5-byte form
        (b"a\xFFb", None),
        (b"\x80a", None),                 // stray continuation, then ASCII
        (b"\xE2\x82a", None),             // truncated, then ASCII
        (b"\xE2\x82\xE2\x82\xAC", None), // truncated, then a valid lead (U+20AC)
        (b"\xF0\x9F\x98x", None),         // truncated 4-byte, then ASCII
        // Valid boundary code points: U+0080 U+07FF U+0800 U+D7FF U+E000 U+FFFF
        // U+10000 U+10FFFF.
        (b"\xC2\x80 \xDF\xBF \xE0\xA0\x80 \xED\x9F\xBF \xEE\x80\x80 \xEF\xBF\xBF \xF0\x90\x80\x80 \xF4\x8F\xBF\xBF", None),
        // 9B/9D as continuation bytes of valid text stay text (U+00DB, U+201D).
        (b"\xC3\x9B\xE2\x80\x9D", None),
        // Recovery into controls, ordered.
        (b"\xE2\x82\x1b[1mZ", Some("\u{FFFD}<csi 1 m>Z")),
        (b"\xC0\x1b[2mZ", Some("\u{FFFD}<csi 2 m>Z")),
        (b"\xE2\x82\nZ", Some("\u{FFFD}<exec 0a>Z")),
        // Intentional standalone C1 (compatibility, not UTF-8 text): after an
        // ill-formed prefix, 9B/9D are reprocessed as C1 CSI/OSC.
        (b"\xC0\x9B1mZ", Some("\u{FFFD}<csi 1 m>Z")),
        (b"\xE0\x9D0;t\x07Z", Some("\u{FFFD}<osc 0;t>Z")),
    ];
    for &(input, expected) in cases {
        let want = match expected {
            Some(s) => s.to_owned(),
            None => String::from_utf8_lossy(input).into_owned(),
        };
        let run = |chunks: &[&[u8]]| {
            let mut p = VtParser::new();
            let mut r = Rec::new();
            for chunk in chunks {
                p.feed(chunk, &mut r);
            }
            r.seq
        };
        assert_eq!(run(&[input]), want, "whole {input:02x?}");
        for k in 1..input.len() {
            let (a, b) = input.split_at(k);
            assert_eq!(run(&[a, b]), want, "split at {k} {input:02x?}");
        }
        let bytes: Vec<&[u8]> = input.chunks(1).collect();
        assert_eq!(run(&bytes), want, "bytewise {input:02x?}");
    }
}

#[test]
fn cr_lf_bs() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"ab\r\n\x08", &mut r);
    assert_eq!(r.exec, vec![b'\r', b'\n', 0x08]);
}

#[test]
fn split_across_feeds() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"\x1b[3", &mut r);
    p.feed(b"1mX", &mut r);
    assert_eq!(r.csi, vec![(vec![31], b'm')]);
    assert_eq!(r.printed(), "X");
}

#[test]
fn truecolor_sgr() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"\x1b[38;2;10;20;30m", &mut r);
    assert_eq!(r.csi[0].1, b'm');
    assert_eq!(r.csi[0].0, vec![38, 2, 10, 20, 30]);
}

#[test]
fn find_special_ascii_only() {
    assert_eq!(find_special(b"abcdef"), None);
    assert_eq!(find_special(b"abc\x1bdef"), Some(3));
    assert_eq!(find_special(b"\n"), Some(0));
}

#[test]
fn find_special_matches_scalar_for_every_byte_and_offset() {
    for byte in 0..=u8::MAX {
        for at in 0..19 {
            let mut hay = [b'~'; 19];
            hay[at] = byte;
            let want = (!(0x20..0x7F).contains(&byte)).then_some(at);
            assert_eq!(find_special(&hay), want, "byte {byte:#04x} at {at}");
        }
    }
}

#[test]
fn long_ascii_fast_path() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    let s = vec![b'x'; 4096];
    p.feed(&s, &mut r);
    assert_eq!(r.ascii.len(), 4096);
}

#[test]
fn esc_save_restore() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"\x1b7\x1b8", &mut r);
    assert_eq!(r.esc, vec![b'7', b'8']);
}

#[test]
fn synchronized_update_holds_then_flushes() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"\x1b[?2026hABC\x1b[?2026l", &mut r);
    assert_eq!(r.printed(), "ABC");
    assert!(r.csi.is_empty());
}

#[test]
fn kitty_graphics_apc() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"\x1b_Ga=T,f=100;QQ==\x1b\\", &mut r);
    assert_eq!(r.apc.len(), 1);
    assert!(r.apc[0].starts_with(b"Ga=T"));
}

fn feed(input: &[u8]) -> Rec {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(input, &mut r);
    r
}

#[test]
fn c0_inside_csi_and_esc_executes_without_leaving_the_sequence() {
    let r = feed(b"\x1b[3\r1mX\x1b\n7");
    assert_eq!(r.exec, [b'\r', b'\n']);
    assert_eq!(r.csi, [(vec![31], b'm')]);
    assert_eq!(r.esc, [b'7']);
    assert_eq!(r.printed(), "X");
    // DEL is ignored inside CSI and ESC.
    let r = feed(b"\x1b[3\x7f1m\x1b\x7f8");
    assert_eq!(r.csi, [(vec![31], b'm')]);
    assert_eq!(r.esc, [b'8']);
    assert!(r.exec.is_empty());
}

#[test]
fn can_sub_abort_and_esc_restarts_a_sequence() {
    let r = feed(b"\x1b[31\x18mA\x1b[1;2\x1amB\x1b(\x18C");
    assert_eq!(r.exec, [0x18, 0x1A, 0x18]);
    assert!(r.csi.is_empty());
    assert!(r.esc.is_empty());
    assert_eq!(r.seq, "<exec 18>mA<exec 1a>mB<exec 18>C");
    let r = feed(b"\x1b[31\x1b[32m");
    assert_eq!(r.csi, [(vec![32], b'm')]);
}

#[test]
fn malformed_csi_is_consumed_to_its_final_byte_and_dropped() {
    for input in [
        &b"\x1b[1?2hX"[..], // private marker after a parameter
        b"\x1b[?>1hX",      // second private marker
        b"\x1b[1 2mX",      // parameter after an intermediate
        b"\x1b[!!!!!pX",    // intermediate overflow
        b"\x1b[1 \n?;2qX",  // C0 runs inside CsiIgnore too
    ] {
        let r = feed(input);
        assert!(r.csi.is_empty(), "{input:02x?}");
        assert_eq!(r.printed(), "X", "{input:02x?}");
    }
    assert_eq!(feed(b"\x1b[1 \n?;2q").exec, [b'\n']);
    // Well-formed neighbours still dispatch.
    let r = feed(b"\x1b[?1;2h\x1b[1 q\x1b[>4;1m");
    assert_eq!(
        r.csi,
        [(vec![1, 2], b'h'), (vec![1], b'q'), (vec![4, 1], b'm')]
    );
}

#[test]
fn esc_intermediate_overflow_is_not_dispatched() {
    let r = feed(b"\x1b!!!!!AX\x1b(0");
    assert_eq!(r.esc, [b'0']);
    assert_eq!(r.printed(), "X");
}

#[test]
fn dcs_header_is_validated_and_passed_through_with_payload() {
    let r = feed(b"\x1bP$qm\x1b\\\x1bP+q544e\x1b\\\x1bP1$r0m\x1b\\");
    assert_eq!(
        r.dcs,
        [b"$qm".to_vec(), b"+q544e".to_vec(), b"1$r0m".to_vec()]
    );
    // Malformed headers are swallowed up to ST, CAN or SUB.
    for input in [
        &b"\x1bP1:2qpayload\x1b\\X"[..],
        b"\x1bP1?qpayload\x1b\\X",
        b"\x1bP$1qpayload\x1b\\X",
        b"\x1bP!!!!!qpayload\x1b\\X",
        b"\x1bP:junk\x9cX",
    ] {
        let r = feed(input);
        assert!(r.dcs.is_empty(), "{input:02x?}");
        assert_eq!(r.printed(), "X", "{input:02x?}");
    }
    let r = feed(b"\x1bP1:junk\x18X\x1bP1\x1aY");
    assert!(r.dcs.is_empty());
    assert_eq!(r.exec, [0x18, 0x1A]);
    assert_eq!(r.printed(), "XY");
    // C0 inside the header is ignored, not executed.
    let r = feed(b"\x1bP$\nqm\x1b\\");
    assert_eq!(r.dcs, [b"$qm".to_vec()]);
    assert!(r.exec.is_empty());
}

#[test]
fn apc_ends_only_at_st() {
    let r = feed(b"\x1b_Gabc\x07def\x1b\\\x1b_Gx\x9cZ");
    assert_eq!(r.apc, [b"Gabc\x07def".to_vec(), b"Gx".to_vec()]);
    assert_eq!(r.printed(), "Z");
    assert!(r.exec.is_empty());
}

#[test]
fn ground_utf8_runs_are_batched_and_stop_at_ascii_and_ill_formed_bytes() {
    let r = feed("日本語\nx€é😀!".as_bytes());
    assert_eq!(r.runs, ["日本語", "€é😀"]);
    assert_eq!(r.seq, "日本語<exec 0a>x€é😀!");
    // A truncated or ill-formed sequence ends the run; the byte-wise
    // decoder emits U+FFFD and recovers.
    let r = feed(b"\xE6\x97\xA5\xE6\xE6\x9C\xAC");
    assert_eq!(r.runs, ["日"]);
    assert_eq!(r.seq, "日\u{FFFD}本");
    // A stray C1 byte is never batched as text; standalone CSI still works.
    let r = feed(b"\xC3\xA9\x9b1mZ");
    assert_eq!(r.runs, ["é"]);
    assert_eq!(r.seq, "é<csi 1 m>Z");
}

/// F6/G6: inside an ignored DCS only ST, CAN or SUB ends the string; a
/// stray `ESC x` keeps ignoring instead of leaking the rest as text.
#[test]
fn dcs_ignore_stays_ignored_after_esc_non_st() {
    let r = feed(b"\x1bP1:junk\x1bXmore\x1b[31mtext\x1b\\Z");
    assert!(r.dcs.is_empty());
    assert!(r.csi.is_empty());
    assert!(r.esc.is_empty());
    assert_eq!(r.printed(), "Z");
    // ESC ESC \ is still ST; ESC then CAN/SUB aborts and executes.
    let r = feed(b"\x1bP1:a\x1b\x1b\\X\x1bP1:b\x1b\x18Y\x1bP1:c\x1b\x1aZ");
    assert!(r.dcs.is_empty());
    assert_eq!(r.exec, [0x18, 0x1A]);
    assert_eq!(r.printed(), "XYZ");
    // ESC split across feeds, and the next DCS still dispatches.
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"\x1bP1:a\x1b", &mut r);
    p.feed(b"Qb\x1b", &mut r);
    p.feed(b"\\W\x1bP$qm\x1b\\", &mut r);
    assert_eq!(r.printed(), "W");
    assert_eq!(r.dcs, [b"$qm".to_vec()]);
}

/// F5: the UTF-8 run scan stops at the first rejected byte, so input that
/// alternates valid runs with ill-formed bytes stays linear.
#[test]
fn utf8_run_scan_stops_at_first_invalid_byte() {
    assert_eq!(leading_utf8_run("é".as_bytes()), "é");
    assert_eq!(leading_utf8_run(b"\xC3\xA9\xF5\xC3\xA9"), "é");
    assert_eq!(leading_utf8_run(b"\xE6\x97\xA5\xE6\x97"), "日");
    assert_eq!(leading_utf8_run(b"\xED\xA0\x80"), "");
    assert_eq!(leading_utf8_run(b"\xF4\x90\x80\x80"), "");
    assert_eq!(leading_utf8_run("€a".as_bytes()), "€");
    // Quadratic before: every cycle rescanned the whole non-ASCII suffix.
    const CYCLES: usize = 200_000;
    let input: Vec<u8> = [0xC3, 0xA9, 0xF5].repeat(CYCLES);
    let r = feed(&input);
    assert_eq!(r.runs.len(), CYCLES);
    assert_eq!(r.chars.chars().filter(|c| *c == '\u{FFFD}').count(), CYCLES);
}

#[test]
fn find_special_matches_scalar_across_block_boundaries() {
    for byte in [0x00, 0x1F, 0x7F, 0x80, 0xFF, b' ', b'~'] {
        for len in [31, 32, 33, 64, 70] {
            for at in 0..len {
                let mut hay = vec![b'a'; len];
                hay[at] = byte;
                let want = (!(0x20..0x7F).contains(&byte)).then_some(at);
                assert_eq!(find_special(&hay), want, "byte {byte:#04x} at {at}/{len}");
            }
        }
    }
}

/// PM (`ESC ^`) and SOS (`ESC X`) strings are discarded until ST/CAN/SUB:
/// no payload reaches the screen and `flush_esc` is never called.
#[test]
fn pm_and_sos_are_ignored_until_st() {
    for intro in [&b"\x1b^"[..], &b"\x1bX"[..]] {
        for term in [&b"\x1b\\"[..], &b"\x9c"[..]] {
            let mut input = b"A".to_vec();
            input.extend_from_slice(intro);
            input.extend_from_slice(b"secret payload \xC3\xBC \xE4\xB8\x9C text");
            input.extend_from_slice(term);
            input.push(b'B');
            let r = feed(&input);
            assert_eq!(r.printed(), "AB", "{intro:02x?} {term:02x?}");
            assert!(r.esc.is_empty() && r.exec.is_empty() && r.csi.is_empty());
        }
    }
}

#[test]
fn pm_and_sos_abort_on_can_and_sub() {
    let r = feed(b"\x1b^junk\x18A\x1bXjunk\x1aB");
    assert_eq!(r.printed(), "AB");
    assert_eq!(r.exec, [0x18, 0x1A]);
    assert!(r.esc.is_empty());
    // ESC followed by a non-ST byte keeps ignoring; ESC ESC \ still ends it.
    let r = feed(b"\x1b^a\x1bxb\x1b[31mc\x1b\x1b\\Z");
    assert_eq!(r.printed(), "Z");
    assert!(r.esc.is_empty() && r.csi.is_empty());
}

#[test]
fn pm_and_sos_split_across_feeds() {
    let mut p = VtParser::new();
    let mut r = Rec::new();
    p.feed(b"\x1b^ab\xE4\xB8", &mut r);
    p.feed(b"\x9cstill ignored\x1b", &mut r);
    p.feed(b"\\Z", &mut r);
    assert_eq!(r.printed(), "Z");
    assert!(r.esc.is_empty());
}

/// 8-bit ST ends OSC, DCS, APC, PM and SOS without leaking into the payload.
#[test]
fn eight_bit_st_terminates_strings() {
    let r = feed(b"\x1b]2;title\x9cA");
    assert_eq!(r.osc, [b"2;title".to_vec()]);
    assert_eq!(r.printed(), "A");
    let r = feed(b"\x9d2;c1\x9cA");
    assert_eq!(r.osc, [b"2;c1".to_vec()]);
    assert_eq!(r.printed(), "A");
    let r = feed(b"\x1bP$qm\x9cB");
    assert_eq!(r.dcs, [b"$qm".to_vec()]);
    assert_eq!(r.printed(), "B");
    let r = feed(b"\x1b_Gabc\x9cC");
    assert_eq!(r.apc, [b"Gabc".to_vec()]);
    assert_eq!(r.printed(), "C");
    let r = feed(b"\x1b^pm\x9cD\x1bXsos\x9cE");
    assert_eq!(r.printed(), "DE");
    // Empty DCS header ended by 8-bit ST dispatches nothing.
    let r = feed(b"\x1bP\x9cF");
    assert!(r.dcs.is_empty());
    assert_eq!(r.printed(), "F");
}

/// `0x9C` inside a valid UTF-8 sequence is payload, not ST.
#[test]
fn utf8_containing_9c_does_not_terminate_strings() {
    // Ü = C3 9C, 东 = E4 B8 9C, 😜 = F0 9F 98 9C.
    let payloads: [&[u8]; 3] = ["Ü".as_bytes(), "东".as_bytes(), "\u{1F61C}".as_bytes()];
    for payload in payloads {
        assert!(payload.ends_with(&[0x9C]));
        let mut osc = b"\x1b]2;a".to_vec();
        osc.extend_from_slice(payload);
        osc.extend_from_slice(b"b\x07Z");
        let r = feed(&osc);
        let mut want = b"2;a".to_vec();
        want.extend_from_slice(payload);
        want.push(b'b');
        assert_eq!(r.osc, [want.clone()], "osc {payload:02x?}");
        assert_eq!(r.printed(), "Z");

        let mut apc = b"\x1b_Ga".to_vec();
        apc.extend_from_slice(payload);
        apc.extend_from_slice(b"b\x9cZ");
        let r = feed(&apc);
        assert_eq!(r.apc.len(), 1, "apc {payload:02x?}");
        assert!(r.apc[0].starts_with(b"Ga") && r.apc[0].ends_with(b"b"));
        assert_eq!(r.printed(), "Z");

        let mut dcs = b"\x1bP$qa".to_vec();
        dcs.extend_from_slice(payload);
        dcs.extend_from_slice(b"b\x9cZ");
        let r = feed(&dcs);
        assert_eq!(r.dcs.len(), 1, "dcs {payload:02x?}");
        assert!(r.dcs[0].ends_with(b"b"));
        assert_eq!(r.printed(), "Z");

        let mut pm = b"\x1b^a".to_vec();
        pm.extend_from_slice(payload);
        pm.extend_from_slice(b"b\x9cZ");
        let r = feed(&pm);
        assert_eq!(r.printed(), "Z", "pm {payload:02x?}");

        // Split across feeds right before the 0x9C.
        let mut p = VtParser::new();
        let mut r = Rec::new();
        let mut first = b"\x1b]2;a".to_vec();
        first.extend_from_slice(&payload[..payload.len() - 1]);
        p.feed(&first, &mut r);
        let mut second = vec![0x9C];
        second.extend_from_slice(b"b\x9cZ");
        p.feed(&second, &mut r);
        let mut want = b"2;a".to_vec();
        want.extend_from_slice(payload);
        want.push(b'b');
        assert_eq!(r.osc, [want], "split osc {payload:02x?}");
        assert_eq!(r.printed(), "Z");
    }
    // A complete UTF-8 sequence followed by a real 0x9C still terminates.
    let r = feed(b"\x1b]2;\xC3\xBC\x9cZ");
    assert_eq!(r.osc, ["2;ü".as_bytes().to_vec()]);
    assert_eq!(r.printed(), "Z");
}

/// `0x9C` as an interior continuation byte (✓ = E2 9C 93, U+1C000 = F0 9C 80 80,
/// U+10700 = F0 90 9C 80) is payload, whatever the feed boundaries.
#[test]
fn utf8_interior_9c_does_not_terminate_strings() {
    let chars = [
        "✓",
        "✔",
        "✗",
        "✨",
        "\u{1C000}",
        "\u{10700}",
        "\u{D700}\u{1F61C}",
    ];
    for ch in chars {
        assert!(ch.as_bytes().contains(&0x9C), "{ch}");
    }
    let osc = "\x1b]2;Build ✓ ✨ \u{1C000} \u{10700}\x07Z"
        .as_bytes()
        .to_vec();
    let want = "2;Build ✓ ✨ \u{1C000} \u{10700}".as_bytes().to_vec();
    let r = feed(&osc);
    assert_eq!(r.osc, std::slice::from_ref(&want));
    assert_eq!(r.printed(), "Z");
    // Byte-by-byte covers a split before and after every 0x9C.
    let mut p = VtParser::new();
    let mut r = Rec::new();
    for b in &osc {
        p.feed(&[*b], &mut r);
    }
    assert_eq!(r.osc, [want]);
    assert_eq!(r.printed(), "Z");

    for ch in chars {
        let mut want_body = b"a".to_vec();
        want_body.extend_from_slice(ch.as_bytes());
        want_body.push(b'b');
        for (open, ignored) in [
            (&b"\x1b]2;"[..], false),
            (&b"\x1b_G"[..], false),
            (&b"\x1bP$q"[..], false),
            (&b"\x1b^"[..], true),
            (&b"\x1bX"[..], true),
        ] {
            let mut input = open.to_vec();
            input.extend_from_slice(&want_body);
            input.extend_from_slice(b"\x9cZ");
            let whole = feed(&input);
            let mut p = VtParser::new();
            let mut bytes = Rec::new();
            for b in &input {
                p.feed(&[*b], &mut bytes);
            }
            for r in [&whole, &bytes] {
                assert_eq!(r.printed(), "Z", "{ch} after {open:02x?}");
                if !ignored {
                    let got = r.osc.iter().chain(&r.apc).chain(&r.dcs).collect::<Vec<_>>();
                    assert_eq!(got.len(), 1, "{ch} after {open:02x?}");
                    assert!(got[0].ends_with(&want_body), "{ch} after {open:02x?}");
                }
            }
        }
    }
}

/// A standalone or ill-formed-prefix `0x9C` still acts as 8-bit ST.
#[test]
fn utf8_invalid_prefix_9c_still_terminates_strings() {
    // After ASCII.
    let r = feed(b"\x1b]2;ab\x9cZ");
    assert_eq!(r.osc, [b"2;ab".to_vec()]);
    assert_eq!(r.printed(), "Z");
    // E0 9C is overlong; F4 9C is above U+10FFFF; E2 9C 93 is complete.
    for bad in [&b"\xE0\x9C"[..], &b"\xF4\x9C"[..], &b"\xE2\x9C\x93"[..]] {
        let mut input = b"\x1b]2;a".to_vec();
        input.extend_from_slice(bad);
        input.extend_from_slice(b"\x9cZ");
        let r = feed(&input);
        if bad.len() == 3 {
            // Complete ✓ then a real ST.
            assert_eq!(r.osc, [[b"2;a".as_slice(), bad].concat()]);
        } else {
            // The first 0x9C is itself the terminator.
            assert_eq!(r.osc, [[b"2;a".as_slice(), &bad[..1]].concat()]);
        }
        assert!(r.printed().contains('Z'), "{bad:02x?}");
    }
    // A completed 4-byte sequence followed by 9C terminates.
    let r = feed(b"\x1b]2;\xF0\x9C\x80\x80\x9cZ");
    assert_eq!(r.osc, [b"2;\xF0\x9C\x80\x80".to_vec()]);
    assert_eq!(r.printed(), "Z");
}
