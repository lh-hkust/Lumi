//! The key-cookie vocabulary (T 1.9 / FR-AC-01): which douyin cookies
//! mark a successful login, and which cookies a login session retains.
//!
//! The field lists follow the reference client
//! (`D:\OpenSource\jiji262\douyin-downloader`, MIT) — its `auth` module
//! is the source of truth this port mirrors:
//!
//! * `LOGIN_COOKIE_KEYS` — the reference's `state.py`
//!   (`LOGIN_COOKIE_KEYS = ("sessionid", "sessionid_ss")`): any one
//!   non-empty value means the user is logged in;
//! * `COOKIE_WHITELIST` + `COOKIE_PREFIXES` — the reference's
//!   cookie-reporting whitelist (the CLI `cookie_fetcher`'s full table
//!   — the T4 evidence file
//!   `reverse-engineering/douzy-desktop-analyse/evidence/t4/login-cookie-chain.md`
//!   is the alignment authority) plus `cookie_manager.py`'s required
//!   request keys (`ttwid`, `odin_tt`, `passport_csrf_token`): exactly
//!   the cookie set a login session captures and stores. The r1-era
//!   10-key subset missed the Argus-gate auxiliary keys (`UIFID`,
//!   `__ac_signature`, the `__security_mc_*`/`bd_ticket_guard_*`
//!   rolling families, …) — T U.11 widens the vocabulary to the
//!   reference's full table (the WebView capture and the paste parse
//!   share this one filter).
//!
//! Honest scope note (T4): widening the retained set does NOT by
//! itself pass the Argus-gated endpoints (favorite/collects/following
//! — the gate also demands a `webmssdk`-produced
//! `x-secsdk-web-signature` only a real page can mint). The expansion
//! is a mitigation, not a fix; the page-bridge/webmssdk route is the
//! Lead's architecture decision, out of this task's scope.
//!
//! [`KeyCookies`] is the value object crossing the login flow: it never
//! renders its values (`Debug` prints a redacted marker, there is no
//! `Display`, no `Serialize`), so an accidental `tracing::debug!("{:?}")`
//! cannot leak a credential into a log sink (AGENTS.md red line — the
//! `redact` filter stays the second line of defense).

/// The cookie names whose presence marks a completed login: any one
/// non-empty value means logged in (the reference's `LOGIN_COOKIE_KEYS`).
pub const LOGIN_COOKIE_KEYS: [&str; 2] = ["sessionid", "sessionid_ss"];

/// The cookie names a login session retains — the **exact-name half**
/// of the capture vocabulary: the reference's session family and
/// required request keys, plus the CLI `cookie_fetcher`'s auxiliary
/// table (T4's `login-cookie-chain.md`, the alignment authority).
/// A name outside this list (and outside [`COOKIE_PREFIXES`]) stays
/// in the WebView profile and is never persisted.
pub const COOKIE_WHITELIST: [&str; 18] = [
    // The reference's session family (the r1-era 10 keys, order kept —
    // the stored set's stability contract).
    "sessionid",
    "sessionid_ss",
    "sid_tt",
    "sid_guard",
    "uid_tt",
    "ttwid",
    "odin_tt",
    "passport_csrf_token",
    "msToken",
    "s_v_web_id",
    // T4's cookie_fetcher auxiliary keys (Argus-gate/session support):
    // the UIFID pair the gate keys on, the __ac_* verification pair,
    // and the remaining auxiliary names.
    "UIFID",
    "UIFID_TEMP",
    "_waftokenid",
    "__ac_nonce",
    "__ac_signature",
    "d_ticket",
    "x-web-secsdk-uid",
    "__security_server_data_status",
];

/// The cookie-name **prefixes** a login session retains — T4's
/// cookie_fetcher's rolling-key families (matched by prefix in the
/// reference, e.g. `__security_mc_<n>` / `bd_ticket_guard_<n>` /
/// `_bd_ticket_crypt_<n>`). A name starting with any of these is
/// retained even though it is not an exact [`COOKIE_WHITELIST`]
/// member.
pub const COOKIE_PREFIXES: [&str; 3] = ["__security_mc_", "bd_ticket_guard_", "_bd_ticket_crypt_"];

/// Whether a cookie name is retained: an exact whitelist member, or a
/// name starting with one of the whitelisted prefixes (the reference's
/// rolling-key families).
fn is_retained(name: &str) -> bool {
    COOKIE_WHITELIST.contains(&name)
        || COOKIE_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// The retention order key: exact names sort in [`COOKIE_WHITELIST`]
/// order; prefix-matched names sort after the exact set — by their
/// matching prefix's own order, the name itself the tiebreaker (two
/// `__security_mc_*` cookies rank under the one prefix). The key is a
/// total order over retained names, so the stored set (and its derived
/// Cookie header) stays stable whatever order the WebView enumerated.
/// The rank is owned (`String`, not a borrow) so a `sort_by_key`
/// closure can hand it to the sort directly.
fn retention_rank(name: &str) -> (usize, String) {
    if let Some(position) = COOKIE_WHITELIST.iter().position(|key| *key == name) {
        (position, name.to_owned())
    } else {
        let prefix = COOKIE_PREFIXES
            .iter()
            .position(|prefix| name.starts_with(prefix))
            .expect("a retained non-exact name carries a whitelisted prefix");
        (COOKIE_WHITELIST.len() + prefix, name.to_owned())
    }
}

/// The retained key cookies of one login (name → value), in the stable
/// retention order ([`COOKIE_WHITELIST`] order, the [`COOKIE_PREFIXES`]
/// families after them).
///
/// Values never render: `Debug` prints the redacted marker, and there is
/// no `Display` or `Serialize` — the only way out is
/// [`KeyCookies::to_cookie_header`], which exists solely for attaching
/// the header to platform requests.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct KeyCookies {
    entries: Vec<(String, String)>,
}

impl KeyCookies {
    /// Filters raw cookie pairs down to the retained vocabulary (the
    /// exact whitelist plus the prefix families; last value wins per
    /// name; empty values drop out), keeping the stable retention
    /// order.
    pub fn from_pairs<I, S>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (S, S)>,
        S: Into<String>,
    {
        let mut collected: Vec<(String, String)> = Vec::new();
        for (name, value) in pairs {
            let (name, value) = (name.into(), value.into());
            if !is_retained(&name) || value.is_empty() {
                continue;
            }
            match collected.iter_mut().find(|(kept, _)| *kept == name) {
                Some(slot) => slot.1 = value,
                None => collected.push((name, value)),
            }
        }
        // Retention order (exact names in whitelist order, the prefix
        // families after them), so the stored set (and its derived
        // Cookie header) is stable regardless of the WebView's
        // enumeration order.
        collected.sort_by_key(|(name, _)| retention_rank(name));
        Self { entries: collected }
    }

    /// Parses a stored Cookie header (`name=value; name2=value2`) back
    /// into the retained set — the maintenance lane's
    /// unseal-and-probe half (the row stores the header the landing
    /// sealed; the probe consumes the set). The same
    /// retention/last-value-wins/empty-drop rules as
    /// [`Self::from_pairs`] apply, so the round trip
    /// `from_cookie_header(to_cookie_header())` is the identity on any
    /// set this type produces.
    pub fn from_cookie_header(header: &str) -> Self {
        let pairs = header
            .split(';')
            .filter_map(|segment| segment.trim().split_once('='))
            .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()));
        Self::from_pairs(pairs)
    }

    /// Whether the login markers are present: any one
    /// [`LOGIN_COOKIE_KEYS`] entry with a non-empty value (the
    /// reference's login-detection rule).
    pub fn is_logged_in(&self) -> bool {
        self.entries
            .iter()
            .any(|(name, value)| LOGIN_COOKIE_KEYS.contains(&name.as_str()) && !value.is_empty())
    }

    /// The value of one retained cookie by name (the stored set's own
    /// lookup; absent names answer `None` — an empty value was never
    /// retained). The bridge profile accounting (T U.19) reads the
    /// `sessionid` marker through it; the value never leaves the process
    /// through any log or render (the red line).
    pub fn value(&self, name: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(kept, _)| kept == name)
            .map(|(_, value)| value.as_str())
    }

    /// The retained cookie names — the only fact about the set that is
    /// safe to log or report (`doctor`/`login`-style key-presence
    /// reporting, mirroring the reference's whitelist rationale).
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(name, _)| name.as_str())
    }

    /// The number of retained cookies.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing was retained.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The `name=value; …` Cookie header value — the single sanctioned
    /// way the values leave this type (attaching to platform requests;
    /// never logged, never rendered).
    pub fn to_cookie_header(&self) -> String {
        self.entries
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

// Red line: the credential set must not render (only the redacted
// marker and the retained key *names* — which the whitelist already
// fixes — may reach a log sink).
impl std::fmt::Debug for KeyCookies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "KeyCookies {{ {} keys: [{}] }}",
            self.entries.len(),
            self.names().collect::<Vec<_>>().join(", ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stored-header round trip: `from_cookie_header` re-derives
    /// exactly the set `to_cookie_header` rendered (the maintenance
    /// lane's unseal-and-probe path relies on the identity), and a
    /// header with extra pairs still filters to the whitelist.
    #[test]
    fn the_header_round_trip_is_the_identity() {
        let set = KeyCookies::from_pairs([
            ("sessionid", "a-session"),
            ("ttwid", "a-device"),
            ("odin_tt", "an-odin"),
        ]);
        assert_eq!(KeyCookies::from_cookie_header(&set.to_cookie_header()), set);
        // A header the landing never produced (extra names, dupes, blanks)
        // still lands on the whitelist-filtered, last-value-wins set.
        let parsed = KeyCookies::from_cookie_header(
            "unknown=x; sessionid=first; sessionid=second; ttwid=t; empty=",
        );
        assert_eq!(
            parsed,
            KeyCookies::from_pairs([("sessionid", "second"), ("ttwid", "t")])
        );
    }

    /// The whitelist stays exactly the reference's key set — the login
    /// capture contract this module pins. T U.11 aligns it with the T4
    /// evidence file's CLI cookie_fetcher full table: the r1-era 10
    /// keys keep their order at the front, the auxiliary keys follow.
    #[test]
    fn whitelist_matches_the_reference_vocabulary() {
        assert_eq!(LOGIN_COOKIE_KEYS, ["sessionid", "sessionid_ss"]);
        assert_eq!(
            COOKIE_WHITELIST,
            [
                "sessionid",
                "sessionid_ss",
                "sid_tt",
                "sid_guard",
                "uid_tt",
                "ttwid",
                "odin_tt",
                "passport_csrf_token",
                "msToken",
                "s_v_web_id",
                "UIFID",
                "UIFID_TEMP",
                "_waftokenid",
                "__ac_nonce",
                "__ac_signature",
                "d_ticket",
                "x-web-secsdk-uid",
                "__security_server_data_status",
            ]
        );
        assert_eq!(
            COOKIE_PREFIXES,
            ["__security_mc_", "bd_ticket_guard_", "_bd_ticket_crypt_"]
        );
    }

    /// U11-A1 — the T4 auxiliary keys the Argus gate keys on are
    /// retained alongside the classic set: an exact-name capture
    /// (UIFID/UIFID_TEMP/__ac_signature/__ac_nonce and the rest of the
    /// 8 additions) and a prefix-family capture (`__security_mc_*`,
    /// `bd_ticket_guard_*`, `_bd_ticket_crypt_*`) all survive
    /// `from_pairs`, while non-retained noise still drops.
    #[test]
    fn the_t4_auxiliary_keys_and_prefix_families_are_retained() {
        let cookies = KeyCookies::from_pairs([
            ("sessionid", "session-value"),
            ("UIFID", "uifid-value"),
            ("UIFID_TEMP", "uifid-temp-value"),
            ("__ac_signature", "ac-signature-value"),
            ("__ac_nonce", "ac-nonce-value"),
            ("_waftokenid", "waftoken-value"),
            ("d_ticket", "d-ticket-value"),
            ("x-web-secsdk-uid", "secsdk-uid-value"),
            ("__security_server_data_status", "status-value"),
            ("__security_mc_2bf0", "mc-value"),
            ("bd_ticket_guard_1703", "guard-value"),
            ("_bd_ticket_crypt_9d2c", "crypt-value"),
            ("totally_unknown", "dropped"),
            ("msToken", "ms-token"),
        ]);
        assert_eq!(cookies.len(), 13, "every auxiliary and prefix cookie");
        // Exact names in whitelist order first (sessionid, msToken
        // among them), the prefix families after the exact set in
        // COOKIE_PREFIXES order, name as the tiebreaker.
        assert_eq!(
            cookies.names().collect::<Vec<_>>(),
            [
                "sessionid",
                "msToken",
                "UIFID",
                "UIFID_TEMP",
                "_waftokenid",
                "__ac_nonce",
                "__ac_signature",
                "d_ticket",
                "x-web-secsdk-uid",
                "__security_server_data_status",
                "__security_mc_2bf0",
                "bd_ticket_guard_1703",
                "_bd_ticket_crypt_9d2c",
            ]
        );
        assert!(
            cookies.to_cookie_header().contains("UIFID=uifid-value"),
            "the gate keys ride the header"
        );
        // The prefix families keep last-value-wins and empty-drop
        // like exact names.
        let refreshed = KeyCookies::from_pairs([
            ("__security_mc_1", "first"),
            ("__security_mc_1", "second"),
            ("bd_ticket_guard_2", ""),
        ]);
        assert_eq!(refreshed.names().collect::<Vec<_>>(), ["__security_mc_1"]);
        assert_eq!(refreshed.to_cookie_header(), "__security_mc_1=second");
    }

    /// U11-A1 — the login-detection vocabulary is untouched by the
    /// expansion: UIFID alone does NOT mark a login (the Argus gate's
    /// cookie is not a login marker); only the sessionid family does.
    #[test]
    fn the_expansion_does_not_touch_login_detection() {
        let gate_only = KeyCookies::from_pairs([
            ("UIFID", "uifid"),
            ("ttwid", "device"),
            ("__ac_signature", "sig"),
        ]);
        assert!(!gate_only.is_logged_in(), "UIFID is not a login marker");
        assert!(KeyCookies::from_pairs([("sessionid", "v")]).is_logged_in());
        assert!(KeyCookies::from_pairs([("sessionid_ss", "v")]).is_logged_in());
    }

    /// Only whitelisted names are retained, in whitelist order, with the
    /// last non-empty value winning.
    #[test]
    fn from_pairs_filters_to_the_whitelist() {
        let cookies = KeyCookies::from_pairs([
            ("ttwid", "device-token"),
            ("totally_unknown", "dropped-not-retained"),
            ("sessionid", "session-value"),
            ("sessionid", "session-value-2"),
            ("odin_tt", ""),
            ("s_v_web_id", "verify-id"),
        ]);
        assert_eq!(cookies.len(), 3);
        assert_eq!(
            cookies.names().collect::<Vec<_>>(),
            ["sessionid", "ttwid", "s_v_web_id"]
        );
        assert_eq!(
            cookies.to_cookie_header(),
            "sessionid=session-value-2; ttwid=device-token; s_v_web_id=verify-id"
        );
    }

    /// Login detection: any non-empty login key counts; device-only
    /// cookies (ttwid etc.) do not.
    #[test]
    fn login_detection_requires_a_login_key() {
        let device_only =
            KeyCookies::from_pairs([("ttwid", "device-token"), ("passport_csrf_token", "csrf")]);
        assert!(!device_only.is_logged_in());
        for key in LOGIN_COOKIE_KEYS {
            let logged_in = KeyCookies::from_pairs([(key, "value")]);
            assert!(logged_in.is_logged_in(), "{key} alone marks a login");
        }
        let both = KeyCookies::from_pairs([("sessionid", "a"), ("sessionid_ss", "b")]);
        assert!(both.is_logged_in());
    }

    /// The credential set never renders its values: Debug prints the
    /// redacted marker shape with key names only.
    #[test]
    fn debug_never_renders_values() {
        let cookies = KeyCookies::from_pairs([
            ("sessionid", "SUPER-SECRET-VALUE"),
            ("ttwid", "device-token"),
        ]);
        let rendered = format!("{cookies:?}");
        assert!(!rendered.contains("SUPER-SECRET-VALUE"), "no value leaks");
        assert!(rendered.contains("sessionid"), "key names are visible");
    }
}
