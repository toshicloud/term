//! Shared Rust/TypeScript golden parity fixtures for `toshi-text-sanitize`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use toshi_text_sanitize::{sanitize_text, sanitize_untrusted_text};

const FIXTURE: &str = include_str!("../testdata/parity_cases.tsv");

fn decode_hex(field: &str) -> String {
    assert!(
        field.len().is_multiple_of(2),
        "hex field has odd length: {field:?}"
    );
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let hi = (pair[0] as char).to_digit(16).expect("hex high digit");
        let lo = (pair[1] as char).to_digit(16).expect("hex low digit");
        out.push(((hi << 4) | lo) as u8);
    }
    String::from_utf8(out).expect("fixture hex must be valid UTF-8")
}

#[test]
fn shared_golden_fixtures_match_rust_sanitizer() {
    let mut cases = 0_usize;
    for (line_no, line) in FIXTURE.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let name = fields.next().expect("case name");
        let input_hex = fields.next().expect("input hex");
        let expected_hex = fields.next().expect("expected hex");
        assert!(
            fields.next().is_none(),
            "line {}: too many fields",
            line_no + 1
        );
        let input = decode_hex(input_hex);
        let expected = decode_hex(expected_hex);
        let actual = sanitize_text(&input);
        assert_eq!(actual, expected, "case {name} (line {})", line_no + 1);
        let untrusted = sanitize_untrusted_text(&input);
        assert_eq!(
            untrusted.text,
            expected,
            "untrusted case {name} (line {})",
            line_no + 1
        );
        cases += 1;
    }
    assert!(
        cases >= 300,
        "expected comprehensive parity fixture set, got {cases} cases"
    );
}
