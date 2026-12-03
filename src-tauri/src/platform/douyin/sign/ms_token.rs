//! msToken — the request parameter every web endpoint carries.
//!
//! Reference: jiji262/douyin-downloader (MIT License),
//! `auth/ms_token_manager.py` (`MsTokenManager`).
//!
//! Scope of this module (T 1.2): the **fallback token composition** — when no
//! real msToken is available, requests still carry a well-formed
//! `<182 chars from the 62-letter alphabet>==` token (184 chars) so the
//! parameter shape stays complete, exactly like the reference's
//! `gen_false_ms_token`. Fetching a *real* token from the mssdk endpoint is a
//! network concern that belongs to the douyin adapter's API client (T 1.4),
//! same as the manager's remote-config probing in the reference.

use rand::Rng;

use super::error::{SignError, SignResult};

/// The fallback token alphabet: Python's `string.ascii_letters +
/// string.digits` (lowercase, uppercase, then digits).
pub const MS_TOKEN_ALPHABET: &str =
    "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// Number of alphabet draws in a fallback token (plus the `==` suffix → 184).
const FALLBACK_CHARS: usize = 182;

/// A token is considered well-formed when its trimmed length is 164 or 184 —
/// the two lengths the reference accepts (`_is_valid_ms_token`).
pub fn is_valid_ms_token(token: &str) -> bool {
    let trimmed = token.trim();
    matches!(trimmed.len(), 164 | 184)
}

/// Composes a fallback token from explicit alphabet draws.
///
/// This is the byte-exact replay interface: the same draws (indices into
/// `alphabet`) always produce the same token string, so the golden fixtures
/// pin the composition logic against the Python original. Errors when a draw
/// falls outside the alphabet (a caller bug — [`gen_false_ms_token`] never
/// produces one).
pub fn compose_false_ms_token(alphabet: &str, picks: &[usize]) -> SignResult<String> {
    let letters: Vec<char> = alphabet.chars().collect();
    let mut token = String::with_capacity(picks.len() + 2);
    for &pick in picks {
        let letter = *letters.get(pick).ok_or(SignError::InvalidInput {
            reason: "ms_token draw is outside the alphabet",
        })?;
        token.push(letter);
    }
    token.push_str("==");
    Ok(token)
}

/// Generates a fresh fallback token from `rng`, mirroring the reference's
/// `gen_false_ms_token` (182 uniform alphabet draws + `==`).
pub fn gen_false_ms_token(rng: &mut impl Rng) -> String {
    let picks: Vec<usize> = (0..FALLBACK_CHARS)
        .map(|_| rng.random_range(0..MS_TOKEN_ALPHABET.chars().count()))
        .collect();
    compose_false_ms_token(MS_TOKEN_ALPHABET, &picks)
        .expect("the built-in alphabet covers every draw")
}

#[cfg(test)]
mod tests {
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    use super::*;

    #[test]
    fn alphabet_matches_pythons_string_module() {
        // string.ascii_letters + string.digits, pasted from a Python 3.13 run.
        let python_alphabet = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        assert_eq!(MS_TOKEN_ALPHABET, python_alphabet);
        assert_eq!(MS_TOKEN_ALPHABET.chars().count(), 62);
    }

    #[test]
    fn generated_tokens_have_the_fallback_shape() {
        let mut rng = StdRng::seed_from_u64(7);
        for _ in 0..5 {
            let token = gen_false_ms_token(&mut rng);
            assert_eq!(token.len(), 184, "got {token}");
            assert!(token.ends_with("=="));
            assert!(token[..182]
                .chars()
                .all(|ch| MS_TOKEN_ALPHABET.contains(ch)));
            assert!(is_valid_ms_token(&token));
        }
    }

    #[test]
    fn seeded_generation_is_deterministic() {
        let a = gen_false_ms_token(&mut StdRng::seed_from_u64(2026));
        let b = gen_false_ms_token(&mut StdRng::seed_from_u64(2026));
        assert_eq!(a, b);
        assert_ne!(a, gen_false_ms_token(&mut StdRng::seed_from_u64(2027)));
    }

    #[test]
    fn composition_rejects_out_of_alphabet_draws() {
        let err = compose_false_ms_token("abc", &[0, 3]).expect_err("draw 3 outside abc");
        assert!(matches!(err, SignError::InvalidInput { .. }), "got {err:?}");
    }

    #[test]
    fn validity_accepts_the_reference_lengths_only() {
        let fake = |len: usize| "x".repeat(len);
        assert!(is_valid_ms_token(&fake(164)));
        assert!(is_valid_ms_token(&fake(184)));
        assert!(is_valid_ms_token(&format!(" {} ", fake(164))));
        assert!(!is_valid_ms_token(&fake(163)));
        assert!(!is_valid_ms_token(&fake(182)));
        assert!(!is_valid_ms_token(""));
        assert!(!is_valid_ms_token("   "));
    }
}
