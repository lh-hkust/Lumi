//! msToken — the request parameter every douyin web endpoint carries.
//!
//! Reference: jiji262/douyin-downloader (MIT License),
//! `auth/ms_token_manager.py` (`MsTokenManager`) +
//! `auth/ms_token_conf.py` (`BUNDLED_MS_TOKEN_CONF`).
//!
//! Two sources, in the reference's order:
//!
//! 1. **Real msToken** — a POST to the mssdk endpoint (the URL and payload
//!    template live in the F2 project's `conf.yaml` under
//!    `f2.douyin.msToken`); the token rides the response's `Set-Cookie`
//!    (`msToken=…`) and is accepted at trimmed length 164 or 184
//!    (`_is_valid_ms_token`).
//! 2. **Fallback** — 182 random letters/digits plus `==` (184 chars), so the
//!    parameter shape stays complete even when mssdk is unreachable
//!    (`gen_false_ms_token`).
//!
//! # Caching and stampede protection (reference class-level state)
//!
//! The reference keeps the conf cache and the generated-token cache as
//! **class** attributes with a cross-instance lock — its sidecar rebuilds
//! `DouyinAPIClient` (and with it the manager) per request, so per-instance
//! state would re-probe the remote conf on every refresh. This port holds
//! the same state inside one manager behind a [`tokio::sync::Mutex`]: the
//! application constructs **one** manager and shares it (`Arc`), which
//! gives the same serialization the class-level lock provides. Inside the
//! lock (held across the network probes, exactly like the reference's
//! `_generation_lock`):
//!
//! * generated tokens live 60 s per cookie-scope key
//!   (`sha256` of the canonical `{cookies, user_agent}` JSON);
//! * one failed generation backs every caller off for 300 s — during the
//!   backoff `ensure_ms_token` answers the fallback without touching the
//!   network.
//!
//! The remote conf itself is cached 1 h with a 300 s failure backoff and a
//! bundled last-resort snapshot — see [`conf`].
//!
//! # Offline tests
//!
//! Real generation is a network request; the pure logic is unit-tested here
//! (fallback shape, length gate, `Set-Cookie` extraction, scope-key
//! stability), and the network paths are integration-tested against
//! hand-rolled loopback mock servers in `tests/ms_token_manager.rs` — never
//! the real bytedance/GitHub endpoints.

pub mod conf;

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use rand::Rng;
use sha2::Digest as _;
use tokio::sync::Mutex;

use super::error::SignError;
use super::error::SignResult;
use crate::error::safe_error_text;
use conf::MsTokenConf;

/// Where the live F2 conf is probed (the reference's `F2_CONF_URL`).
pub const F2_CONF_URL: &str =
    "https://raw.githubusercontent.com/Johnserf-Seed/f2/main/f2/conf/conf.yaml";

/// The fallback token alphabet: Python's `string.ascii_letters +
/// string.digits` (lowercase, uppercase, then digits).
pub const MS_TOKEN_ALPHABET: &str =
    "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// Number of alphabet draws in a fallback token (plus the `==` suffix → 184).
const FALLBACK_CHARS: usize = 182;

/// Generated tokens live this long per cookie scope (the reference's
/// `_generated_token_ttl_seconds`).
const GENERATED_TOKEN_TTL: Duration = Duration::from_secs(60);

/// One failed generation backs off all callers for this long (the
/// reference's `_failure_backoff_seconds`).
const FAILURE_BACKOFF: Duration = Duration::from_secs(300);

/// The remote conf probe budget (the reference's
/// `_default_timeout_seconds`).
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);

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

/// The mutable state the manager serializes (the reference's class-level
/// caches + locks).
#[derive(Debug, Default)]
struct ManagerState {
    /// The last successfully loaded conf (remote preferred, bundled as the
    /// last resort) — the reference's `_cached_conf`.
    cached_conf: Option<MsTokenConf>,
    /// Conf cache TTL bookkeeping (1 h, the reference's `_cached_at`).
    cached_at: Option<std::time::Instant>,
    /// Conf-probe backoff deadline (the reference's
    /// `_remote_conf_retry_after`) — `None`/elapsed means probing is open.
    remote_conf_retry_after: Option<std::time::Instant>,
    /// Generated tokens per cookie-scope key, with their expiry instants.
    generated_tokens: HashMap<String, (std::time::Instant, String)>,
    /// Generation backoff deadline (the reference's
    /// `_generation_retry_after`).
    generation_retry_after: Option<std::time::Instant>,
}

/// msToken manager — the `MsTokenManager` port.
///
/// Construct one and share it (`Arc`) for the reference's class-level
/// stampede protection (see the module docs).
pub struct MsTokenManager {
    user_agent: String,
    conf_url: String,
    http: reqwest::Client,
    state: Mutex<ManagerState>,
}

impl MsTokenManager {
    /// Creates a manager probing the live F2 conf with the reference's
    /// 3 s budget.
    pub fn new(user_agent: impl Into<String>) -> Self {
        Self::with_conf_url(user_agent, F2_CONF_URL)
    }

    /// Creates a manager probing a custom conf URL (tests point this at a
    /// loopback mock; the reference's `conf_url` constructor parameter).
    pub fn with_conf_url(user_agent: impl Into<String>, conf_url: impl Into<String>) -> Self {
        Self::with_timeout(user_agent, conf_url, DEFAULT_TIMEOUT)
    }

    /// Creates a manager with a custom probe timeout (the reference's
    /// `timeout_seconds` constructor parameter, floored at 0.1 s).
    pub fn with_timeout(
        user_agent: impl Into<String>,
        conf_url: impl Into<String>,
        timeout: Duration,
    ) -> Self {
        let timeout = timeout.max(Duration::from_millis(100));
        Self {
            user_agent: user_agent.into(),
            conf_url: conf_url.into(),
            http: build_probe_client(timeout),
            state: Mutex::new(ManagerState::default()),
        }
    }

    /// Returns an msToken for the request: the cookie jar's own `msToken`
    /// when present, else a generated one (real when mssdk answers, fallback
    /// otherwise) — the reference's `ensure_ms_token`.
    pub async fn ensure_ms_token(&self, cookies: &HashMap<String, String>) -> String {
        if let Some(current) = cookies.get("msToken") {
            let current = current.trim();
            if !current.is_empty() {
                return current.to_owned();
            }
        }

        let scope_key = self.cookie_scope_key(cookies);
        let mut state = self.state.lock().await;
        let now = std::time::Instant::now();
        // Expired scope entries drop first (the reference's sweep).
        state
            .generated_tokens
            .retain(|_, (expires_at, _)| *expires_at > now);
        if let Some((_, token)) = state.generated_tokens.get(&scope_key) {
            return token.clone();
        }
        if state
            .generation_retry_after
            .is_some_and(|deadline| now < deadline)
        {
            return self.random_fallback();
        }

        match self.gen_real_ms_token(&mut state).await {
            Some(real) => {
                state.generation_retry_after = None;
                state
                    .generated_tokens
                    .insert(scope_key, (now + GENERATED_TOKEN_TTL, real.clone()));
                real
            }
            None => {
                state.generation_retry_after = Some(now + FAILURE_BACKOFF);
                tracing::warn!(
                    backoff_seconds = FAILURE_BACKOFF.as_secs(),
                    "real msToken unavailable; using random fallback"
                );
                self.random_fallback()
            }
        }
    }

    /// Generates a real msToken via the mssdk endpoint, or `None` on any
    /// failure (the reference's `gen_real_ms_token`). The conf cache is
    /// consulted/refreshed under the caller-held state lock — the reference
    /// re-checks its class state after taking its `_lock`; holding the state
    /// lock across the probe keeps the same one-generation-at-a-time
    /// behavior.
    async fn gen_real_ms_token(&self, state: &mut ManagerState) -> Option<String> {
        let conf = self.load_f2_ms_token_conf(state).await?;

        let payload = serde_json::json!({
            "magic": conf.magic,
            "version": conf.version,
            "dataType": conf.data_type,
            "strData": conf.str_data,
            "ulr": conf.ulr,
            "tspFromClient": unix_millis(),
        });

        let response = match self
            .http
            .post(&conf.url)
            .header("Content-Type", "application/json; charset=utf-8")
            .header("User-Agent", &self.user_agent)
            .body(payload.to_string())
            .send()
            .await
        {
            Ok(response) => response,
            Err(err) => {
                // The raw error text can carry the request URL with its
                // query (the mssdk tokens) — log the redacted line.
                tracing::warn!(
                    error = %safe_error_text(&err.to_string()),
                    "failed to generate real msToken"
                );
                return None;
            }
        };
        let token = extract_ms_token_from_headers(response.headers());
        match token {
            Some(token) if is_valid_ms_token(&token) => {
                tracing::debug!("generated real msToken via mssdk endpoint");
                Some(token)
            }
            Some(token) => {
                tracing::warn!(
                    length = token.trim().len(),
                    "generated msToken has unexpected length"
                );
                None
            }
            None => None,
        }
    }

    /// Returns the msToken generation config, preferring the live F2 copy
    /// (the reference's `_load_f2_ms_token_conf`): 1 h cache, 300 s failure
    /// backoff, stale-then-bundled fallback ladder.
    async fn load_f2_ms_token_conf(&self, state: &mut ManagerState) -> Option<MsTokenConf> {
        let now = std::time::Instant::now();
        if let Some(cached_at) = state.cached_at {
            if now.duration_since(cached_at) < conf::CONF_CACHE_TTL {
                return state.cached_conf.clone();
            }
        }
        if state
            .remote_conf_retry_after
            .is_some_and(|deadline| now < deadline)
        {
            return state
                .cached_conf
                .clone()
                .or_else(|| Some(conf::bundled_conf()));
        }

        let remote = conf::fetch_remote_conf(&self.http, &self.conf_url).await;
        match remote {
            Some(remote) => {
                state.cached_conf = Some(remote.clone());
                state.cached_at = Some(now);
                state.remote_conf_retry_after = None;
                Some(remote)
            }
            None => {
                state.remote_conf_retry_after = Some(now + FAILURE_BACKOFF);
                let stale = state.cached_conf.clone();
                tracing::info!(
                    source = if stale.is_some() {
                        "last fetched"
                    } else {
                        "bundled"
                    },
                    retry_in_seconds = FAILURE_BACKOFF.as_secs(),
                    "remote F2 msToken config unavailable; using fallback copy"
                );
                stale.or_else(|| Some(conf::bundled_conf()))
            }
        }
    }

    /// `sha256` of the canonical `{cookies, user_agent}` JSON — the
    /// reference's `_cookie_scope_key` (`json.dumps(..., sort_keys=True)`;
    /// the serde_json map here is sorted by construction).
    fn cookie_scope_key(&self, cookies: &HashMap<String, String>) -> String {
        let sorted: BTreeMap<&String, &String> = cookies.iter().collect();
        let payload = serde_json::json!({
            "cookies": sorted,
            "user_agent": self.user_agent,
        });
        let digest = sha2::Sha256::digest(payload.to_string().as_bytes());
        format!("{digest:x}")
    }

    /// One fallback draw (the reference logs at debug and returns).
    fn random_fallback(&self) -> String {
        tracing::debug!("generated fallback msToken");
        gen_false_ms_token(&mut rand::rng())
    }
}

/// Builds the probe client: total-timeout reqwest client with the ring
/// rustls provider installed first (any reqwest client panics until a
/// process-default provider exists — same bootstrap the main package's
/// client sites perform).
pub(crate) fn build_probe_client(timeout: Duration) -> reqwest::Client {
    install_default_provider();
    reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .expect("the msToken probe client builds")
}

/// Installs the ring provider as the process default when none is set —
/// idempotent, and every installer in this process installs the same ring
/// provider (mirrors the main package's client sites).
pub(crate) fn install_default_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Same ring-vs-aws-lc-rs trade-off as every other provider install
        // in this tree: rustls 0.23.48 deprecates this constructor for its
        // missing post-quantum support only; the ring provider remains fully
        // functional (rationale beside the main package's rustls pin).
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}

/// Wall-clock milliseconds since the Unix epoch (the reference's
/// `int(time.time() * 1000)` for `tspFromClient`).
pub(crate) fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or(0)
}

/// Extracts the `msToken` cookie out of every `Set-Cookie` header — the
/// reference's `_extract_ms_token_from_headers` (first hit wins, value
/// trimmed; quoted values unwrap like `SimpleCookie` does).
pub fn extract_ms_token_from_headers(headers: &reqwest::header::HeaderMap) -> Option<String> {
    for header in headers.get_all(reqwest::header::SET_COOKIE) {
        let Ok(header) = header.to_str() else {
            continue;
        };
        // SimpleCookie parses the first name=value pair of the header.
        let first = header.split(';').next().unwrap_or(header);
        if let Some((name, value)) = first.split_once('=') {
            if name.trim() == "msToken" {
                let mut value = value.trim();
                if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
                    value = &value[1..value.len() - 1];
                }
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        }
    }
    None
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

    #[test]
    fn set_cookie_extraction_takes_the_first_ms_token_pair() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.append(
            reqwest::header::SET_COOKIE,
            "foo=bar; Path=/; HttpOnly".parse().unwrap(),
        );
        headers.append(
            reqwest::header::SET_COOKIE,
            "msToken=abc123; Domain=.bytedance.com; Path=/"
                .parse()
                .unwrap(),
        );
        assert_eq!(
            extract_ms_token_from_headers(&headers),
            Some("abc123".to_owned())
        );
    }

    #[test]
    fn set_cookie_extraction_unwraps_quoted_values() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.append(
            reqwest::header::SET_COOKIE,
            "msToken=\"quoted-value\"; Path=/".parse().unwrap(),
        );
        assert_eq!(
            extract_ms_token_from_headers(&headers),
            Some("quoted-value".to_owned())
        );
    }

    #[test]
    fn set_cookie_extraction_ignores_empty_values_and_wrong_names() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.append(
            reqwest::header::SET_COOKIE,
            "msToken=; Path=/".parse().unwrap(),
        );
        headers.append(reqwest::header::SET_COOKIE, "other=value".parse().unwrap());
        assert_eq!(extract_ms_token_from_headers(&headers), None);
    }

    /// The scope key is a stable function of (cookies, UA) — same inputs,
    /// same key; any input change moves it (the reference pins the same
    /// property for its class-level cache).
    #[test]
    fn cookie_scope_key_is_stable_and_input_sensitive() {
        let manager = MsTokenManager::new("agent-a");
        let mut cookies = HashMap::new();
        cookies.insert("msToken".to_owned(), "x".to_owned());
        cookies.insert("uifid".to_owned(), "u1".to_owned());

        let a = manager.cookie_scope_key(&cookies);
        let b = manager.cookie_scope_key(&cookies);
        assert_eq!(a, b);
        assert_eq!(a.len(), 64, "sha256 hex: {a}");

        let mut changed_cookie = cookies.clone();
        changed_cookie.insert("uifid".to_owned(), "u2".to_owned());
        assert_ne!(manager.cookie_scope_key(&changed_cookie), a);

        let other_ua = MsTokenManager::new("agent-b");
        assert_ne!(other_ua.cookie_scope_key(&cookies), a);
    }

    /// HashMap iteration order must not leak into the scope key — the
    /// reference serializes with `sort_keys=True`, so key order is
    /// canonical by construction.
    #[test]
    fn cookie_scope_key_ignores_hash_map_iteration_order() {
        let manager = MsTokenManager::new("agent");
        let mut one = HashMap::new();
        one.insert("a".to_owned(), "1".to_owned());
        one.insert("b".to_owned(), "2".to_owned());
        let mut two = HashMap::new();
        two.insert("b".to_owned(), "2".to_owned());
        two.insert("a".to_owned(), "1".to_owned());
        assert_eq!(
            manager.cookie_scope_key(&one),
            manager.cookie_scope_key(&two)
        );
    }
}
