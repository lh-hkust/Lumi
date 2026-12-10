//! The page-bridge request face (design §1 P3/P6/P8; EB §3 L82/L94/L96).
//!
//! The wire shape the Douzy loopback body carried —
//! `{path, method: 'GET'|'POST', query: {flat str}, form: {flat str}}` —
//! ported verbatim as the serde structure [`BridgeRequest`]; only the
//! transport around it changed (design §4.5: single process, in-process
//! port, no loopback server, no token).
//!
//! Three protocol duties live at the construction point:
//!
//! - **SDK-param stripping** (P6, EB §3 L94): the direct chain signs its
//!   own requests with `msToken` (the query table), `a_bogus`
//!   ([`meta::sign_web_query`](crate::platform::douyin::meta)'s tail-append)
//!   and `uifid` — the page's own webmssdk hook manages all three, so a
//!   request handed to the bridge must not carry stale copies.
//!   [`BridgeRequest::new`] strips them ([`strip_sdk_params`]); the page
//!   SDK re-adds fresh ones itself. The strip list is exactly the
//!   reference's `SDK_MANAGED_PARAMS = {msToken, a_bogus, uifid}` — the
//!   case-sensitive, exact spellings; a case variant (`MsToken`) is not an
//!   SDK param and survives, and every other param survives untouched.
//!   `X-Bogus` (the direct chain's *fallback* signer) is deliberately not
//!   on the list: the reference's list names three, and the T U.18b router
//!   constructs bridge requests from the **unsigned** parameter table, so
//!   no signer output is present in practice — the strip is the defensive
//!   boundary the evidence pins, no wider.
//! - **Validation** ([`BridgeRequest::validate`]): the 14-path whitelist
//!   (P4 — `super::is_whitelisted`) and the serialized-size cap of 64 KiB
//!   (P8 — the loopback body limit, kept as the request-size guard).
//! - **Dedup-at-the-object-boundary** ([`FlatParams`]): the reference's
//!   flat object deduplicated repeated keys first-position/last-value
//!   (JS `JSON.parse`, Python `dict` update); the Rust-side pair list does
//!   the same at construction, so the wire object carries one entry per
//!   key in a stable order.
//!
//! Zero I/O discipline (T U.18a): no tauri/wry types, no ports, no tasks —
//! this module is pure data and pure functions; the `PageBridge` port
//! trait, the router seam, and the hidden window belong to T U.18b/T U.19.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::error::BridgeError;

// ---------------------------------------------------------------------------
// Method and the flat pair list
// ---------------------------------------------------------------------------

/// The two wire methods the protocol carries (P3: `method: 'GET'|'POST'`,
/// serialized in the reference's upper-case spelling).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum BridgeMethod {
    /// A plain query fetch (13 of the 14 whitelisted paths).
    Get,
    /// A form POST (`aweme/listcollection` — the form's only member).
    Post,
}

/// An ordered flat string→string pair list whose wire shape is the flat
/// JSON object `{flat str}` the reference's request body carried (P3).
///
/// Construction deduplicates the way the reference's JSON-object boundary
/// did: a repeated key keeps its **first position** and its **last value**
/// (JS `JSON.parse` / Python `dict` update semantics). Serialization emits
/// the pairs in order as one flat object; deserialization reads the
/// object's entries in stream order through the same dedup, so a wire text
/// with a repeated key (`{"a":"1","a":"2"}`) normalizes to the single
/// first-position/last-value pair the reference would have seen. Query
/// order is not part of the bridge protocol (the page SDK signs whatever
/// it sends), but preserving it keeps the request face byte-comparable to
/// the direct chain's parameter tables.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlatParams {
    pairs: Vec<(String, String)>,
}

impl FlatParams {
    /// Builds from raw pairs, deduplicating repeated keys
    /// first-position/last-value (the flat-object boundary semantics).
    pub fn from_pairs<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        let mut out: Vec<(String, String)> = Vec::new();
        for (key, value) in pairs {
            let key = key.into();
            let value = value.into();
            match out.iter_mut().find(|(existing, _)| *existing == key) {
                Some((_, slot)) => *slot = value,
                None => out.push((key, value)),
            }
        }
        Self { pairs: out }
    }

    /// The pairs in order.
    pub fn as_pairs(&self) -> &[(String, String)] {
        &self.pairs
    }

    /// The single value of `key` (one entry per key after construction
    /// dedup), last-position semantics like a flat object read.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, value)| value.as_str())
    }

    /// Iterates the pairs in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> + '_ {
        self.pairs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }

    /// The pair count.
    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    /// Whether no pair is present.
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }
}

impl Serialize for FlatParams {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // One flat string→string object, in pair order. `collect_map` over
        // the already-deduplicated pairs cannot emit duplicate keys.
        serializer.collect_map(self.pairs.iter().map(|(key, value)| (key, value)))
    }
}

impl<'de> Deserialize<'de> for FlatParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FlatParamsVisitor;

        impl<'de> serde::de::Visitor<'de> for FlatParamsVisitor {
            type Value = FlatParams;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a flat string-to-string JSON object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Self::Value, A::Error> {
                // MapAccess yields the entries in stream order; the same
                // first-position/last-value dedup the constructor applies
                // normalizes a repeated key in the wire text.
                let mut pairs: Vec<(String, String)> = Vec::new();
                while let Some((key, value)) = access.next_entry::<String, String>()? {
                    match pairs.iter_mut().find(|(existing, _)| *existing == key) {
                        Some((_, slot)) => *slot = value,
                        None => pairs.push((key, value)),
                    }
                }
                Ok(FlatParams { pairs })
            }
        }

        deserializer.deserialize_map(FlatParamsVisitor)
    }
}

// ---------------------------------------------------------------------------
// The request
// ---------------------------------------------------------------------------

/// The SDK-managed parameter names stripped at the construction point
/// (P6, EB §3 L94; the reference's `SDK_MANAGED_PARAMS`). Exact,
/// case-sensitive spellings; see the module doc for what deliberately
/// stays off the list.
pub const SDK_MANAGED_PARAMS: [&str; 3] = ["msToken", "a_bogus", "uifid"];

/// The serialized-size cap of one bridge request (P8, EB §3 L96: the
/// loopback body limit `body ≤ 64KB`, kept as the request-size guard on
/// the in-process form). Measured on the serde JSON serialization — the
/// transport-neutral equivalent of the body the reference measured.
pub const REQUEST_BODY_CAP: usize = 64 * 1024;

/// One page-bridge request (P3): the relative endpoint path, the method,
/// and the two flat pair lists. The serde shape is the reference's request
/// body verbatim —
/// `{"path":"…","method":"GET","query":{…},"form":{…}}`.
///
/// Construction ([`BridgeRequest::new`]) strips the SDK-managed params;
/// [`BridgeRequest::validate`] enforces the whitelist and the size cap
/// before any dispatch. Deserialization is the executor-side receipt path
/// and does **not** re-strip — the strip is the sender's duty (P6), just
/// as the reference's shell stripped before sending and the page executor
/// trusted what arrived.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeRequest {
    /// The `/aweme/v1/web/*` relative endpoint path (leading and trailing
    /// slash, the reference's URL form; `super::is_whitelisted` matches it).
    pub path: String,
    /// GET or POST.
    pub method: BridgeMethod,
    /// The flat query pairs (SDK params already stripped).
    pub query: FlatParams,
    /// The flat form pairs (the POST body; empty on GET).
    pub form: FlatParams,
}

impl BridgeRequest {
    /// Constructs the request, stripping the SDK-managed params from both
    /// pair lists (P6: the strip happens at the construction point —
    /// [`strip_sdk_params`] removes **every** instance of the three names,
    /// preserving the order of the survivors).
    pub fn new(
        path: impl Into<String>,
        method: BridgeMethod,
        query: &[(&str, &str)],
        form: &[(&str, &str)],
    ) -> Self {
        Self {
            path: path.into(),
            method,
            query: FlatParams::from_pairs(strip_sdk_params(query)),
            form: FlatParams::from_pairs(strip_sdk_params(form)),
        }
    }

    /// The protocol validations, in boundary order:
    ///
    /// 1. **P4** — the path must be inside the 14-path whitelist; the
    ///    whitelist is the router's hard boundary, so it is checked first.
    /// 2. **P8** — the serde-serialized request must fit the 64 KiB cap.
    ///
    /// [`BridgeError::NotWhitelisted`] / [`BridgeError::RequestTooLarge`]
    /// are the typed refusals; the caller (the T U.18b router seam at
    /// `meta`'s `web_send`) treats both as "do not bridge" and walks the
    /// direct chain unchanged.
    pub fn validate(&self) -> Result<(), BridgeError> {
        if !super::is_whitelisted(&self.path) {
            return Err(BridgeError::NotWhitelisted);
        }
        // All payload fields are strings/enums — serialization cannot
        // fail; should it ever, refusing the request (never bridging an
        // unmeasurable body) is the fail-closed side.
        let size = serde_json::to_string(self)
            .map(|body| body.len())
            .unwrap_or(usize::MAX);
        if size > REQUEST_BODY_CAP {
            return Err(BridgeError::RequestTooLarge);
        }
        Ok(())
    }
}

/// Strips the SDK-managed params ([`SDK_MANAGED_PARAMS`]) from one pair
/// list: every instance of the three exact names is removed, everything
/// else — values included — passes through unchanged, and the survivors
/// keep their order. Case variants are *not* SDK params (the reference
/// strips the three exact spellings) and survive; see the module doc.
pub fn strip_sdk_params(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .filter(|(key, _)| !SDK_MANAGED_PARAMS.contains(key))
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One strip-table case: the input pair list and the expected
    /// survivors.
    type StripCase<'a> = (&'a [(&'a str, &'a str)], &'a [(&'a str, &'a str)]);

    /// U18A-A2: the SDK-param strip table — each stripped name individually,
    /// repeated instances, and the no-false-strip survivors.
    #[test]
    fn sdk_param_strip_table() {
        // Each of the three, alone, is stripped from the query.
        let table: &[StripCase<'_>] = &[
            // (input, expected survivors)
            (&[("msToken", "tok-1"), ("aid", "6383")], &[("aid", "6383")]),
            (&[("aid", "6383"), ("a_bogus", "sig-1")], &[("aid", "6383")]),
            (&[("aid", "6383"), ("uifid", "u-1")], &[("aid", "6383")]),
            // Repeated SDK params: every instance goes.
            (
                &[
                    ("aid", "6383"),
                    ("msToken", "tok-1"),
                    ("msToken", "tok-2"),
                    ("a_bogus", "sig-1"),
                ],
                &[("aid", "6383")],
            ),
            // No-false-strip: real direct-chain params survive verbatim —
            // the web table's fixed keys, the websign trio's
            // verifyFp/fp/timestamp (the reference's strip list names
            // three names only), and the fallback signer X-Bogus (module
            // doc: the router constructs from the unsigned table; the
            // strip list mirrors the reference exactly).
            (
                &[
                    ("device_platform", "webapp"),
                    ("aid", "6383"),
                    ("aweme_id", "7350549646003625473"),
                    ("sec_uid", "MS4wLjABAAAA"),
                    ("cursor", "0"),
                    ("count", "20"),
                    ("verifyFp", "verify_x"),
                    ("fp", "verify_x"),
                    ("timestamp", "1700000000"),
                    ("X-Bogus", "fallback-sig"),
                ],
                &[
                    ("device_platform", "webapp"),
                    ("aid", "6383"),
                    ("aweme_id", "7350549646003625473"),
                    ("sec_uid", "MS4wLjABAAAA"),
                    ("cursor", "0"),
                    ("count", "20"),
                    ("verifyFp", "verify_x"),
                    ("fp", "verify_x"),
                    ("timestamp", "1700000000"),
                    ("X-Bogus", "fallback-sig"),
                ],
            ),
            // Case variants are not SDK params (exact-spelling strip).
            (
                &[
                    ("MsToken", "x"),
                    ("MSTOKEN", "x"),
                    ("a_Bogus", "x"),
                    ("UIFID", "x"),
                ],
                &[
                    ("MsToken", "x"),
                    ("MSTOKEN", "x"),
                    ("a_Bogus", "x"),
                    ("UIFID", "x"),
                ],
            ),
            // Empty input stays empty; values pass through untouched.
            (&[], &[]),
            (
                &[("keep", "value with = and &")],
                &[("keep", "value with = and &")],
            ),
        ];
        for (input, expected) in table {
            let stripped = strip_sdk_params(input);
            let expected: Vec<(String, String)> = expected
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            assert_eq!(stripped, expected, "input: {input:?}");
        }
    }

    /// U18A-A2 (constructor form): `new` strips both pair lists.
    #[test]
    fn construction_strips_sdk_params_from_query_and_form() {
        let request = BridgeRequest::new(
            "/aweme/v1/web/aweme/listcollection/",
            BridgeMethod::Post,
            &[("msToken", "tok"), ("collects_id", "7350549646003625473")],
            &[("uifid", "u-1"), ("count", "20")],
        );
        assert_eq!(
            request.query.as_pairs(),
            &[("collects_id".to_owned(), "7350549646003625473".to_owned())]
        );
        assert_eq!(
            request.form.as_pairs(),
            &[("count".to_owned(), "20".to_owned())]
        );
        // The strip is a pure function of the inputs — no state.
        let rebuilt = BridgeRequest::new(
            "/aweme/v1/web/aweme/listcollection/",
            BridgeMethod::Post,
            &[("collects_id", "7350549646003625473")],
            &[("count", "20")],
        );
        assert_eq!(request, rebuilt);
    }

    /// The flat-object boundary: repeated keys dedup first-position /
    /// last-value — on construction and on deserialization of a wire text
    /// carrying the repeat.
    #[test]
    fn flat_params_dedup_first_position_last_value() {
        let from_pairs = FlatParams::from_pairs([("a", "1"), ("b", "2"), ("a", "3")]);
        assert_eq!(
            from_pairs.as_pairs(),
            &[("a".into(), "3".into()), ("b".into(), "2".into())]
        );

        let from_wire: FlatParams =
            serde_json::from_str(r#"{"a":"1","b":"2","a":"3"}"#).expect("flat object");
        assert_eq!(
            from_wire, from_pairs,
            "the wire text's repeat dedups the same way"
        );

        // Serialization emits one entry per key, in order.
        let serialized = serde_json::to_string(&from_pairs).expect("serializes");
        assert_eq!(serialized, r#"{"a":"3","b":"2"}"#);
    }

    /// U18A-A1/A3 (shape pin): the request's serde wire shape is the
    /// reference body verbatim; the roundtrip is lossless, and the receipt
    /// path does not re-strip (the sender-side duty, P6).
    #[test]
    fn bridge_request_wire_shape_roundtrips() {
        let request = BridgeRequest::new(
            "/aweme/v1/web/aweme/detail/",
            BridgeMethod::Get,
            &[("aweme_id", "7350549646003625473"), ("aid", "6383")],
            &[],
        );
        let wire = serde_json::to_string(&request).expect("serializes");
        assert_eq!(
            wire,
            r#"{"path":"/aweme/v1/web/aweme/detail/","method":"GET","query":{"aweme_id":"7350549646003625473","aid":"6383"},"form":{}}"#
        );
        let back: BridgeRequest = serde_json::from_str(&wire).expect("parses back");
        assert_eq!(back, request);

        let post = BridgeRequest::new(
            "/aweme/v1/web/aweme/listcollection/",
            BridgeMethod::Post,
            &[("collects_id", "7350549646003625473")],
            &[("count", "18")],
        );
        let post_wire = serde_json::to_string(&post).expect("serializes");
        assert_eq!(
            post_wire,
            r#"{"path":"/aweme/v1/web/aweme/listcollection/","method":"POST","query":{"collects_id":"7350549646003625473"},"form":{"count":"18"}}"#
        );

        // The receipt path keeps what the wire carried: a wire text with a
        // not-yet-stripped SDK param deserializes with the param intact —
        // the strip is the construction duty, not the executor's.
        let raw: BridgeRequest = serde_json::from_str(
            r#"{"path":"/aweme/v1/web/aweme/detail/","method":"GET","query":{"msToken":"tok","aweme_id":"1"},"form":{}}"#,
        )
        .expect("parses");
        assert_eq!(raw.query.get("msToken"), Some("tok"));
        assert_eq!(raw.query.get("aweme_id"), Some("1"));
    }

    /// U18A-A1/A2 (validation): the whitelist boundary first, then the
    /// 64 KiB serialized-size cap — exactly at the cap passes, one byte
    /// over refuses.
    #[test]
    fn validate_enforces_whitelist_then_size_cap() {
        let whitelisted = BridgeRequest::new(
            "/aweme/v1/web/aweme/detail/",
            BridgeMethod::Get,
            &[("aweme_id", "1")],
            &[],
        );
        assert_eq!(whitelisted.validate(), Ok(()));

        // The alignment table's D4 counter-cases: the repo's own endpoints
        // that are not on the 14-path whitelist never pass.
        for path in [
            "/aweme/v1/web/aweme/collect/",
            "/aweme/v1/web/im/user/info/",
            "/aweme/v1/web/user/following/list/",
        ] {
            let request = BridgeRequest::new(path, BridgeMethod::Get, &[("cursor", "0")], &[]);
            assert_eq!(
                request.validate(),
                Err(BridgeError::NotWhitelisted),
                "path outside the whitelist: {path}"
            );
        }

        // The size cap: pad one value so the serialized request measures
        // exactly REQUEST_BODY_CAP, then one byte more.
        let request_for = |pad: usize| {
            let pad_value = "x".repeat(pad);
            BridgeRequest::new(
                "/aweme/v1/web/aweme/detail/",
                BridgeMethod::Get,
                &[("pad", pad_value.as_str())],
                &[],
            )
        };
        let measured = serde_json::to_string(&request_for(0))
            .expect("serializes")
            .len();
        let at_cap = request_for(REQUEST_BODY_CAP - measured);
        assert_eq!(
            serde_json::to_string(&at_cap).expect("serializes").len(),
            REQUEST_BODY_CAP
        );
        assert_eq!(at_cap.validate(), Ok(()), "exactly at the cap passes");
        let over_cap = request_for(REQUEST_BODY_CAP - measured + 1);
        assert_eq!(
            over_cap.validate(),
            Err(BridgeError::RequestTooLarge),
            "one byte over the cap refuses"
        );

        // A non-whitelisted AND oversized request names the whitelist
        // first — the boundary order validate() documents.
        let oversized_pad = "x".repeat(REQUEST_BODY_CAP);
        let both = BridgeRequest::new(
            "/aweme/v1/web/aweme/collect/",
            BridgeMethod::Get,
            &[("pad", oversized_pad.as_str())],
            &[],
        );
        assert_eq!(both.validate(), Err(BridgeError::NotWhitelisted));
    }
}
