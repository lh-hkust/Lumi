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
//! * `COOKIE_WHITELIST` — the reference's cookie-reporting whitelist
//!   plus `cookie_manager.py`'s required request keys (`ttwid`,
//!   `odin_tt`, `passport_csrf_token`): exactly the cookie set a login
//!   session captures and stores.
//!
//! [`KeyCookies`] is the value object crossing the login flow: it never
//! renders its values (`Debug` prints a redacted marker, there is no
//! `Display`, no `Serialize`), so an accidental `tracing::debug!("{:?}")`
//! cannot leak a credential into a log sink (AGENTS.md red line — the
//! `redact` filter stays the second line of defense).

/// The cookie names whose presence marks a completed login: any one
/// non-empty value means logged in (the reference's `LOGIN_COOKIE_KEYS`).
pub const LOGIN_COOKIE_KEYS: [&str; 2] = ["sessionid", "sessionid_ss"];

/// The cookie names a login session retains (the reference's
/// `COOKIE_WHITELIST` — the union of its session cookie set, its
/// reporting whitelist, and `cookie_manager`'s required request keys).
/// Everything outside this list stays in the WebView profile and is
/// never persisted.
pub const COOKIE_WHITELIST: [&str; 10] = [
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
];

/// The whitelisted key cookies of one login (name → value), in
/// [`COOKIE_WHITELIST`] order.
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
    /// Filters raw cookie pairs down to the whitelist (last value wins
    /// per name; empty values drop out), keeping whitelist order.
    pub fn from_pairs<I, S>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (S, S)>,
        S: Into<String>,
    {
        let mut collected: Vec<(String, String)> = Vec::new();
        for (name, value) in pairs {
            let (name, value) = (name.into(), value.into());
            if !COOKIE_WHITELIST.contains(&name.as_str()) || value.is_empty() {
                continue;
            }
            match collected.iter_mut().find(|(kept, _)| *kept == name) {
                Some(slot) => slot.1 = value,
                None => collected.push((name, value)),
            }
        }
        // Whitelist order, so the stored set (and its derived Cookie
        // header) is stable regardless of the WebView's enumeration
        // order.
        collected.sort_by_key(|(name, _)| {
            COOKIE_WHITELIST
                .iter()
                .position(|key| key == name)
                .expect("collected names are whitelist members")
        });
        Self { entries: collected }
    }

    /// Parses a stored Cookie header (`name=value; name2=value2`) back
    /// into the whitelist-filtered set — the maintenance lane's
    /// unseal-and-probe half (the row stores the header the landing
    /// sealed; the probe consumes the set). The same
    /// whitelist/last-value-wins/empty-drop rules as [`Self::from_pairs`]
    /// apply, so the round trip `from_cookie_header(to_cookie_header())`
    /// is the identity on any set this type produces.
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
    /// capture contract this module pins.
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
            ]
        );
    }

    /// Only whitelisted names are retained, in whitelist order, with the
    /// last non-empty value winning.
    #[test]
    fn from_pairs_filters_to_the_whitelist() {
        let cookies = KeyCookies::from_pairs([
            ("ttwid", "device-token"),
            ("__ac_nonce", "dropped-not-whitelisted"),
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
