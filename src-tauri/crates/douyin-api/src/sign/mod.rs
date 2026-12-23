//! Douyin sign engine (Rust native) — the crate-local port of the reference
//! project's four signature algorithms plus the msToken manager.
//!
//! Reference: jiji262/douyin-downloader (MIT License):
//!
//! | Algorithm | Purpose | Reference module | This port |
//! |-----------|---------|------------------|-----------|
//! | websign | Argus gate (`x-secsdk-web-signature`) | `utils/websign.py` | [`websign`] |
//! | X-Bogus | web API request signing | `utils/xbogus.py` | [`xbogus`] |
//! | X-Gorgon (0404) | App API request signing | `utils/xgorgon.py` | [`xgorgon`] |
//! | a_bogus | replacement web signature | `utils/abogus.py` (`ABogus`) | [`abogus`] |
//! | fingerprint | browser fingerprint generation | `utils/abogus.py` (`BrowserFingerprintGenerator`) | [`fingerprint`] |
//! | msToken | msToken acquisition + fallback | `auth/ms_token_manager.py` + `auth/ms_token_conf.py` | [`ms_token`] |
//!
//! # Porting calibre
//!
//! * Every algorithm is a line-by-line port of its Python reference; the
//!   correspondence is documented per module. Byte-exact parity with the
//!   Python original is pinned by golden fixtures in
//!   `tests/fixtures/golden/sign/` (inputs fixed → expected outputs recorded
//!   by running the reference; see the fixtures README for the regeneration
//!   method), driven by `tests/sign_golden.rs`.
//! * Salts are **parameters, not constants**: the ABogus salt (`cus`/`dhzx`)
//!   and the Argus secsdk salt rotate on the platform, so every entry point
//!   takes them from the caller. Config loading (`sign_config.toml`) stays
//!   on the application side — this crate never reads a config file.
//! * The one intentional dependency divergence from the reference: the
//!   reference's `MsTokenManager` loads the remote F2 conf via `pyyaml`; this
//!   port hand-rolls a purpose-built ~100-line YAML-subset parser
//!   ([`ms_token::conf`]) instead of adding a YAML crate — the remote document
//!   only ever needs the six known fields under `f2.douyin.msToken`, and the
//!   no-new-external-dependencies red line makes a full YAML implementation
//!   a worse trade than a fixture-tested niche parser.
//! * Failures surface as explicit [`SignError`] values; fallback decisions
//!   (`a_bogus` failure → `X-Bogus` retry, real msToken failure → random
//!   fallback) belong to the callers, exactly like the reference.

pub mod abogus;
pub mod error;
pub mod fingerprint;
pub mod ms_token;
pub mod websign;
pub mod xbogus;
pub mod xgorgon;

pub use error::{SignError, SignResult};

/// RC4 keystream encryption (the KSA/PRGA both the XBogus and ABogus ports
/// use; the reference has it in both modules with byte-identical behavior).
pub(crate) fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut state: [u8; 256] = core::array::from_fn(|index| index as u8);
    let mut j: u8 = 0;
    for i in 0..256 {
        j = j.wrapping_add(state[i]).wrapping_add(key[i % key.len()]);
        state.swap(i, usize::from(j));
    }
    let mut i: u8 = 0;
    let mut j: u8 = 0; // the PRGA restarts from i = j = 0, like the reference.
    let mut out = Vec::with_capacity(data.len());
    for &byte in data {
        i = i.wrapping_add(1);
        j = j.wrapping_add(state[usize::from(i)]);
        state.swap(usize::from(i), usize::from(j));
        let keystream =
            state[usize::from(state[usize::from(i)].wrapping_add(state[usize::from(j)]))];
        out.push(byte ^ keystream);
    }
    out
}

/// Converts a string to its character codes, erroring above U+00FF.
///
/// Both reference implementations ultimately reduce the user agent to a byte
/// per character (XBogus via an explicit `ISO-8859-1` encode, ABogus via
/// `ord(char)` into `bytes()`); a character above U+00FF raises there, so the
/// port turns it into [`SignError::InvalidInput`] instead of truncating.
pub(crate) fn latin1_codes(input: &str) -> SignResult<Vec<u8>> {
    input
        .chars()
        .map(|ch| {
            let code = u32::from(ch);
            u8::try_from(code).map_err(|_| SignError::InvalidInput {
                reason: "sign input contains a character above U+00FF",
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RC4 known-answer verified against the reference implementation
    /// (`utils/xbogus.py _rc4_encrypt(b"Key", b"Plaintext")`); it is also the
    /// classic RC4 spec test vector BBF316E8D940AF0AD3.
    #[test]
    fn rc4_matches_known_answer() {
        assert_eq!(
            rc4(b"Key", b"Plaintext"),
            [0xbb, 0xf3, 0x16, 0xe8, 0xd9, 0x40, 0xaf, 0x0a, 0xd3]
        );
    }

    #[test]
    fn latin1_codes_accepts_only_the_reference_domain() {
        assert_eq!(latin1_codes("café").expect("latin-1 range"), b"caf\xe9");
        let err = latin1_codes("中文").expect_err("above U+00FF must error");
        assert!(matches!(err, SignError::InvalidInput { .. }), "got {err:?}");
    }
}
