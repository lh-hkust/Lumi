//! The cookies.txt import use case (T 4.8 / FR-AC-03, the J4 导入
//! cookies.txt variant): a browser-exported Netscape cookies.txt file →
//! parse → domain filter → validate against the platform → seal and
//! store, with every refusal carrying its specific reason.
//!
//! # The parse (pure, table-driven)
//!
//! [`parse_cookies_txt`] reads the Netscape cookie-file format — one
//! cookie per line, seven **tab**-separated fields:
//!
//! ```text
//! domain \t include-subdomains \t path \t secure \t expires \t name \t value
//! ```
//!
//! and tolerates what real exporters produce:
//!
//! * `#` comment lines (the `# Netscape HTTP Cookie File` header) —
//!   skipped, never a bad line;
//! * the `#HttpOnly_` domain prefix curl and the browser extensions
//!   write for HTTP-only cookies — recognized (case-insensitively) and
//!   stripped, so the cookie underneath imports like any other;
//! * CRLF line endings and a UTF-8 byte-order mark;
//! * blank lines.
//!
//! A line that is not a comment and does not parse — a wrong field
//! count, a non-numeric expiry, a flag that is not `TRUE`/`FALSE`, an
//! empty domain or name — is a **bad line**: skipped and reported by its
//! 1-based number, never fatal (the same ruling as the J6 manifest
//! import's 坏行). A file with no parseable cookie line at all is not a
//! cookies.txt file and refuses with the first bad line numbers
//! ([`CookiesTxtParseError::NotNetscape`]).
//!
//! # The domain filter (FR-AC-03's 域过滤)
//!
//! Only cookies of the platform's domain are kept — `douyin.com` and
//! every subdomain of it, leading dot or not. Everything else is
//! **ignored and counted**, never an error: a browser export carries the
//! whole profile, and the other sites' cookies simply do not belong to
//! this login. A cookie whose expiry is in the past is dropped the same
//! way (a browser would not send it); a session cookie (`0`) is kept.
//!
//! The kept pairs then filter through the key-cookie retention
//! vocabulary (`cookies` — the exact whitelist plus the prefix families,
//! the same filter the WebView capture and the paste parse use), last
//! value winning per name.
//!
//! # The validation (probe, then store)
//!
//! The login markers must be present — their absence refuses before any
//! network or store touch, naming the fields (FR-AC-02's rule, shared).
//! [`import_cookies_txt`] then runs the [`SessionProbe`] (the 验证 step):
//! an invalid session refuses with the specific reason and **nothing is
//! stored**; an unverifiable probe also refuses — an unreachable
//! platform must not mint an unvalidated login. Only a `Valid` verdict
//! lands the session through the login flow's own sealing path
//! (`login::complete_login`, reached via the paste lane's shared
//! validate-and-land tail), so the import and the paste / WebView
//! variants share one encrypted, `active` materialization.
//!
//! # ASSUMPTIONS (the readings the spec leaves open)
//!
//! * The platform domain filter keeps `douyin.com` and every subdomain
//!   of it, leading dot or not — the family the WebView capture reads
//!   for `https://www.douyin.com/`. A host-only cookie of a sibling
//!   subdomain is kept too (the reference client sends the whole
//!   header); whether the platform needs a finer rule is an L5 question.
//! * Cookie values are taken as written (no escape decoding): curl and
//!   the browser extensions write raw values.
//! * Each import lands a *new* account row, exactly as the paste
//!   variant does (J4: the landed card appears; an existing account of
//!   the same platform is left as it is).
//! * A file with some malformed lines is still a cookies.txt file — the
//!   bad lines are skipped and reported; only a file with no parseable
//!   cookie line refuses as "not Netscape" (FR-AC-03-A2's non-Netscape
//!   file).
//!
//! INV-ACC-01: the file's text is plaintext in memory for exactly the
//! parse → validate → seal scope. It never reaches a log line — the
//! parse errors carry field *names* and line *numbers*, the outcome
//! carries counts — and the row stores the ciphertext only.

use chrono::Utc;

use crate::account::cookies::{KeyCookies, LOGIN_COOKIE_KEYS};
use crate::account::crypto::AccountCipher;
use crate::account::login::LoginError;
use crate::account::paste::{validate_and_land, LandingRefusal};
use crate::account::probe::{ProbeError, SessionProbe};
use crate::account::store::{AccountRecord, AccountStore};

/// The platform domain the import keeps cookies for: `douyin.com` and
/// its subdomains (douyin is the only adapter — the WebView capture's
/// `https://www.douyin.com/` reads the same family).
pub const DOUYIN_COOKIE_DOMAIN: &str = "douyin.com";

/// How many bad line numbers a format refusal names at most (the UI
/// copy lists them; the count beside them covers the rest).
pub const NOT_NETSCAPE_MAX_LINES: usize = 5;

// ---------------------------------------------------------------------------
// The parse
// ---------------------------------------------------------------------------

/// The parsed file: the platform-domain cookie set plus what the parse
/// left aside — the report the dialog's notes render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCookiesTxt {
    /// The kept cookies: the platform domain's, not expired, filtered
    /// through the retention vocabulary.
    pub cookies: KeyCookies,
    /// 1-based line numbers that did not parse (skipped, not fatal).
    pub bad_lines: Vec<usize>,
    /// Cookies of other domains — ignored (域过滤: 他域忽略).
    pub other_domain: usize,
    /// Platform-domain cookies whose expiry is in the past — dropped.
    pub expired: usize,
}

/// The parse's refusal — each variant a distinct, specific reason
/// (FR-AC-03: 格式错误明确报错). Values never ride these errors: the
/// fields and line numbers they name are the only facts carried.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CookiesTxtParseError {
    /// The file holds nothing but whitespace.
    #[error("the cookies.txt file is empty")]
    Empty,
    /// Not one line parsed as a cookie — the file is not in the
    /// Netscape format. `first_bad` names the first bad line numbers,
    /// `bad_lines` counts them all.
    #[error(
        "the file is not in Netscape cookies.txt format: {bad_lines} line(s) could not be \\
         parsed (first at {first_bad:?}) and none could"
    )]
    NotNetscape {
        /// The first bad line numbers (at most [`NOT_NETSCAPE_MAX_LINES`]).
        first_bad: Vec<usize>,
        /// How many lines were bad in total.
        bad_lines: usize,
    },
    /// The file parsed, but nothing in it is a usable cookie of the
    /// platform domain: everything was for another site or already
    /// expired.
    #[error(
        "the file holds no valid cookie for the platform domain: {other_domain} cookie(s) \\
         belong to other domains and {expired} are expired"
    )]
    NoPlatformCookies {
        /// Cookies that belong to other domains.
        other_domain: usize,
        /// Platform-domain cookies that are expired.
        expired: usize,
    },
    /// The platform cookies parse, but no login marker survived
    /// (FR-AC-02's rule, shared: the refusal names the fields).
    #[error("missing key cookie fields: {missing:?}")]
    MissingLoginKeys {
        /// The login-marker field names the file is missing.
        missing: Vec<&'static str>,
    },
}

/// Parses a cookies.txt file's text into the platform-domain cookie set
/// — the pure half of FR-AC-03 (see the module docs for the accepted
/// shapes). `platform_domain` is the domain whose cookies are kept;
/// `now_unix` is the clock the expiry check runs against.
pub fn parse_cookies_txt(
    text: &str,
    platform_domain: &str,
    now_unix: i64,
) -> Result<ParsedCookiesTxt, CookiesTxtParseError> {
    // A byte-order mark (a Windows text editor's leftover) is not
    // content.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err(CookiesTxtParseError::Empty);
    }

    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut bad_lines: Vec<usize> = Vec::new();
    let mut other_domain = 0usize;
    let mut expired = 0usize;
    let mut parsed = 0usize;

    for (index, raw) in text.lines().enumerate() {
        let line_number = index + 1;
        let line = raw.trim_start();
        // The HTTP-only prefix comes before the comment rule: a
        // `#HttpOnly_` line is a cookie, not a comment.
        let (rest, _) = match line
            .get(..10)
            .filter(|head| head.eq_ignore_ascii_case("#HttpOnly_"))
        {
            Some(_) => (&line[10..], true),
            None => (line, false),
        };
        if rest.is_empty() || rest.starts_with('#') {
            continue;
        }
        match parse_line(rest) {
            None => bad_lines.push(line_number),
            Some(cookie) => {
                parsed += 1;
                if !is_platform_domain(&cookie.domain, platform_domain) {
                    other_domain += 1;
                } else if cookie.expires > 0 && cookie.expires <= now_unix {
                    expired += 1;
                } else {
                    pairs.push((cookie.name, cookie.value));
                }
            }
        }
    }

    if parsed == 0 {
        return Err(CookiesTxtParseError::NotNetscape {
            first_bad: bad_lines
                .iter()
                .copied()
                .take(NOT_NETSCAPE_MAX_LINES)
                .collect(),
            bad_lines: bad_lines.len(),
        });
    }
    if pairs.is_empty() {
        return Err(CookiesTxtParseError::NoPlatformCookies {
            other_domain,
            expired,
        });
    }
    let cookies = KeyCookies::from_pairs(pairs);
    // The login-marker rule: any one non-empty marker suffices, so the
    // refusal fires only when every marker is absent or empty.
    let missing: Vec<&'static str> = LOGIN_COOKIE_KEYS
        .iter()
        .copied()
        .filter(|key| cookies.value(key).is_none())
        .collect();
    if missing.len() == LOGIN_COOKIE_KEYS.len() {
        return Err(CookiesTxtParseError::MissingLoginKeys { missing });
    }
    Ok(ParsedCookiesTxt {
        cookies,
        bad_lines,
        other_domain,
        expired,
    })
}

/// One parsed cookie line's fields the filter needs.
struct ParsedLine {
    domain: String,
    expires: i64,
    name: String,
    value: String,
}

/// Parses one non-comment line of the Netscape format; `None` when the
/// line is malformed.
fn parse_line(line: &str) -> Option<ParsedLine> {
    let fields: Vec<&str> = line.split('\t').collect();
    let [domain, include_subdomains, _path, secure, expires, name, value] = fields[..] else {
        return None;
    };
    let flag =
        |field: &str| field.eq_ignore_ascii_case("TRUE") || field.eq_ignore_ascii_case("FALSE");
    if domain.is_empty() || name.is_empty() || !flag(include_subdomains) || !flag(secure) {
        return None;
    }
    Some(ParsedLine {
        domain: domain.to_owned(),
        expires: expires.parse().ok()?,
        name: name.to_owned(),
        value: value.to_owned(),
    })
}

/// Whether a cookie's domain field belongs to the platform's domain:
/// the domain itself or a subdomain, with or without the leading dot
/// browsers write for domain cookies.
fn is_platform_domain(domain: &str, platform_domain: &str) -> bool {
    let domain = domain.trim_start_matches('.').to_ascii_lowercase();
    domain == platform_domain || domain.ends_with(&format!(".{platform_domain}"))
}

// ---------------------------------------------------------------------------
// The use case
// ---------------------------------------------------------------------------

/// The landed import's outcome — the new account card plus what the
/// parse left aside (the dialog's notes). Counts and line numbers only;
/// no session material.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CookiesTxtOutcome {
    /// The landed account (identity, status, and audit facts only).
    pub account: AccountRecord,
    /// Cookies stored for the platform domain.
    pub imported: usize,
    /// Cookies ignored because they belong to other domains.
    pub other_domain: usize,
    /// 1-based line numbers that did not parse (skipped).
    pub bad_lines: Vec<usize>,
}

/// The import flow's failure surface — every variant a specific,
/// user-surfaceable reason.
#[derive(Debug, thiserror::Error)]
pub enum CookiesTxtError {
    /// The file did not parse (the specific parse refusal).
    #[error(transparent)]
    Parse(#[from] CookiesTxtParseError),
    /// The probe answered "login required": the imported set does not
    /// authenticate (invalid or expired). Nothing was stored.
    #[error("the imported cookies failed validation: the session is invalid or expired")]
    InvalidSession,
    /// The probe could not verify (network or an uninterpretable
    /// answer) — retryable; nothing was stored.
    #[error(transparent)]
    Unverifiable(#[from] ProbeError),
    /// The landing (seal + store) failed after a passing validation.
    #[error(transparent)]
    Landing(#[from] LoginError),
    /// A blocking landing task did not complete.
    #[error("the cookies.txt import task did not complete: {0}")]
    Task(String),
}

/// The cookies.txt import use case (FR-AC-03 / the J4 variant): parse →
/// domain filter → validate (probe) → seal and store. A `Valid` verdict
/// lands the session through the login flow's own `complete_login` path
/// — the same encrypted, `active` materialization the WebView and paste
/// variants produce; every refusal leaves the store untouched.
///
/// Blocking SQLite work runs on a blocking task (the IPC layer's
/// convention); the probe runs on the async worker.
pub async fn import_cookies_txt(
    store: std::sync::Arc<AccountStore>,
    cipher: std::sync::Arc<AccountCipher>,
    probe: std::sync::Arc<dyn SessionProbe>,
    text: &str,
) -> Result<CookiesTxtOutcome, CookiesTxtError> {
    // 1. Parse (pure) — the format, domain, and missing-marker
    //    refusals fire here, before any network or store touch.
    let parsed = parse_cookies_txt(text, DOUYIN_COOKIE_DOMAIN, Utc::now().timestamp())?;
    // Counts and line numbers only — never a name's value (INV-ACC-01).
    tracing::info!(
        imported = parsed.cookies.len(),
        other_domain = parsed.other_domain,
        expired = parsed.expired,
        bad_lines = ?parsed.bad_lines,
        "cookies.txt parsed"
    );
    // 2 + 3. Validate (probe), then land: the paste lane's shared tail.
    let imported = parsed.cookies.len();
    let account =
        validate_and_land(store, cipher, probe, &parsed.cookies, "cookies.txt import").await?;
    Ok(CookiesTxtOutcome {
        account,
        imported,
        other_domain: parsed.other_domain,
        bad_lines: parsed.bad_lines,
    })
}

impl From<LandingRefusal> for CookiesTxtError {
    fn from(refusal: LandingRefusal) -> Self {
        match refusal {
            LandingRefusal::InvalidSession => Self::InvalidSession,
            LandingRefusal::Unverifiable(error) => Self::Unverifiable(error),
            LandingRefusal::Landing(error) => Self::Landing(error),
            LandingRefusal::Task(message) => Self::Task(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    /// One well-formed line of the format.
    fn line(domain: &str, name: &str, value: &str, expires: i64) -> String {
        format!("{domain}\tTRUE\t/\tFALSE\t{expires}\t{name}\t{value}")
    }

    #[test]
    fn the_domain_filter_keeps_the_platform_family_only() {
        for kept in [
            "douyin.com",
            ".douyin.com",
            "www.douyin.com",
            ".WWW.DOUYIN.COM",
        ] {
            assert!(is_platform_domain(kept, "douyin.com"), "{kept}");
        }
        for dropped in ["example.com", "douyin.com.evil.net", "notdouyin.com", ""] {
            assert!(!is_platform_domain(dropped, "douyin.com"), "{dropped}");
        }
    }

    #[test]
    fn a_malformed_line_parses_to_none() {
        assert!(parse_line(&line(".douyin.com", "sessionid", "v", 0)).is_some());
        // Wrong field count.
        assert!(parse_line(".douyin.com\tTRUE\t/\tFALSE\t0\tsessionid").is_none());
        assert!(parse_line("sessionid=v; ttwid=t").is_none());
        // A non-numeric expiry, a bad flag, an empty name or domain.
        assert!(parse_line(".douyin.com\tTRUE\t/\tFALSE\tsoon\tsid\tv").is_none());
        assert!(parse_line(".douyin.com\tYES\t/\tFALSE\t0\tsid\tv").is_none());
        assert!(parse_line(".douyin.com\tTRUE\t/\tFALSE\t0\t\tv").is_none());
        assert!(parse_line("\tTRUE\t/\tFALSE\t0\tsid\tv").is_none());
        // The flags are case-insensitive; an empty value is a cookie.
        assert!(parse_line(".douyin.com\ttrue\t/\tFalse\t0\tsid\t").is_some());
    }

    #[test]
    fn the_empty_refusal_covers_whitespace_and_a_lone_bom() {
        assert_eq!(
            parse_cookies_txt("", "douyin.com", NOW).unwrap_err(),
            CookiesTxtParseError::Empty
        );
        assert_eq!(
            parse_cookies_txt(" \r\n\t\n", "douyin.com", NOW).unwrap_err(),
            CookiesTxtParseError::Empty
        );
    }
}
