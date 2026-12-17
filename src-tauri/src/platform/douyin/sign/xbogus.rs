//! `X-Bogus` — Douyin web-API request signature.
//!
//! Reference: jiji262/douyin-downloader (MIT License), `utils/xbogus.py`
//! (itself a port of Evil0ctal/Douyin_TikTok_Download_API, Apache-2.0).
//!
//! Pipeline: MD5 (over the URL, an empty-input constant, and an RC4+Base64
//! digest of the user agent) → fixed 19-byte parameter array → de-interleave
//! permutation → RC4 under the byte `0xff` with a 2-byte prefix → 6-bit
//! packing into a 64-character custom alphabet → 28-char token.
//!
//! This port keeps the reference's exact domain quirks:
//!
//! - "Strings" shorter than 33 characters are hex-decoded instead of taken
//!   byte-wise (the reference `_md5_str_to_array` branch) — an odd-length or
//!   non-hex input is an error here where Python raises.
//! - User agents are Latin-1 encoded; a character above U+00FF is an error
//!   here (Python raises `UnicodeEncodeError`).

use base64::Engine as _;

use super::error::{SignError, SignResult};
use super::rc4;

/// RC4 key applied to the user agent (`\x00\x01\x0c` in the reference).
const UA_KEY: [u8; 3] = [0x00, 0x01, 0x0c];

/// Custom 64-character (+ padding `=`) packing alphabet.
const CHARACTER: &str = "Dkdpgh4ZKsQB80/Mfvw36XI1R25-WUAlEi7NLboqYTOPuzmFjJnryx9HVGcaStCe=";

/// MD5 hex digest of the empty string — a fixed input of the parameter array.
const EMPTY_MD5: &str = "d41d8cd98f00b204e9800998ecf8427e";

/// Fixed `ct` constant of the reference parameter array.
const CT: u32 = 536_919_696;

/// Default UA mirroring the reference (`XBogus.__init__`). Callers normally
/// pass their own UA; this is the reference's fallback value.
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36";

/// The reference hex-digits lookup table indexed by ASCII code: `0-9` and
/// **lowercase** `a-f` map to `0..=15`; everything else — including uppercase
/// `A-F` — is `None`, so the reference raises (`TypeError` from `None << 4`,
/// or `IndexError` for ord ≥ 103 where the table simply ends).
const HEX_TABLE: [Option<u8>; 128] = build_hex_table();

const fn build_hex_table() -> [Option<u8>; 128] {
    let mut table = [None; 128];
    let mut i = 0u8;
    while i < 10 {
        table[b'0' as usize + i as usize] = Some(i);
        i += 1;
    }
    let mut i = 0u8;
    while i < 6 {
        table[b'a' as usize + i as usize] = Some(10 + i);
        i += 1;
    }
    table
}

/// The reference `_md5_str_to_array`: strings longer than 32 characters are
/// taken byte-wise (one byte per character); shorter-or-equal ones are
/// hex-decoded in pairs.
///
/// Errors on the reference's failure modes: a character above U+00FF in the
/// byte-wise branch (Python `ValueError` from `bytes()`), and an odd length
/// or a non-hex character in the hex branch (Python `IndexError`/`TypeError`
/// — note **uppercase** `A-F` counts as non-hex: the reference table only
/// maps lowercase `a-f`).
fn md5_str_to_array(input: &str) -> SignResult<Vec<u8>> {
    if input.chars().count() > 32 {
        let mut bytes = Vec::with_capacity(input.len());
        for ch in input.chars() {
            let code = ch as u32;
            if code > 0xFF {
                return Err(SignError::InvalidInput {
                    reason: "xbogus input contains a character above U+00FF",
                });
            }
            bytes.push(code as u8);
        }
        Ok(bytes)
    } else {
        let chars: Vec<char> = input.chars().collect();
        if !chars.len().is_multiple_of(2) {
            return Err(SignError::InvalidInput {
                reason: "xbogus short input (≤ 32 chars) must be even-length hex",
            });
        }
        let mut bytes = Vec::with_capacity(chars.len() / 2);
        for pair in chars.chunks(2) {
            let hi = hex_value(pair[0])?;
            let lo = hex_value(pair[1])?;
            bytes.push((hi << 4) | lo);
        }
        Ok(bytes)
    }
}

/// Hex digit lookup, erroring like the reference's `None` table hit.
fn hex_value(ch: char) -> SignResult<u8> {
    if ch.is_ascii() {
        if let Some(value) = HEX_TABLE[ch as usize] {
            return Ok(value);
        }
    }
    Err(SignError::InvalidInput {
        reason: "xbogus short input (≤ 32 chars) must be hexadecimal",
    })
}

/// MD5 of already-byte input, lowercase hex digest (the reference `_md5`).
fn md5_hex(data: &[u8]) -> String {
    format!("{:x}", md5::compute(data))
}

/// The reference `_md5_encrypt`: double MD5 of a string, returning 16 bytes.
fn url_md5_array(url: &str) -> SignResult<Vec<u8>> {
    let hashed = md5_hex(&md5_str_to_array(&md5_hex(&md5_str_to_array(url)?))?);
    md5_str_to_array(&hashed)
}

/// The 19-byte parameter array: fixed header, digest bytes, the pinned
/// timestamp, the `ct` constant, and the array's XOR checksum.
fn new_array(url: &str, user_agent: &str, timestamp: u32) -> SignResult<Vec<u8>> {
    let ua_rc4 = rc4(&UA_KEY, &latin1(user_agent)?);
    let ua_md5 = md5_str_to_array(&md5_hex(
        base64::engine::general_purpose::STANDARD
            .encode(ua_rc4)
            .as_bytes(),
    ))?;
    let empty_md5 = md5_str_to_array(&md5_hex(&md5_str_to_array(EMPTY_MD5)?))?;
    let url_md5 = url_md5_array(url)?;

    let values: [u32; 18] = [
        64,
        0, // 0.00390625 in the reference; the XOR fold int()s it to 0.
        1,
        12,
        url_md5[14].into(),
        url_md5[15].into(),
        empty_md5[14].into(),
        empty_md5[15].into(),
        ua_md5[14].into(),
        ua_md5[15].into(),
        (timestamp >> 24) & 0xFF,
        (timestamp >> 16) & 0xFF,
        (timestamp >> 8) & 0xFF,
        timestamp & 0xFF,
        (CT >> 24) & 0xFF,
        (CT >> 16) & 0xFF,
        (CT >> 8) & 0xFF,
        CT & 0xFF,
    ];
    let mut xor: u32 = values[0];
    for &value in &values[1..] {
        xor ^= value;
    }
    let mut array: Vec<u8> = values.iter().map(|&value| value as u8).collect();
    array.push(xor as u8);
    Ok(array)
}

/// The reference `_encoding_conversion(*merged)` permutation: the
/// de-interleaved two halves are re-zipped with a swapped slot at index 1.
fn de_interleave(merged: &[u8]) -> Vec<u8> {
    // payload = [a, i, b, _, c, x, e, u, d, s, t, l, f, v, r, h, n, p, o]
    // where the letters map merged[0..=18] in the reference's parameter order.
    #[rustfmt::skip]
    let order = [0usize, 10, 1, 11, 2, 12, 3, 13, 4, 14, 5, 15, 6, 16, 7, 17, 8, 18, 9];
    order.iter().map(|&index| merged[index]).collect()
}

/// One `_calculation` group: 3 bytes packed into 4 alphabet characters.
fn encode_group(a1: u8, a2: u8, a3: u8) -> String {
    let x3 = ((a1 as u32) << 16) | ((a2 as u32) << 8) | a3 as u32;
    let alphabet = CHARACTER.as_bytes();
    let picks = [
        (x3 & 16_515_072) >> 18,
        (x3 & 258_048) >> 12,
        (x3 & 4032) >> 6,
        x3 & 63,
    ];
    picks
        .iter()
        .map(|&index| alphabet[index as usize] as char)
        .collect()
}

/// Latin-1 encodes a string (the reference `.encode("ISO-8859-1")`): one byte
/// per character, erroring above U+00FF where Python raises.
fn latin1(input: &str) -> SignResult<Vec<u8>> {
    super::latin1_codes(input).map_err(|_| SignError::InvalidInput {
        reason: "xbogus user agent contains a character above U+00FF",
    })
}

/// Computes the `X-Bogus` token for `url` (with its query string) under the
/// pinned second-granularity `timestamp`.
pub fn x_bogus(url: &str, user_agent: &str, timestamp: u32) -> SignResult<String> {
    let values = new_array(url, user_agent, timestamp)?;

    // array3 = even-index values, array4 = odd-index values, merged = array3 + array4.
    let mut array3 = Vec::with_capacity(10);
    let mut array4 = Vec::with_capacity(9);
    for (index, &value) in values.iter().enumerate() {
        if index % 2 == 0 {
            array3.push(value);
        } else {
            array4.push(value);
        }
    }
    let mut merged = array3;
    merged.extend_from_slice(&array4);

    let payload = de_interleave(&merged);
    let mut garbled = vec![2u8, 255];
    garbled.extend(rc4(&[0xFF], &payload));

    let mut token = String::with_capacity(28);
    let mut index = 0;
    while index < garbled.len() {
        token.push_str(&encode_group(
            garbled[index],
            garbled[index + 1],
            garbled[index + 2],
        ));
        index += 3;
    }
    debug_assert_eq!(
        token.len(),
        28,
        "the reference array shapes guarantee 28 chars"
    );
    Ok(token)
}

/// Appends `X-Bogus` to a fully-built URL (the reference `build`'s URL form).
pub fn sign_url_x_bogus(url: &str, user_agent: &str, timestamp: u32) -> SignResult<String> {
    Ok(format!(
        "{url}&X-Bogus={}",
        x_bogus(url, user_agent, timestamp)?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_28_chars_for_a_realistic_url() {
        let url = "https://www.douyin.com/aweme/v1/web/aweme/detail/?aweme_id=123&aid=6383";
        let token = x_bogus(url, DEFAULT_USER_AGENT, 1_764_300_000).expect("realistic URL signs");
        assert_eq!(token.len(), 28, "got: {token}");
        assert!(token.chars().all(|ch| CHARACTER.contains(ch)));
    }

    #[test]
    fn token_changes_with_timestamp_url_and_ua() {
        let url = "https://www.douyin.com/aweme/v1/web/aweme/detail/?aweme_id=1234567890123456789";
        let base = x_bogus(url, DEFAULT_USER_AGENT, 1_764_300_000).expect("signs");
        assert_ne!(
            x_bogus(url, DEFAULT_USER_AGENT, 1_764_300_001).expect("signs"),
            base
        );
        assert_ne!(
            x_bogus(&format!("{url}&extra=1"), DEFAULT_USER_AGENT, 1_764_300_000).expect("signs"),
            base
        );
        assert_ne!(
            x_bogus(url, "other-agent/1.0", 1_764_300_000).expect("signs"),
            base
        );
    }

    #[test]
    fn short_hex_urls_take_the_hex_decode_path() {
        // "deadbeef…" ×4 is 32 chars → even-length valid hex → hex-decoded.
        let token = x_bogus(
            "deadbeefdeadbeefdeadbeefdeadbeef",
            DEFAULT_USER_AGENT,
            1_764_300_000,
        );
        assert!(token.is_ok(), "even-length hex input must sign: {token:?}");
    }

    #[test]
    fn bad_inputs_error_instead_of_panicking() {
        // Odd-length short input: Python raises IndexError (pair lookup).
        let odd = x_bogus("abc", DEFAULT_USER_AGENT, 0);
        assert!(
            matches!(odd, Err(SignError::InvalidInput { .. })),
            "got {odd:?}"
        );
        // Non-hex short input: Python raises TypeError (None << 4).
        let non_hex = x_bogus("zz", DEFAULT_USER_AGENT, 0);
        assert!(
            matches!(non_hex, Err(SignError::InvalidInput { .. })),
            "got {non_hex:?}"
        );
        // Uppercase hex short input: the reference table only maps lowercase
        // a-f, so Python raises TypeError for A-F — same error here.
        let upper_hex = x_bogus("DEADBEEFDEADBEEFDEADBEEFDEADBEEF", DEFAULT_USER_AGENT, 0);
        assert!(
            matches!(upper_hex, Err(SignError::InvalidInput { .. })),
            "uppercase hex must error like the reference, got {upper_hex:?}"
        );
        // Unicode above U+00FF in the URL's byte-wise branch: Python ValueError.
        let unicode = x_bogus(
            "https://www.douyin.com/aweme/v1/web/aweme/detail/?kw=测试",
            DEFAULT_USER_AGENT,
            0,
        );
        assert!(
            matches!(unicode, Err(SignError::InvalidInput { .. })),
            "got {unicode:?}"
        );
        // Unicode above U+00FF in the user agent: Python UnicodeEncodeError.
        let bad_ua = x_bogus(
            "https://www.douyin.com/aweme/v1/web/aweme/detail/?aweme_id=123",
            "agent-with-中文",
            0,
        );
        assert!(
            matches!(bad_ua, Err(SignError::InvalidInput { .. })),
            "got {bad_ua:?}"
        );
    }
}
