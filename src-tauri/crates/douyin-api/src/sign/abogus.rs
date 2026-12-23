//! `a_bogus` — Douyin's replacement web signature.
//!
//! Reference: jiji262/douyin-downloader (MIT License), `utils/abogus.py`
//! (originally JohnserfSeed's ABogus, Apache-2.0, via the F2 project).
//!
//! Pipeline: SM3 (salted, double-hashed) of params/body, SM3 of a custom
//! Base64 of an RC4-encrypted user agent → fixed 44-slot parameter array
//! (`ab_dir`) interleaved with the browser fingerprint bytes and an XOR
//! checksum → stateful byte transform over a 256-slot permutation array →
//! a 12-byte pseudo-random prefix → custom Base64 packing.
//!
//! Every nondeterministic input the Python version draws itself is an
//! explicit field of [`ABogusRequest`] (wall-clock timestamps and random
//! draws) so the golden fixtures can pin them; the runtime caller supplies
//! live values. The salt arrives as a call-site parameter — the application
//! loads it from its `sign_config.toml` (`douyin.abogus_salt`; `cus` on the
//! builds the reference ports, `dhzx` on newer ones); this crate stays a
//! pure algorithm and reads no config file.

use super::error::SignResult;
use super::{latin1_codes, rc4};

/// RC4 key applied to the user agent (`\x00\x01\x0e` in the reference).
const UA_KEY: [u8; 3] = [0x00, 0x01, 0x0e];

/// Web `aid` of the douyin site (an algorithm constant of the reference).
const AID: u32 = 6383;

/// `pageId` (0 on the ported build; the 1.0.1.19 note mentions 6241).
const PAGE_ID: u32 = 0;

/// Request-shape options `[0, 1, 14]`: GET uses `[0, 1, 8]`, POST `[0, 1,
/// 14]`; the reference hardcodes 14 (compatible with 8, POST also encodes
/// params) — kept as-is, documented, not a rotating value.
const OPTIONS: [u32; 3] = [0, 1, 14];

/// Packing alphabet #0 (used for the final a_bogus encoding).
const CHARACTER: &str = "Dkdpgh2ZmsQB80/MfvV36XI1R45-WUAlEixNLwoqYTOPuzKFjJnry79HbGcaStCe";

/// Packing alphabet #1 (used for the user-agent digest encoding).
const CHARACTER_2: &str = "ckdp1h4ZKsUB80/Mfvw36XIgR25+WQAlEi7NLboqYTOPuzmFjJnryx9HVGDaStCe";

/// Default UA mirroring the reference (`ABogus.__init__`).
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36 Edg/130.0.0.0";

/// The 44 `ab_dir` slots that feed the byte stream, in the reference's
/// `sort_index` order.
const SORT_INDEX: [usize; 44] = [
    18, 20, 52, 26, 30, 34, 58, 38, 40, 53, 42, 21, 27, 54, 55, 31, 35, 57, 39, 41, 43, 22, 28, 32,
    60, 36, 23, 29, 33, 37, 44, 45, 59, 46, 47, 48, 49, 50, 24, 25, 65, 66, 70, 71,
];

/// The 44 `ab_dir` slots folded into the trailing XOR checksum byte.
const SORT_INDEX_2: [usize; 44] = [
    18, 20, 26, 30, 34, 38, 40, 42, 21, 27, 31, 35, 39, 41, 43, 22, 28, 32, 36, 23, 29, 33, 37, 44,
    45, 46, 47, 48, 49, 50, 24, 25, 52, 53, 54, 55, 57, 58, 59, 60, 65, 66, 70, 71,
];

/// The reference's 256-slot permutation array (`CryptoUtility.big_array`) —
/// mutated by [`transform_bytes`], so every call starts from a fresh copy
/// (the reference builds a fresh `ABogus` per request).
#[rustfmt::skip]
const BIG_ARRAY: [u8; 256] = [
    121, 243,  55, 234, 103,  36,  47, 228,  30, 231, 106,   6, 115,  95,  78, 101, 250, 207, 198,  50,
    139, 227, 220, 105,  97, 143,  34,  28, 194, 215,  18, 100, 159, 160,  43,   8, 169, 217, 180, 120,
    247,  45,  90,  11,  27, 197,  46,   3,  84,  72,   5,  68,  62,  56, 221,  75, 144,  79,  73, 161,
    178,  81,  64, 187, 134, 117, 186, 118,  16, 241, 130,  71,  89, 147, 122, 129,  65,  40,  88, 150,
    110, 219, 199, 255, 181, 254,  48,   4, 195, 248, 208,  32, 116, 167,  69, 201,  17, 124, 125, 104,
     96,  83,  80, 127, 236, 108, 154, 126, 204,  15,  20, 135, 112, 158,  13,   1, 188, 164, 210, 237,
    222,  98, 212,  77, 253,  42, 170, 202,  26,  22,  29, 182, 251,  10, 173, 152,  58, 138,  54, 141,
    185,  33, 157,  31, 252, 132, 233, 235, 102, 196, 191, 223, 240, 148,  39, 123,  92,  82, 128, 109,
     57,  24,  38, 113, 209, 245,   2, 119, 153, 229, 189, 214, 230, 174, 232,  63,  52, 205,  86, 140,
     66, 175, 111, 171, 246, 133, 238, 193,  99,  60,  74,  91, 225,  51,  76,  37, 145, 211, 166, 151,
    213, 206,   0, 200, 244, 176, 218,  44, 184, 172,  49, 216,  93, 168,  53,  21, 183,  41,  67,  85,
    224, 155, 226, 242,  87, 177, 146,  70, 190,  12, 162,  19, 137, 114,  25, 165, 163, 192,  23,  59,
      9,  94, 179, 107,  35,   7, 142, 131, 239, 203, 149, 136,  61, 249,  14, 156,
];

/// One `a_bogus` computation. Every value the Python version draws from
/// `time`/`random` internally is an explicit field so tests can pin them
/// (the runtime caller supplies live values).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ABogusRequest<'a> {
    /// Request query string, without the signature parameter.
    pub params: &'a str,
    /// Request body (empty for GET).
    pub body: &'a str,
    /// User agent (the reference's default when the caller's UA is empty).
    pub user_agent: &'a str,
    /// Browser fingerprint (the `1536|864|…|Win32`-shaped string; the
    /// reference generates a random one when empty — callers pass theirs).
    pub fingerprint: &'a str,
    /// Wall-clock millisecond timestamp when encryption started.
    pub start_ms: u64,
    /// Wall-clock millisecond timestamp when encryption ended (the two are
    /// the reference's own start/end markers; the gap is tiny but real).
    pub end_ms: u64,
    /// The three `int(random.random() * 10000)` draws feeding the 12-byte
    /// pseudo-random prefix.
    pub random_values: [u16; 3],
}

impl ABogusRequest<'_> {
    fn user_agent(&self) -> &str {
        if self.user_agent.is_empty() {
            DEFAULT_USER_AGENT
        } else {
            self.user_agent
        }
    }
}

/// Draws three runtime random values like the reference's
/// `int(random.random() * 10000)`.
pub fn draw_random_values(rng: &mut impl rand::Rng) -> [u16; 3] {
    let mut values = [0u16; 3];
    for value in &mut values {
        *value = rng.random_range(0..10_000);
    }
    values
}

/// SM3 of a UTF-8 string, salt first (`params_to_array` on a string).
fn sm3_salted(text: &str, salt: &str) -> [u8; 32] {
    sm3_digest(format!("{text}{salt}").as_bytes())
}

/// SM3 of raw bytes (`params_to_array` on a byte array, no salt).
fn sm3_digest(data: &[u8]) -> [u8; 32] {
    use sm3::Digest as _;
    let digest = sm3::Sm3::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// The reference's `StringProcessor.generate_random_bytes`: 12 bytes derived
/// from three `int(random.random() * 10000)` draws.
fn random_bytes(values: &[u16; 3]) -> [u32; 12] {
    let mut out = [0u32; 12];
    for (group, &draw) in values.iter().enumerate() {
        let draw = u32::from(draw);
        let high = draw >> 8;
        out[group * 4] = u32::from((draw as u8) & 0xAA | 1);
        out[group * 4 + 1] = u32::from((draw as u8) & 0x55 | 2);
        out[group * 4 + 2] = u32::from((high as u8) & 0xAA | 5);
        out[group * 4 + 3] = u32::from((high as u8) & 0x55 | 40);
    }
    out
}

/// The reference's `CryptoUtility.transform_bytes`: a stateful XOR walk over
/// a mutating copy of [`BIG_ARRAY`].
///
/// Values stay `u32` because the walk is not byte-bound: the parameter array
/// can carry values above 255 (`start_ms >> 32`), and fingerprint characters
/// can be non-ASCII — the Python original threads them through `chr`/`ord`
/// the same way.
fn transform_bytes(values: &[u32]) -> Vec<u32> {
    let mut big_array = BIG_ARRAY;
    let mut index_b: u8 = big_array[1];
    let mut initial_value: u8 = 0;
    let mut value_e: u8 = 0;
    let mut out = Vec::with_capacity(values.len());
    for (index, &char_value) in values.iter().enumerate() {
        let sum_initial: u8 = if index == 0 {
            initial_value = big_array[usize::from(index_b)];
            let sum = index_b.wrapping_add(initial_value);
            big_array[1] = initial_value;
            big_array[usize::from(index_b)] = index_b;
            sum
        } else {
            initial_value.wrapping_add(value_e)
        };
        let value_f = big_array[usize::from(sum_initial)];
        out.push(char_value ^ u32::from(value_f));

        let pos = (index + 2) % BIG_ARRAY.len();
        value_e = big_array[pos];
        let swapped = usize::from(index_b.wrapping_add(value_e));
        initial_value = big_array[swapped];
        big_array[swapped] = big_array[pos];
        big_array[pos] = initial_value;
        index_b = swapped as u8;
    }
    out
}

/// The reference's `CryptoUtility.base64_encode`: 8 bits per value, packed
/// 6 bits per character into a custom alphabet, plus `=` padding.
fn custom_base64(values: &[u8], alphabet: &str) -> String {
    let alphabet = alphabet.as_bytes();
    let mut bits = String::with_capacity(values.len() * 8);
    for &value in values {
        bits.push_str(&format!("{value:08b}"));
    }
    let padding_length = (6 - bits.len() % 6) % 6;
    bits.push_str(&"0".repeat(padding_length));
    let mut out = String::new();
    for chunk in bits.as_bytes().chunks(6) {
        let index = chunk
            .iter()
            .fold(0usize, |acc, &bit| (acc << 1) + usize::from(bit - b'0'));
        out.push(alphabet[index] as char);
    }
    out.push_str(&"=".repeat(padding_length / 2));
    out
}

/// The reference's `CryptoUtility.abogus_encode`: 3 values packed into 4
/// alphabet characters with early-truncation on short tails, plus `=`
/// padding to a multiple of 4.
fn abogus_encode(values: &[u32], alphabet: &str) -> String {
    let alphabet = alphabet.as_bytes();
    let len = values.len();
    let mut out = String::new();
    let mut i = 0;
    while i < len {
        let mut packed: u64 = u64::from(values[i]) << 16;
        if i + 1 < len {
            packed |= u64::from(values[i + 1]) << 8;
        }
        if i + 2 < len {
            packed |= u64::from(values[i + 2]);
        }
        for (shift, mask) in [
            (18u32, 0xFC_0000u64),
            (12, 0x03_F000),
            (6, 0x0F_C0),
            (0, 0x3F),
        ] {
            if shift == 6 && i + 1 >= len {
                break;
            }
            if shift == 0 && i + 2 >= len {
                break;
            }
            out.push(alphabet[((packed & mask) >> shift) as usize] as char);
        }
        i += 3;
    }
    out.push_str(&"=".repeat((4 - out.len() % 4) % 4));
    out
}

/// Computes the `a_bogus` parameter value for the request.
///
/// `salt` is the ABogus digest salt from `sign_config.toml`
/// (`douyin.abogus_salt`). The only failure mode is a user agent with a
/// character above U+00FF (the Python original raises there too); every
/// other input, including empty params, hashes fine.
pub fn a_bogus(request: &ABogusRequest, salt: &str) -> SignResult<String> {
    let user_agent = request.user_agent();

    // array1/array2: SM3(SM3(params + salt)) / SM3(SM3(body + salt)).
    let array1 = sm3_digest(&sm3_salted(request.params, salt));
    let array2 = sm3_digest(&sm3_salted(request.body, salt));
    // array3: SM3 of the custom-Base64 of the RC4-encrypted user agent
    // (the reference hashes the UTF-8 bytes of the pure-ASCII Base64 string).
    let ua_b64 = custom_base64(&rc4(&UA_KEY, &latin1_codes(user_agent)?), CHARACTER_2);
    let array3 = sm3_digest(ua_b64.as_bytes());

    // ab_dir: 72 slots (Python dict keys 8..=71). The dict's non-byte entries
    // (key 15's config blob, key 19's list) never reach the byte stream —
    // neither sort index reads them — so they stay out of this port.
    let mut ab_dir = [0u32; 72];
    let start = request.start_ms;
    let end = request.end_ms;
    ab_dir[8] = 3;
    ab_dir[18] = 44;
    ab_dir[20] = (start >> 24) as u32 & 255;
    ab_dir[21] = (start >> 16) as u32 & 255;
    ab_dir[22] = (start >> 8) as u32 & 255;
    ab_dir[23] = start as u32 & 255;
    ab_dir[24] = (start >> 32) as u32;
    ab_dir[25] = (start >> 40) as u32;
    ab_dir[26] = OPTIONS[0] >> 24 & 255;
    ab_dir[27] = OPTIONS[0] >> 16 & 255;
    ab_dir[28] = OPTIONS[0] >> 8 & 255;
    ab_dir[29] = OPTIONS[0] & 255;
    // int(options[1] / 256) truncates the float division; for the u32 domain
    // this is integer division.
    ab_dir[30] = (OPTIONS[1] / 256) & 255;
    ab_dir[31] = (OPTIONS[1] % 256) & 255;
    ab_dir[32] = OPTIONS[1] >> 24 & 255;
    ab_dir[33] = OPTIONS[1] >> 16 & 255;
    ab_dir[34] = OPTIONS[2] >> 24 & 255;
    ab_dir[35] = OPTIONS[2] >> 16 & 255;
    ab_dir[36] = OPTIONS[2] >> 8 & 255;
    ab_dir[37] = OPTIONS[2] & 255;
    ab_dir[38] = u32::from(array1[21]);
    ab_dir[39] = u32::from(array1[22]);
    ab_dir[40] = u32::from(array2[21]);
    ab_dir[41] = u32::from(array2[22]);
    ab_dir[42] = u32::from(array3[23]);
    ab_dir[43] = u32::from(array3[24]);
    ab_dir[44] = (end >> 24) as u32 & 255;
    ab_dir[45] = (end >> 16) as u32 & 255;
    ab_dir[46] = (end >> 8) as u32 & 255;
    ab_dir[47] = end as u32 & 255;
    ab_dir[48] = ab_dir[8];
    ab_dir[49] = (end >> 32) as u32;
    ab_dir[50] = (end >> 40) as u32;
    ab_dir[51] = PAGE_ID >> 24 & 255;
    ab_dir[52] = PAGE_ID >> 16 & 255;
    ab_dir[53] = PAGE_ID >> 8 & 255;
    ab_dir[54] = PAGE_ID & 255;
    ab_dir[55] = PAGE_ID;
    ab_dir[56] = AID;
    ab_dir[57] = AID & 255;
    ab_dir[58] = AID >> 8 & 255;
    ab_dir[59] = AID >> 16 & 255;
    ab_dir[60] = AID >> 24 & 255;
    let fp_len = request.fingerprint.chars().count() as u32;
    ab_dir[64] = fp_len;
    ab_dir[65] = fp_len;
    // 66/69/70/71 stay 0 (fixed zeros in the reference).

    let mut sorted_values: Vec<u32> = SORT_INDEX.iter().map(|&slot| ab_dir[slot]).collect();
    let edge_fp_array: Vec<u32> = request.fingerprint.chars().map(u32::from).collect();
    // The reference's xor loop folds SORT_INDEX_2's slots (its pre-loop
    // `(len & 255) >> 8 & 255` starter is always 0 and immediately replaced).
    let ab_xor = SORT_INDEX_2
        .iter()
        .fold(0u32, |acc, &slot| acc ^ ab_dir[slot]);
    sorted_values.extend(edge_fp_array);
    sorted_values.push(ab_xor);

    let mut bytes: Vec<u32> = random_bytes(&request.random_values).to_vec();
    bytes.extend(transform_bytes(&sorted_values));
    Ok(abogus_encode(&bytes, CHARACTER))
}

#[cfg(test)]
mod tests {
    use super::super::error::SignError;
    use super::*;

    fn request<'a>() -> ABogusRequest<'a> {
        ABogusRequest {
            params: "device_platform=webapp&aid=6383&aweme_id=7380308675841297704",
            body: "",
            user_agent: DEFAULT_USER_AGENT,
            fingerprint: "1536|864|1536|939|0|30|0|0|1536|864|1920|1080|1536|864|24|24|Win32",
            start_ms: 1_735_000_000_500,
            end_ms: 1_735_000_000_750,
            random_values: [1234, 5678, 9000],
        }
    }

    #[test]
    fn token_shape_is_stable() {
        let token = a_bogus(&request(), "cus").expect("request signs");
        assert!(
            (150..=200).contains(&token.len()),
            "a_bogus is a ~164-char token, got {} ({token})",
            token.len()
        );
        assert!(token.chars().all(|ch| CHARACTER.contains(ch) || ch == '='));
    }

    #[test]
    fn token_changes_with_every_pinned_input() {
        let base = a_bogus(&request(), "cus").expect("signs");
        let changed = |req: ABogusRequest| a_bogus(&req, "cus").expect("signs");
        assert_ne!(
            changed({
                let mut r = request();
                r.params = "device_platform=webapp&aid=6383&aweme_id=1";
                r
            }),
            base
        );
        assert_ne!(
            changed({
                let mut r = request();
                r.body = "aweme_type=0&item_id=7467485482314763572";
                r
            }),
            base
        );
        assert_ne!(
            changed({
                let mut r = request();
                r.user_agent = "other-agent/1.0";
                r
            }),
            base
        );
        assert_ne!(
            changed({
                let mut r = request();
                r.fingerprint =
                    "1536|864|1536|939|0|30|0|0|1536|864|1920|1080|1536|864|24|24|MacIntel";
                r
            }),
            base
        );
        assert_ne!(
            changed({
                let mut r = request();
                r.start_ms += 1;
                r
            }),
            base
        );
        assert_ne!(
            changed({
                let mut r = request();
                r.end_ms += 1;
                r
            }),
            base
        );
        assert_ne!(
            changed({
                let mut r = request();
                r.random_values = [1, 2, 3];
                r
            }),
            base
        );
        assert_ne!(a_bogus(&request(), "dhzx").expect("signs"), base);
    }

    #[test]
    fn empty_params_and_unicode_sign_without_panicking() {
        let mut empty = request();
        empty.params = "";
        let token = a_bogus(&empty, "cus").expect("empty params hash fine");
        assert!(!token.is_empty());

        let mut unicode = request();
        unicode.params = "keyword=拾光收藏&测试=试炼";
        unicode.fingerprint = "1536|864|24|24|Win32|测试";
        assert!(a_bogus(&unicode, "cus").is_ok());
    }

    #[test]
    fn user_agent_above_latin1_errors() {
        let mut bad = request();
        bad.user_agent = "agent-with-中文";
        let err = a_bogus(&bad, "cus").expect_err("above U+00FF must error");
        assert!(matches!(err, SignError::InvalidInput { .. }), "got {err:?}");
    }

    #[test]
    fn random_bytes_match_the_reference_formula() {
        // Cross-checked against the reference's generate_random_bytes with
        // random.random() pinned to [0.1234, 0.5678, 0.9] (draws 1234/5678/9000).
        assert_eq!(
            random_bytes(&[1234, 5678, 9000]),
            [131, 82, 5, 44, 43, 6, 7, 60, 41, 2, 39, 41]
        );
    }
}
