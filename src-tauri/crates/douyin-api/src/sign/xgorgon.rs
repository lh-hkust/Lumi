//! `X-Gorgon` (0404) — Douyin App-API request signature.
//!
//! Reference: jiji262/douyin-downloader (MIT License), `utils/xgorgon.py`,
//! itself a rewrite of Ivan494/douyin-live-recorder `src/signer/gorgon.py`
//! (MIT) — byte-identical on the same inputs per its test suite.
//!
//! Pipeline: first 4 MD5 bytes each of query/body/cookie (empty ones zeroed),
//! plus 4 zero bytes and a big-endian khronos, form a 20-byte payload; a
//! permutation-table scramble and a nibble-swap/bit-reverse/xor finalize
//! produce the digest, prefixed `0404{key[7]:02x}{key[3]:02x}0001`.
//!
//! Used for the App-API detail fallback for daily (Story25) works that the
//! web endpoint filters; the app also sends the same `khronos` in the
//! `X-Khronos` header.

use std::sync::OnceLock;

/// Key driving the permutation table (and its `d0e4` prefix bytes).
const KEY: [u8; 8] = [0x1E, 0x00, 0xE0, 0xE4, 0x93, 0x45, 0x01, 0xD0];

/// Payload length: 5 words of 4 bytes (query / body / cookie / 0 / khronos).
const PAYLOAD_LEN: usize = 20;

/// Marker value that resets the table carry in the reference (`0x55`).
const RESET_MARKER: u8 = 0x55;

/// The reference's `_build_table()` permutation table, derived from `KEY`
/// only. The build keeps the reference's quirky carry handling exactly:
/// `elif carry:` treats a carried `0` as falsy (no carry).
fn build_table() -> [u8; 256] {
    let mut table: [u8; 256] = core::array::from_fn(|index| index as u8);
    let mut carry: Option<u8> = None;
    for i in 0..256u32 {
        let value: u8 = if i == 0 {
            0
        } else if let Some(c) = carry.filter(|c| *c != 0) {
            c
        } else {
            table[i as usize - 1]
        };
        let value = if value == RESET_MARKER && i != 1 && carry != Some(RESET_MARKER) {
            0
        } else {
            value
        };
        let index = (u32::from(value) + i + u32::from(KEY[i as usize % KEY.len()])) % 256;
        carry = if index < i { Some(index as u8) } else { None };
        table[i as usize] = table[index as usize];
    }
    table
}

/// The permutation table, built once.
fn table() -> &'static [u8; 256] {
    static TABLE: OnceLock<[u8; 256]> = OnceLock::new();
    TABLE.get_or_init(build_table)
}

/// The reference `_scramble`: mutates a working copy of the table while
/// picking; note `previous` accumulates over the *static* table's values.
fn scramble(payload: &[u8; PAYLOAD_LEN]) -> [u8; PAYLOAD_LEN] {
    let static_table = table();
    let mut work = *static_table;
    let mut out = *payload;
    let mut previous: u8 = 0;
    for i in 0..PAYLOAD_LEN {
        previous = static_table[i + 1].wrapping_add(previous);
        let picked = work[usize::from(previous)];
        work[i + 1] = picked;
        out[i] = payload[i] ^ work[usize::from(picked.wrapping_add(picked))];
    }
    out
}

/// Reverses the 8 bits of a byte (the reference `_reverse_bits`).
fn reverse_bits(value: u8) -> u8 {
    value.reverse_bits()
}

/// The reference `_finalize`: in-place nibble-swap, xor with the next (for
/// the last slot, the already-updated first) byte, bit-reverse, invert.
fn finalize(data: &mut [u8; PAYLOAD_LEN]) {
    for i in 0..PAYLOAD_LEN {
        let swapped = ((data[i] & 0x0F) << 4) | (data[i] >> 4);
        let mixed = reverse_bits(swapped ^ data[(i + 1) % PAYLOAD_LEN]) ^ PAYLOAD_LEN as u8;
        data[i] = !mixed;
    }
}

/// First 4 MD5 bytes of a UTF-8 string (the reference `_md5_word`).
fn md5_word(text: &str) -> [u8; 4] {
    let digest = md5::compute(text.as_bytes());
    let mut word = [0u8; 4];
    word.copy_from_slice(&digest.0[..4]);
    word
}

/// First 4 MD5 bytes, or zeros for an empty input (the reference
/// `_optional_md5_word`).
fn optional_md5_word(text: &str) -> [u8; 4] {
    if text.is_empty() {
        [0; 4]
    } else {
        md5_word(text)
    }
}

/// Computes the `X-Gorgon` (0404) token.
///
/// `query` is the query string exactly as sent; `khronos` is the same
/// second-granularity timestamp that must ride the `X-Khronos` header;
/// `body`/`cookie` are hashed in when non-empty.
pub fn x_gorgon(query: &str, khronos: u32, body: &str, cookie: &str) -> String {
    let mut payload = [0u8; PAYLOAD_LEN];
    payload[0..4].copy_from_slice(&md5_word(query));
    payload[4..8].copy_from_slice(&optional_md5_word(body));
    payload[8..12].copy_from_slice(&optional_md5_word(cookie));
    // payload[12..16] stays zero (the reference's fixed zero word).
    payload[16..20].copy_from_slice(&khronos.to_be_bytes());

    let mut digest = scramble(&payload);
    finalize(&mut digest);

    let mut out = String::with_capacity(44);
    out.push_str("0404");
    out.push_str(&format!("{:02x}{:02x}", KEY[7], KEY[3]));
    out.push_str("0001");
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reference test suite's own known-good vectors (from Ivan494's
    /// gorgon.py), kept here as a second, independent cross-check besides
    /// the golden fixtures.
    #[test]
    fn matches_reference_test_vectors() {
        let cases = [
            (
                "aweme_id=7712098280662909291&aid=1128&device_id=1",
                1764300000,
                "",
                "",
                "0404d0e400019d208d1c1704a5760372721ccf34c46291da37dc",
            ),
            (
                "aid=1128&app_name=aweme",
                1764300123,
                r#"{"magic_tag":"ss_app_log","header":{"aid":1128}}"#,
                "",
                "0404d0e40001f39731638b4558bd0372721ccf34c462915ae277",
            ),
            (
                "a=1&b=2",
                1700000001,
                "",
                "sessionid=abc",
                "0404d0e40001117d92271704a58bb48e0041cf34c452cc98ca95",
            ),
            (
                "",
                1764300000,
                "",
                "",
                "0404d0e4000140561b1d1704a5760372721ccf34c46291da3767",
            ),
        ];
        for (query, khronos, body, cookie, expected) in cases {
            assert_eq!(x_gorgon(query, khronos, body, cookie), expected);
        }
    }

    #[test]
    fn token_changes_with_query_and_khronos() {
        let base = x_gorgon("a=1", 1_764_300_000, "", "");
        assert_ne!(x_gorgon("a=2", 1_764_300_000, "", ""), base);
        assert_ne!(x_gorgon("a=1", 1_764_300_001, "", ""), base);
        assert_ne!(x_gorgon("a=1", 1_764_300_000, "body", ""), base);
        assert_ne!(x_gorgon("a=1", 1_764_300_000, "", "cookie"), base);
    }

    #[test]
    fn prefix_and_length_are_stable() {
        let token = x_gorgon("a=1", 0, "", "");
        assert!(token.starts_with("0404d0e40001"), "got {token}");
        // 4 (version) + 4 (two key bytes) + 4 (fixed) + 40 (20-byte digest) hex chars.
        assert_eq!(token.len(), 52);
        assert!(token.chars().all(|ch| ch.is_ascii_hexdigit()));
    }

    #[test]
    fn khronos_boundaries_hash_without_panicking() {
        assert_eq!(x_gorgon("a=1", 0, "", "").len(), 52);
        assert_eq!(x_gorgon("a=1", u32::MAX, "", "").len(), 52);
        assert_ne!(
            x_gorgon("a=1", 0, "", ""),
            x_gorgon("a=1", u32::MAX, "", "")
        );
    }
}
