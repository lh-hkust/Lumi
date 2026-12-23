//! `x-secsdk-web-signature` — Douyin's Argus gate signature.
//!
//! Reference: jiji262/douyin-downloader (MIT License), `utils/websign.py`.
//!
//! Formula: `md5({uifid}_{timestamp}_{盐}_{签名前的完整查询串})`. The salt
//! comes from the page's secsdk-strategy string table and is rotated by the
//! platform — it is an input here (the application loads it from its
//! `sign_config.toml`, `douyin.secsdk_salt`), never a compiled-in constant.
//! `uifid` is the `UIFID_TEMP` (preferred) or `UIFID` cookie value.
//!
//! Field notes measured in the reference (2026-11-28): the signature must
//! be appended **last** in the query string and `uifid` must also ride the
//! request headers; sending only one side gets a 403.

use super::error::{SignError, SignResult};
/// Query-string parameter name carrying the signature.
pub const SIGNATURE_PARAM: &str = "x-secsdk-web-signature";

/// Cookie keys probed for the uifid, in preference order (the page SDK uses
/// `UIFID_TEMP`; some exported cookies only carry `UIFID`).
pub const UIFID_COOKIE_KEYS: [&str; 2] = ["UIFID_TEMP", "UIFID"];

/// Cookie key both `verifyFp` and `fp` are taken from, matching the page.
pub const VERIFY_FP_COOKIE_KEY: &str = "s_v_web_id";

/// Picks the uifid out of cookie pairs: first `UIFID_TEMP`, then `UIFID`,
/// first non-empty (trimmed) value wins.
///
/// Mirrors the reference `uifid_from_cookies` (`Mapping.get`) exactly:
/// the key lookup is **case-sensitive** (`UIFID_TEMP`/`UIFID` only), and a
/// pair list behaves like a Python dict built from it — the **last** pair
/// for a key decides its value (an earlier non-empty duplicate is shadowed
/// by a later empty one, like `dict(pairs)` would be).
pub fn uifid_from_cookies(cookies: &[(&str, &str)]) -> String {
    for key in UIFID_COOKIE_KEYS {
        // Last pair wins: dict-construction semantics, then `cookies.get(key)`.
        if let Some((_, value)) = cookies.iter().rev().find(|(name, _)| *name == key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    String::new()
}

/// The raw gate signature: `md5({uifid}_{timestamp}_{salt}_{query})`.
///
/// `timestamp` is the same value that must ride the `timestamp=` query
/// parameter (seconds, as a string).
pub fn web_signature(uifid: &str, timestamp: &str, query: &str, salt: &str) -> String {
    let raw = format!("{uifid}_{timestamp}_{salt}_{query}");
    format!("{:x}", md5::compute(raw.as_bytes()))
}

/// Completes an already-a_bogus-signed URL: appends `verifyFp`/`fp` (when a
/// verify-fp cookie exists), then `timestamp`, then the gate signature last.
///
/// The signature covers the whole query string **before** the signature
/// parameter, so the caller must send the returned URL byte-identically.
///
/// Errors when `url` carries no `?` — the reference raises `IndexError`
/// there, so this port turns it into an explicit [`SignError::InvalidInput`].
pub fn sign_web_url(
    url: &str,
    uifid: &str,
    verify_fp: Option<&str>,
    timestamp: u64,
    salt: &str,
) -> SignResult<String> {
    let ts = timestamp.to_string();
    let mut extra: Vec<String> = Vec::new();
    // Empty verify-fp means "no s_v_web_id cookie" → both params are skipped,
    // exactly like the reference's truthiness check.
    if let Some(fp) = verify_fp.filter(|fp| !fp.is_empty()) {
        let quoted = percent_encode(fp);
        extra.push(format!("verifyFp={quoted}"));
        extra.push(format!("fp={quoted}"));
    }
    extra.push(format!("timestamp={ts}"));
    let signed = format!("{url}&{}", extra.join("&"));
    let query = signed
        .split_once('?')
        .map(|(_, query)| query)
        .ok_or(SignError::InvalidInput {
            reason: "sign_web_url requires a URL with a query part ('?')",
        })?;
    Ok(format!(
        "{signed}&{SIGNATURE_PARAM}={}",
        web_signature(uifid, &ts, query, salt)
    ))
}

/// Percent-encodes everything outside Python's `quote(safe="")` unreserved
/// set (`A-Za-z0-9_.-~`), uppercase hex — the encoding the page-side SDK
/// applies to the verify-fp value.
fn percent_encode(input: &str) -> String {
    fn is_unreserved(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'~')
    }
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        if is_unreserved(byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SALT_A: &str = "A96D855A08C0A9707F8BEF0D9A527E4E";

    #[test]
    fn uifid_prefers_temp_and_falls_back() {
        assert_eq!(
            uifid_from_cookies(&[("UIFID_TEMP", " t "), ("UIFID", "u")]),
            "t"
        );
        assert_eq!(uifid_from_cookies(&[("UIFID", "u")]), "u");
        assert_eq!(
            uifid_from_cookies(&[("UIFID_TEMP", ""), ("msToken", "x")]),
            ""
        );
        assert_eq!(uifid_from_cookies(&[]), "");
    }

    /// The reference looks cookies up case-sensitively (`Mapping.get`), so a
    /// differently-cased key never matches — exactly like Python here.
    #[test]
    fn uifid_lookup_is_case_sensitive_like_the_reference() {
        // "uifid_temp" is not "UIFID_TEMP": the temp probe misses, UIFID hits.
        assert_eq!(
            uifid_from_cookies(&[("uifid_temp", "lower"), ("UIFID", "exact")]),
            "exact"
        );
        // Neither key matches at all → empty.
        assert_eq!(
            uifid_from_cookies(&[("uifid", "lower"), ("msToken", "x")]),
            ""
        );
    }

    /// A pair list behaves like the Python dict built from it: the last pair
    /// for a key decides its value — a later empty value shadows an earlier
    /// non-empty one, and a later value replaces an earlier one.
    #[test]
    fn uifid_duplicate_keys_follow_dict_last_pair_wins() {
        assert_eq!(
            uifid_from_cookies(&[("UIFID", "first"), ("UIFID", "second")]),
            "second"
        );
        // The later blank value wins the key and yields nothing — the
        // reference's `cookies.get(key) or ""` sees "", never "real".
        assert_eq!(uifid_from_cookies(&[("UIFID", "real"), ("UIFID", " ")]), "");
    }

    #[test]
    fn signature_is_the_documented_md5_formula() {
        // Expected recomputed independently: md5(f"u1_1700000000_{SALT_A}_a=1&b=2").
        let expected = md5_hex(format!("u1_1700000000_{SALT_A}_a=1&b=2").as_bytes());
        assert_eq!(
            web_signature("u1", "1700000000", "a=1&b=2", SALT_A),
            expected
        );
    }

    fn md5_hex(data: &[u8]) -> String {
        format!("{:x}", md5::compute(data))
    }

    #[test]
    fn signature_changes_with_the_salt() {
        let with_a = web_signature("u1", "1700000000", "a=1", SALT_A);
        let with_b = web_signature(
            "u1",
            "1700000000",
            "a=1",
            "B7F1E2D3C4A59687F8B6A5C9E0D2F1A3",
        );
        assert_ne!(with_a, with_b);
    }

    #[test]
    fn url_signature_appends_fp_timestamp_then_signature_last() {
        let url =
            "https://www.douyin.com/aweme/v1/web/aweme/detail/?aweme_id=1&uifid=u1&a_bogus=ab/c=";
        let signed = sign_web_url(url, "u1", Some("verify_x"), 1_700_000_000, SALT_A)
            .expect("url with query signs");
        let (unsigned, signature) = signed
            .rsplit_once(&format!("&{SIGNATURE_PARAM}="))
            .expect("signature rides last");
        assert_eq!(unsigned, "https://www.douyin.com/aweme/v1/web/aweme/detail/?aweme_id=1&uifid=u1&a_bogus=ab/c=&verifyFp=verify_x&fp=verify_x&timestamp=1700000000");
        let query = unsigned.split_once('?').expect("query part").1;
        assert_eq!(signature, web_signature("u1", "1700000000", query, SALT_A));
    }

    #[test]
    fn url_signature_quotes_the_verify_fp() {
        let signed = sign_web_url("https://h/p?a=1", "u1", Some("verify+/x y"), 5, SALT_A)
            .expect("url with query signs");
        assert!(
            signed.contains("verifyFp=verify%2B%2Fx%20y"),
            "verify-fp must be percent-encoded like Python quote(safe=\"\"), got: {signed}"
        );
    }

    #[test]
    fn url_signature_skips_fp_and_errors_without_query() {
        let signed =
            sign_web_url("https://h/p?a=1", "u1", None, 5, SALT_A).expect("url with query signs");
        assert!(signed.starts_with("https://h/p?a=1&timestamp=5&"));
        assert!(!signed.contains("verifyFp="));

        let err = sign_web_url("https://h/p-no-query", "u1", None, 5, SALT_A)
            .expect_err("URL without '?' must be rejected");
        assert!(matches!(err, SignError::InvalidInput { .. }), "got {err:?}");
    }
}
