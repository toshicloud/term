//! RFC 4648 standard-alphabet base64 (`A-Z a-z 0-9 + /`), safe Rust only.
//!
//! [`encode`] always emits canonical padded output. [`decode`] accepts the
//! canonical padded form as well as the unpadded form, and rejects anything
//! else: whitespace, URL-safe characters, misplaced padding and non-zero
//! trailing bits.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const PAD: u8 = b'=';

/// Why a base64 input was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DecodeError {
    /// A byte outside the standard alphabet (including whitespace and misplaced `=`).
    InvalidByte,
    /// The unpadded length leaves a single dangling sextet.
    InvalidLength,
    /// Padding is not a trailing `=`/`==` on a multiple-of-four input.
    InvalidPadding,
    /// Unused trailing bits of the final sextet are not zero.
    NonCanonical,
}

/// Encode `input` as padded standard base64.
pub(crate) fn encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(sextet_char(n >> 18));
        out.push(sextet_char(n >> 12));
        if chunk.len() > 1 {
            out.push(sextet_char(n >> 6));
        } else {
            out.push(char::from(PAD));
        }
        if chunk.len() > 2 {
            out.push(sextet_char(n));
        } else {
            out.push(char::from(PAD));
        }
    }
    out
}

fn sextet_char(n: u32) -> char {
    let index = usize::try_from(n & 0x3f).unwrap_or(0);
    char::from(ALPHABET[index])
}

fn sextet_value(byte: u8) -> Result<u32, DecodeError> {
    match byte {
        b'A'..=b'Z' => Ok(u32::from(byte - b'A')),
        b'a'..=b'z' => Ok(u32::from(byte - b'a') + 26),
        b'0'..=b'9' => Ok(u32::from(byte - b'0') + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(DecodeError::InvalidByte),
    }
}

/// Decode standard base64, padded or unpadded, with canonical trailing bits.
pub(crate) fn decode(input: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let pad = input.iter().rev().take_while(|&&b| b == PAD).count();
    if pad > 2 {
        return Err(DecodeError::InvalidPadding);
    }
    if pad > 0 && !input.len().is_multiple_of(4) {
        return Err(DecodeError::InvalidPadding);
    }
    // Any `=` left in the body is misplaced and fails the alphabet lookup.
    let body = &input[..input.len() - pad];
    if body.len() % 4 == 1 {
        return Err(DecodeError::InvalidLength);
    }
    let mut out = Vec::with_capacity(body.len() / 4 * 3 + 2);
    for group in body.chunks(4) {
        let mut n = 0u32;
        for &byte in group {
            n = (n << 6) | sextet_value(byte)?;
        }
        match group.len() {
            4 => out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8]),
            3 => {
                if n & 0x3 != 0 {
                    return Err(DecodeError::NonCanonical);
                }
                let n = n >> 2;
                out.extend_from_slice(&[(n >> 8) as u8, n as u8]);
            }
            _ => {
                if n & 0xf != 0 {
                    return Err(DecodeError::NonCanonical);
                }
                out.push((n >> 4) as u8);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_vectors_encode() {
        let cases: [(&[u8], &str); 7] = [
            (b"", ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
        ];
        for (raw, text) in cases {
            assert_eq!(encode(raw), text);
        }
    }

    #[test]
    fn rfc4648_vectors_decode_padded_and_unpadded() {
        let cases: [(&str, &[u8]); 7] = [
            ("", b""),
            ("Zg==", b"f"),
            ("Zm8=", b"fo"),
            ("Zm9v", b"foo"),
            ("Zm9vYg==", b"foob"),
            ("Zm9vYmE=", b"fooba"),
            ("Zm9vYmFy", b"foobar"),
        ];
        for (text, raw) in cases {
            assert_eq!(decode(text.as_bytes()), Ok(raw.to_vec()), "{text}");
            let unpadded = text.trim_end_matches('=');
            assert_eq!(decode(unpadded.as_bytes()), Ok(raw.to_vec()), "{unpadded}");
        }
    }

    #[test]
    fn empty_input_decodes_to_empty() {
        assert_eq!(decode(b""), Ok(Vec::new()));
    }

    #[test]
    fn alphabet_edges_round_trip() {
        assert_eq!(encode(&[0xfb, 0xff, 0xbf]), "+/+/");
        assert_eq!(decode(b"+/+/"), Ok(vec![0xfb, 0xff, 0xbf]));
    }

    #[test]
    fn whitespace_is_rejected() {
        for input in [
            &b" AAAA"[..],
            b"AAAA ",
            b"AA AA",
            b"AA\tAA",
            b"AAAA\n",
            b"AAAA\r\n",
            b"AA\rAA",
            b"\n",
        ] {
            assert!(decode(input).is_err(), "{input:?}");
        }
    }

    #[test]
    fn non_alphabet_bytes_are_rejected() {
        for input in [
            &b"AA-A"[..],
            b"AA_A",
            b"-_-_",
            b"AA.A",
            b"AA*A",
            b"\xffAAA",
            b"AA\0A",
        ] {
            assert!(decode(input).is_err(), "{input:?}");
        }
    }

    #[test]
    fn dangling_single_sextet_is_rejected() {
        for input in [&b"A"[..], b"AAAAA", b"AAAAAAAAA", b"A==="] {
            assert!(decode(input).is_err(), "{input:?}");
        }
    }

    #[test]
    fn misplaced_or_excess_padding_is_rejected() {
        for input in [
            &b"="[..],
            b"==",
            b"===",
            b"====",
            b"=AAA",
            b"A=AA",
            b"AA=A",
            b"AA=",
            b"A===",
            b"AA==AA==",
            b"AAA==",
            b"AAAA=",
            b"AAAA==",
            b"AAAA====",
            b"AAA=AAAA",
        ] {
            assert!(decode(input).is_err(), "{input:?}");
        }
    }

    #[test]
    fn non_canonical_trailing_bits_are_rejected() {
        for input in [&b"AB=="[..], b"AB", b"AAB=", b"AAB", b"AC==", b"AAC="] {
            assert_eq!(decode(input), Err(DecodeError::NonCanonical), "{input:?}");
        }
        assert_eq!(decode(b"AQ=="), Ok(vec![1]));
        assert_eq!(decode(b"AAE="), Ok(vec![0, 1]));
    }

    #[test]
    fn round_trips_every_length_and_byte_value() {
        for len in 0..=32usize {
            let raw: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let text = encode(&raw);
            assert_eq!(text.len(), len.div_ceil(3) * 4);
            assert_eq!(decode(text.as_bytes()), Ok(raw.clone()), "len {len}");
            let unpadded = text.trim_end_matches('=');
            assert_eq!(decode(unpadded.as_bytes()), Ok(raw), "unpadded len {len}");
        }
        let all: Vec<u8> = (0..=255u8).collect();
        assert_eq!(decode(encode(&all).as_bytes()), Ok(all.clone()));
        for byte in 0..=255u8 {
            for tail in 0..3usize {
                let raw: Vec<u8> = std::iter::repeat_n(byte, tail + 1).collect();
                assert_eq!(decode(encode(&raw).as_bytes()), Ok(raw));
            }
        }
    }
}
