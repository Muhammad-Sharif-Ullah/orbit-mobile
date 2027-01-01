//! Shared types for Orbit.
//!
//! This crate is the vocabulary every other crate speaks: what a device is, what an on-screen
//! element is, how a selector finds one, and the events a run emits. It has no I/O and no async
//! runtime, so everything here is cheap to test.

pub mod device;
pub mod duration;
pub mod element;
pub mod event;
pub mod geometry;
pub mod secrets;
pub mod selector;
pub mod time;
pub mod uix;

pub use device::{DeviceId, DeviceInfo, DeviceStatus, Platform};
pub use duration::{DurationParseError, format_duration, parse_duration};
pub use element::{Element, Hierarchy};
pub use event::{FlowStatus, MOST_CALLS, Moment, RunEvent, StepStatus, TouchKind};
pub use geometry::{Bounds, PercentPoint, Point, Size};
pub use selector::{Relation, Selector, TextMatch};
pub use time::rfc3339;

/// `s` in double quotes for messages and labels. Unlike `{:?}` it keeps every printable
/// character as it is (accents, Bengali vowel signs, emoji); it escapes only `"`, `\\` and
/// control characters.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Standard base64 (RFC 4648, with padding), for sending text to on-device helpers.
pub fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(A[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Decode standard base64 (padding optional, whitespace ignored).
pub fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' => continue,
            _ => return Err(format!("not base64: byte {c:#04x}")),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod base64_tests {
    use super::*;

    #[test]
    fn base64_round_trips() {
        for text in ["", "f", "fo", "foo", "foob", "fooba", "foobar", "é\0\u{1F600}"] {
            let enc = base64(text.as_bytes());
            assert_eq!(base64_decode(&enc).unwrap(), text.as_bytes(), "{enc}");
        }
        assert_eq!(base64_decode("Zm9v\nYmFy").unwrap(), b"foobar");
        assert!(base64_decode("Zm9v!").is_err());
    }
}

#[cfg(test)]
mod quote_tests {
    #[test]
    fn keeps_printable_text_and_escapes_the_rest() {
        assert_eq!(super::quote("ঢাকা café 🙂"), "\"ঢাকা café 🙂\"");
        assert_eq!(super::quote("a\"b\\c\nd\u{7}"), r#""a\"b\\c\nd\u{7}""#);
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        for (input, want) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(super::base64(input.as_bytes()), want);
        }
        // Checked with Python's base64 module.
        assert_eq!(super::base64("ঢাকা".as_bytes()), "4Kai4Ka+4KaV4Ka+");
    }
}
