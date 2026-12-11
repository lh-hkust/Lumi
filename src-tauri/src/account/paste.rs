//! The paste-Cookie use case (T 3.2 / FR-AC-02, the J4 粘贴 Cookie
//! variant): paste the browser's F12-copied Cookie request header →
//! parse → validate against the platform → seal and store, with every
//! refusal carrying its specific reason.
//!
//! # The parse (pure, table-driven)
//!
//! [`parse_pasted_cookies`] accepts the request-header shapes a real
//! F12 copy produces — any mix of:
//!
//! * a full `Cookie: name=value; …` header line (the name is
//!   case-insensitive and stripped);
//! * bare `name=value; name2=value2` pairs;
//! * multiple lines (a whole header dump: every line that is neither
//!   a `Cookie:` header nor a pair is *ignored and reported*, never
//!   fatal — the header dump's `Accept:` lines are exactly that);
//! * semicolon-separated segments, `=` inside values kept whole
//!   (base64 padding), empty segments skipped.
//!
//! The pairs filter through the key-cookie retention vocabulary
//! (`cookies` — the exact whitelist plus the prefix families, T U.11's
//! T4-aligned expansion), last value winning per name. Two refusals
//! are parse-level and never reach the probe:
//!
//! * no parseable pair at all ([`PasteParseError::NoPairs`]);
//! * the login markers are missing ([`PasteParseError::MissingLoginKeys`]
//!   — FR-AC-02-A2: the refusal names the fields).
//!
//! Retention ≠ required (T U.11's two-sided semantics): the expansion
//! widens what a paste **keeps** (UIFID and the Argus auxiliary keys
//! now survive into the store); the **required** rule is untouched —
//! the login markers (`sessionid`/`sessionid_ss`) still gate the paste,
//! and a paste missing them still refuses before any probe (below).
//!
//! # The validation (probe, then store)
//!
//! [`paste_login`] runs the [`SessionProbe`] (the paste variant's
//! 验证 step — a lightweight login-gated request; see `probe`): an
//! invalid session refuses with the specific reason and **nothing is
//! stored**; an unverifiable probe (network) also refuses — an
//! unreachable platform must not mint an unvalidated login. Only a
//! `Valid` verdict lands the session through the login flow's own
//! sealing path (`login::complete_login`), so the paste variant and
//! the WebView variant share one materialization (encrypted, active).
//!
//! INV-ACC-01: the pasted text is plaintext in memory for exactly the
//! parse → validate → seal scope; it never reaches a log line (the
//! parse errors carry field *names*, not values), and the row stores
//! the ciphertext only.

use serde::Serialize;

use crate::account::cookies::{KeyCookies, LOGIN_COOKIE_KEYS};
use crate::account::crypto::AccountCipher;
use crate::account::login::{complete_login, LoginError};
use crate::account::probe::{ProbeError, ProbeOutcome, SessionProbe};
use crate::account::store::AccountStore;

/// The parsed paste: the whitelisted cookie set plus the lines the
/// parser could not use (the dialog's "ignored N lines" note).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPaste {
    /// The whitelisted, login-marker-checked cookie set.
    pub cookies: KeyCookies,
    /// 1-based line numbers that held no usable pair (bad lines —
    /// reported, not fatal).
    pub skipped_lines: Vec<usize>,
}

/// The paste's parse refusal — each variant is a distinct, specific
/// reason (FR-AC-02: 失败提示具体原因; A2 names the missing fields).
///
/// Values never ride these errors (INV-ACC-01): the missing-fields
/// list is field *names*, which the whitelist already fixes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PasteParseError {
    /// Nothing was pasted.
    #[error("nothing was pasted")]
    Empty,
    /// No parseable `name=value` pair anywhere in the text.
    #[error("no parseable cookie pair found (expected name=value)")]
    NoPairs,
    /// The pairs parse but no login marker survived (A2: the refusal
    /// names the fields). Any one non-empty login marker suffices, so
    /// this fires only when *all* of them are absent or empty.
    #[error("missing key cookie fields: {missing:?}")]
    MissingLoginKeys {
        /// The login-marker field names the paste is missing.
        missing: Vec<&'static str>,
    },
}

/// Strips an optional request-header name off one line: `Cookie:`
/// (case-insensitive, any spacing before the colon). Everything else
/// returns unchanged — a bare pair line needs no strip.
fn strip_cookie_header_name(line: &str) -> &str {
    let Some((name, rest)) = line.split_once(':') else {
        return line;
    };
    if name.trim().eq_ignore_ascii_case("cookie") {
        rest.trim_start()
    } else {
        line
    }
}

/// Parses pasted text into the whitelisted cookie set — the pure
/// table-driven half of FR-AC-02 (see the module docs for the accepted
/// shapes). Bad lines are collected, never fatal; the two refusals are
/// the no-pairs and missing-markers cases.
pub fn parse_pasted_cookies(input: &str) -> Result<ParsedPaste, PasteParseError> {
    if input.trim().is_empty() {
        return Err(PasteParseError::Empty);
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut skipped_lines: Vec<usize> = Vec::new();
    for (index, raw_line) in input.lines().enumerate() {
        let line_number = index + 1;
        let line = strip_cookie_header_name(raw_line.trim());
        let mut line_had_pair = false;
        for segment in line.split(';') {
            let segment = segment.trim();
            if segment.is_empty() {
                continue;
            }
            if let Some((name, value)) = segment.split_once('=') {
                let name = name.trim();
                if name.is_empty() {
                    // `=value` — not a pair (an empty name cannot be a
                    // cookie); the segment is ignored.
                    continue;
                }
                pairs.push((name.to_owned(), value.trim().to_owned()));
                line_had_pair = true;
            }
            // A segment without `=` at all is ignored; a line whose
            // every segment was such is a bad line (below).
        }
        if !line_had_pair && !line.is_empty() {
            skipped_lines.push(line_number);
        }
    }
    if pairs.is_empty() {
        return Err(PasteParseError::NoPairs);
    }
    // The login-marker check (A2): any one non-empty marker suffices —
    // compute which markers the *raw* pairs carry (an empty value is
    // an absent marker), then refuse naming the missing ones.
    let has_marker = |key: &str| {
        pairs
            .iter()
            .any(|(name, value)| name == key && !value.is_empty())
    };
    let missing: Vec<&'static str> = LOGIN_COOKIE_KEYS
        .iter()
        .copied()
        .filter(|key| !has_marker(key))
        .collect();
    if missing.len() == LOGIN_COOKIE_KEYS.len() {
        return Err(PasteParseError::MissingLoginKeys { missing });
    }
    Ok(ParsedPaste {
        cookies: KeyCookies::from_pairs(pairs),
        skipped_lines,
    })
}

/// The landed paste's outcome — the new account card plus the
/// ignored-lines note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PasteLoginOutcome {
    /// The landed account (the page's new card; identity, status, and
    /// audit facts only — no session material).
    pub account: crate::account::store::AccountRecord,
    /// How many pasted lines could not be used (the dialog's note).
    pub skipped_lines: usize,
}

/// The paste flow's failure surface — every variant a specific,
/// user-surfaceable reason (FR-AC-02: 失败提示具体原因).
#[derive(Debug, thiserror::Error)]
pub enum PasteLoginError {
    /// The paste did not parse (the specific parse refusal).
    #[error(transparent)]
    Parse(#[from] PasteParseError),
    /// The probe answered "login required": the pasted set does not
    /// authenticate (invalid or expired). Nothing was stored.
    #[error("the pasted cookies failed validation: the session is invalid or expired")]
    InvalidSession,
    /// The probe could not verify (network or an uninterpretable
    /// answer) — retryable; nothing was stored.
    #[error(transparent)]
    Unverifiable(#[from] ProbeError),
    /// The landing (seal + store) failed after a passing validation.
    #[error(transparent)]
    Landing(#[from] LoginError),
}

/// The paste-Cookie use case (FR-AC-02 / the J4 variant): parse →
/// validate (probe) → seal and store. A `Valid` verdict lands the
/// session through the login flow's own `complete_login` path — the
/// same encrypted, `active` materialization the WebView variant
/// produces; every refusal leaves the store untouched.
///
/// Blocking SQLite work runs on a blocking task (the IPC layer's
/// convention); the probe runs on the async worker.
pub async fn paste_login(
    store: std::sync::Arc<AccountStore>,
    cipher: std::sync::Arc<AccountCipher>,
    probe: std::sync::Arc<dyn SessionProbe>,
    text: &str,
) -> Result<PasteLoginOutcome, PasteLoginError> {
    // 1. Parse (pure) — A2's missing-fields refusal fires here,
    //    before any network or store touch.
    let parsed = parse_pasted_cookies(text)?;
    if !parsed.skipped_lines.is_empty() {
        // Line numbers only (the count is the dialog's note; the
        // numbers never carry values).
        tracing::info!(
            skipped = parsed.skipped_lines.len(),
            lines = ?parsed.skipped_lines,
            "paste parse ignored bad lines"
        );
    }
    // 2 + 3. Validate (probe), then land — the tail both manual
    //    login variants share (验证失败不入库).
    let skipped = parsed.skipped_lines.len();
    let account = validate_and_land(store, cipher, probe, &parsed.cookies, "paste").await?;
    Ok(PasteLoginOutcome {
        account,
        skipped_lines: skipped,
    })
}

/// Why the shared validate-and-land tail refused.
#[derive(Debug)]
pub(crate) enum LandingRefusal {
    /// The probe answered "login required": the cookie set does not
    /// authenticate. Nothing was stored.
    InvalidSession,
    /// The probe could not verify (network or an uninterpretable
    /// answer). Nothing was stored.
    Unverifiable(ProbeError),
    /// The landing (seal + store) failed after a passing validation.
    Landing(LoginError),
    /// The blocking landing task did not complete.
    Task(String),
}

impl From<LandingRefusal> for PasteLoginError {
    fn from(refusal: LandingRefusal) -> Self {
        match refusal {
            LandingRefusal::InvalidSession => Self::InvalidSession,
            LandingRefusal::Unverifiable(error) => Self::Unverifiable(error),
            LandingRefusal::Landing(error) => Self::Landing(error),
            LandingRefusal::Task(message) => Self::Landing(LoginError::Task(message)),
        }
    }
}

/// The validate-then-land tail of the manual login variants (J4 变体:
/// 解析 + 验证后入库): run the [`SessionProbe`] — an invalid session
/// refuses with the specific reason and an unverifiable probe refuses
/// too, both with nothing stored — then land a `Valid` verdict through
/// the login flow's own sealing path (`complete_login`: the same
/// encrypted, `active` materialization the WebView variant produces).
/// `lane` names the caller in the two log lines.
///
/// Blocking SQLite work runs on a blocking task (the IPC layer's
/// convention); the probe runs on the async worker.
pub(crate) async fn validate_and_land(
    store: std::sync::Arc<AccountStore>,
    cipher: std::sync::Arc<AccountCipher>,
    probe: std::sync::Arc<dyn SessionProbe>,
    cookies: &KeyCookies,
    lane: &'static str,
) -> Result<crate::account::store::AccountRecord, LandingRefusal> {
    match probe.probe(cookies).await {
        Ok(ProbeOutcome::Valid) => {}
        Ok(ProbeOutcome::LoginRequired) => {
            tracing::info!(lane, "session validation refused: the session is invalid");
            return Err(LandingRefusal::InvalidSession);
        }
        Err(error) => {
            tracing::warn!(lane, %error, "session validation could not verify");
            return Err(LandingRefusal::Unverifiable(error));
        }
    }
    // Land: seal + insert through the login flow's own path (the
    // read-back record rides the same blocking task).
    let cookies = cookies.clone();
    let joined = tauri::async_runtime::spawn_blocking(move || {
        let account_id = complete_login(&store, &cipher, "douyin", "douyin", &cookies)?;
        // Read the row back for the page's card — a just-landed row
        // that reads missing is an invariant breach (never happens);
        // surfacing it as a task failure keeps the landing honest.
        store
            .get(&account_id)?
            .ok_or_else(|| LoginError::Task("the just-landed account row is missing".to_owned()))
    })
    .await
    .map_err(|error| LandingRefusal::Task(error.to_string()))?;
    joined.map_err(LandingRefusal::Landing)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The login-marker fields the A2 refusal names.
    #[test]
    fn missing_marker_refusal_names_the_fields() {
        let refusal = parse_pasted_cookies("ttwid=device-token; odin_tt=odin")
            .expect_err("no login marker among the pairs");
        assert_eq!(
            refusal,
            PasteParseError::MissingLoginKeys {
                missing: vec!["sessionid", "sessionid_ss"]
            }
        );
    }

    /// Empty input, whitespace-only input, and text with no pair at
    /// all are three distinct refusals.
    #[test]
    fn empty_and_unparseable_are_distinct_refusals() {
        assert_eq!(parse_pasted_cookies(""), Err(PasteParseError::Empty));
        assert_eq!(
            parse_pasted_cookies("   \n\t  "),
            Err(PasteParseError::Empty)
        );
        assert_eq!(
            parse_pasted_cookies("hello world\nnot a cookie"),
            Err(PasteParseError::NoPairs)
        );
    }
}
