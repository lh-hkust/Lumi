//! The live douyin PoC's digest and verdict (T U.19b — design §6's U-B1
//! gate; debug builds only).
//!
//! The gate's question: inside the hidden window, does the real douyin
//! page's webmssdk hook sign the fetch the §4.4 hook dispatches, so that
//! a whitelisted GATED endpoint passes the Argus gate? The answer is
//! read off one canary response — and that response is **platform
//! traffic**: on a logged-in profile it carries the profile's data, and
//! on any profile it is a body this app has no reason to archive. The
//! PoC record therefore keeps a digest of the answer, never the answer.
//!
//! * [`CanaryDigest`] — what the verdict needs and nothing else: the
//!   HTTP status, the body's length and kind, the body's
//!   `status_code`/`status_msg` (the message through `redact` and
//!   length-capped), the top-level key **names**, and the shape facts
//!   (`aweme_detail` present; its id equals the requested id). No body
//!   text crosses this type.
//! * [`PocVerdict`] — the digest read through the reference's failure
//!   table (EC §E): what one answer says about the gate.
//!
//! Zero I/O discipline: pure functions over a
//! [`BridgeAnswer`](crate::platform::douyin::bridge::BridgeAnswer). The
//! only caller is the debug-only canary command
//! (`ui::acquisition::dev_bridge_canary`).

use serde::Serialize;
use serde_json::Value;

use crate::platform::douyin::bridge::BridgeAnswer;
use crate::platform::douyin::meta::is_login_required;
use crate::utils::redact::redact;

/// How much of `status_msg` the digest keeps (the marker texts are a
/// few characters; a long message is not a message the verdict reads).
const STATUS_MSG_CAP: usize = 120;

/// How many top-level key names the digest keeps.
const KEY_CAP: usize = 40;

/// How much of one key name the digest keeps.
const KEY_LEN_CAP: usize = 64;

/// What kind of body the answer carried — a shape fact, not content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyKind {
    /// Zero bytes.
    Empty,
    /// A JSON object — the business API's answer shape.
    JsonObject,
    /// JSON that is not an object (an array, a bare literal).
    JsonOther,
    /// A body that starts with `<` — a challenge or error page.
    Html,
    /// Anything else.
    Text,
}

/// The redacted digest of one delivered canary answer (the struct doc
/// above lists the fields; none of them carries body text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CanaryDigest {
    /// The HTTP status the page-side fetch answered with.
    pub http_status: u16,
    /// The body's length in bytes.
    pub body_len: usize,
    /// The body's kind.
    pub body_kind: BodyKind,
    /// The body's `status_code` (JSON-object bodies).
    pub status_code: Option<i64>,
    /// The body's `status_msg` (JSON-object bodies) — redacted, capped.
    pub status_msg: Option<String>,
    /// The body's top-level key names (serde_json's map order), capped.
    pub top_level_keys: Vec<String>,
    /// Whether the body carries a non-null `aweme_detail` object.
    pub has_aweme_detail: bool,
    /// Whether `aweme_detail.aweme_id` equals the requested id (`None`
    /// when the body carries no comparable id).
    pub aweme_id_matches: Option<bool>,
    /// The shared login rule (`meta::is_login_required`: 2483 or the
    /// 请先登录/用户未登录 markers) over the body.
    pub login_required: bool,
    /// Whether the body text mentions the reference's Argus plugin
    /// marker (`ArgusSecurityPlugin` — EC §E's rejection signature).
    pub mentions_argus: bool,
    /// Whether the body text mentions the reference's missing-UIFID
    /// marker (`Uifid Not Found` — the cookie-side rejection).
    pub mentions_uifid_missing: bool,
}

/// What one canary answer says about the Argus gate — the reference's
/// failure table (EC §E) read over a [`CanaryDigest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PocVerdict {
    /// The business API answered "login required" (2483 / the login
    /// markers): the request reached the business layer, so the gate let
    /// the page fetch through — an anonymous profile's expected answer.
    LoginRequired,
    /// The business API answered `status_code` 0 — the gate passed and
    /// the business layer served the request (a logged-in profile's
    /// expected answer; [`CanaryDigest::has_aweme_detail`] says whether
    /// the detail itself came back).
    Delivered,
    /// A JSON object with another `status_code`: the business layer
    /// answered (the gate passed) and refused the request for its own
    /// reason — read `status_code` for which.
    BusinessError,
    /// HTTP 403/429 — the gate family's refusal (`ArgusSecurityPlugin`,
    /// or the edge WAF's rate limit).
    GateRejected,
    /// HTTP 200 with an empty body — the reference's anti-bot marker.
    EmptyBody,
    /// A body that is not a JSON object: a challenge or captcha page,
    /// plain text, a bare JSON literal.
    NonJson,
    /// A 5xx answer.
    ServerError,
}

impl PocVerdict {
    /// Whether this answer proves the page fetch **passed** the gate.
    ///
    /// `Some(true)`: the business layer's JSON came back (login
    /// required, delivered, or a business refusal — the gate answers
    /// 403/429, so a business body means the request got past it).
    /// `Some(false)`: this sample was refused (403/429) or drew the
    /// anti-bot marker. `None`: the answer says nothing about the gate
    /// (a server error, a non-JSON page).
    pub fn gate_passed(&self) -> Option<bool> {
        match self {
            PocVerdict::LoginRequired | PocVerdict::Delivered | PocVerdict::BusinessError => {
                Some(true)
            }
            PocVerdict::GateRejected | PocVerdict::EmptyBody => Some(false),
            PocVerdict::NonJson | PocVerdict::ServerError => None,
        }
    }
}

/// Digests one delivered canary answer against the requested aweme id —
/// the shape facts only, never the body text.
pub fn digest_answer(answer: &BridgeAnswer, expected_aweme_id: &str) -> CanaryDigest {
    let parsed: Option<Value> = serde_json::from_str(&answer.body).ok();
    let object = parsed.as_ref().filter(|value| value.is_object());
    let body_kind = match (&parsed, answer.body.is_empty()) {
        (Some(_), false) if object.is_some() => BodyKind::JsonObject,
        (Some(_), false) => BodyKind::JsonOther,
        (None, false) if answer.body.trim_start().starts_with('<') => BodyKind::Html,
        (None, false) => BodyKind::Text,
        (_, true) => BodyKind::Empty,
    };
    let (status_code, status_msg, top_level_keys, has_aweme_detail, aweme_id_matches) = match object
    {
        Some(value) => (
            value["status_code"].as_i64(),
            value["status_msg"].as_str().map(|message| {
                let capped: String = message.chars().take(STATUS_MSG_CAP).collect();
                redact(&capped).into_owned()
            }),
            value
                .as_object()
                .map(|map| {
                    map.keys()
                        .take(KEY_CAP)
                        .map(|key| key.chars().take(KEY_LEN_CAP).collect())
                        .collect()
                })
                .unwrap_or_default(),
            value["aweme_detail"].is_object(),
            value["aweme_detail"]["aweme_id"]
                .as_str()
                .map(|id| id == expected_aweme_id),
        ),
        None => (None, None, Vec::new(), false, None),
    };
    CanaryDigest {
        http_status: answer.status,
        body_len: answer.body.len(),
        body_kind,
        status_code,
        status_msg,
        top_level_keys,
        has_aweme_detail,
        aweme_id_matches,
        login_required: object.is_some_and(is_login_required),
        // Case-insensitive over an ASCII-folded copy: the markers are
        // ASCII, and the fold keeps the body text out of every branch.
        mentions_argus: answer
            .body
            .to_ascii_lowercase()
            .contains("argussecurityplugin"),
        mentions_uifid_missing: answer.body.to_ascii_lowercase().contains("uifid not found"),
    }
}

/// Reads one digest through the failure table (see [`PocVerdict`]).
pub fn poc_verdict(digest: &CanaryDigest) -> PocVerdict {
    match digest.http_status {
        403 | 429 => PocVerdict::GateRejected,
        500..=599 => PocVerdict::ServerError,
        _ => match digest.body_kind {
            BodyKind::Empty => PocVerdict::EmptyBody,
            BodyKind::JsonObject => {
                if digest.login_required {
                    PocVerdict::LoginRequired
                } else if digest.status_code == Some(0) {
                    PocVerdict::Delivered
                } else {
                    PocVerdict::BusinessError
                }
            }
            BodyKind::JsonOther | BodyKind::Html | BodyKind::Text => PocVerdict::NonJson,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The canary's requested id (the `dev_bridge_canary` request shape).
    const AWEME_ID: &str = "7350549646003625473";

    /// One delivered answer.
    fn answered(status: u16, body: &str) -> BridgeAnswer {
        BridgeAnswer {
            status,
            body: body.to_owned(),
        }
    }

    /// The digest over a delivered body, and its verdict.
    fn verdict_of(status: u16, body: &str) -> (CanaryDigest, PocVerdict) {
        let digest = digest_answer(&answered(status, body), AWEME_ID);
        let verdict = poc_verdict(&digest);
        (digest, verdict)
    }

    /// The failure table (EC §E), one row per answer shape: what each
    /// answer says about the gate, and whether it proves a pass.
    #[test]
    fn verdict_reads_the_reference_failure_table() {
        let table: &[(u16, &str, PocVerdict, Option<bool>)] = &[
            // 200 + 2483: login required — the anonymous profile's pass.
            (
                200,
                r#"{"status_code":2483,"status_msg":"请先登录","aweme_detail":null}"#,
                PocVerdict::LoginRequired,
                Some(true),
            ),
            // 200 + the login marker in the message alone.
            (
                200,
                r#"{"status_code":-1,"status_msg":"用户未登录"}"#,
                PocVerdict::LoginRequired,
                Some(true),
            ),
            // 200 + status_code 0 with the detail — the logged-in pass.
            (
                200,
                r#"{"status_code":0,"status_msg":"","aweme_detail":{"aweme_id":"7350549646003625473"}}"#,
                PocVerdict::Delivered,
                Some(true),
            ),
            // The gate family.
            (403, "", PocVerdict::GateRejected, Some(false)),
            (
                403,
                "<html>ArgusSecurityPlugin rejected</html>",
                PocVerdict::GateRejected,
                Some(false),
            ),
            (429, "", PocVerdict::GateRejected, Some(false)),
            // The anti-bot marker.
            (200, "", PocVerdict::EmptyBody, Some(false)),
            // A challenge page / a bare JSON literal.
            (200, "<html>verify</html>", PocVerdict::NonJson, None),
            (200, "[]", PocVerdict::NonJson, None),
            (200, "42", PocVerdict::NonJson, None),
            // The server side.
            (503, "", PocVerdict::ServerError, None),
            (500, "{\"status_code\":0}", PocVerdict::ServerError, None),
            // A business refusal that is not the login rule.
            (
                200,
                r#"{"status_code":4004,"status_msg":"作品不存在"}"#,
                PocVerdict::BusinessError,
                Some(true),
            ),
        ];
        for (status, body, expected_verdict, expected_gate) in table {
            let (digest, verdict) = verdict_of(*status, body);
            assert_eq!(verdict, *expected_verdict, "status {status}: {body:?}");
            assert_eq!(
                verdict.gate_passed(),
                *expected_gate,
                "status {status}: {body:?}"
            );
            assert_eq!(digest.http_status, *status);
        }
    }

    /// The digest carries the shape facts the verdict reads: the code,
    /// the redacted message, the key names, the detail facts.
    #[test]
    fn digest_keeps_the_shape_facts() {
        let (digest, _) = verdict_of(
            200,
            r#"{"status_code":2483,"status_msg":"请先登录","aweme_detail":null,"extra":{"a":"b"}}"#,
        );
        assert_eq!(digest.body_kind, BodyKind::JsonObject);
        assert_eq!(digest.status_code, Some(2483));
        assert_eq!(digest.status_msg.as_deref(), Some("请先登录"));
        assert_eq!(
            digest.top_level_keys,
            ["aweme_detail", "extra", "status_code", "status_msg"]
        );
        assert!(!digest.has_aweme_detail);
        assert_eq!(digest.aweme_id_matches, None);
        assert!(digest.login_required);
        assert_eq!(digest.body_len, 86);

        let (delivered, _) = verdict_of(
            200,
            r#"{"status_code":0,"aweme_detail":{"aweme_id":"7350549646003625473"}}"#,
        );
        assert!(delivered.has_aweme_detail);
        assert_eq!(delivered.aweme_id_matches, Some(true));
        assert!(!delivered.login_required);

        // Another work's id is reported, not matched.
        let (other, _) = verdict_of(
            200,
            r#"{"status_code":0,"aweme_detail":{"aweme_id":"7350000000000000001"}}"#,
        );
        assert_eq!(other.aweme_id_matches, Some(false));

        // The Argus markers are shape facts over any body kind.
        let (argus, _) = verdict_of(403, "ArgusSecurityPlugin: Uifid Not Found");
        assert!(argus.mentions_argus);
        assert!(argus.mentions_uifid_missing);
        assert_eq!(argus.body_kind, BodyKind::Text);
    }

    /// The red line: no body text crosses the digest — neither a
    /// description, nor a credential-shaped value, nor a key's value;
    /// and a message that carries a credential is redacted.
    #[test]
    fn the_digest_never_carries_body_text() {
        let body = r#"{"status_code":0,"status_msg":"ok","desc":"城市夜景延时摄影 SECRET-DESC-123","msToken":"SECRET-TOKEN-456","sessionid":"SECRET-SESSION-789","aweme_detail":{"aweme_id":"7350549646003625473","desc":"SECRET-DETAIL-000"}}"#;
        let (digest, _) = verdict_of(200, body);
        let serialized = serde_json::to_string(&digest).expect("the digest serializes");
        for secret in [
            "SECRET-DESC-123",
            "SECRET-TOKEN-456",
            "SECRET-SESSION-789",
            "SECRET-DETAIL-000",
            "城市夜景延时摄影",
        ] {
            assert!(
                !serialized.contains(secret),
                "the digest leaked {secret:?}: {serialized}"
            );
        }
        // Key names survive (they are the shape); values never do.
        assert!(serialized.contains("\"msToken\""));

        // A status message with a credential-shaped value is redacted.
        let (leaky, _) = verdict_of(
            200,
            r#"{"status_code":2483,"status_msg":"请先登录 sessionid=SECRET-MSG-1"}"#,
        );
        assert_eq!(
            leaky.status_msg.as_deref(),
            Some("请先登录 sessionid=[REDACTED]")
        );
        assert!(!serde_json::to_string(&leaky)
            .expect("serializes")
            .contains("SECRET-MSG-1"));

        // A non-JSON body contributes its markers and nothing else.
        let (page, _) = verdict_of(200, "<html>SECRET-HTML-9</html>");
        let page_wire = serde_json::to_string(&page).expect("serializes");
        assert!(!page_wire.contains("SECRET-HTML-9"));
    }

    /// The caps: a long message is cut before it is redacted, and a wide
    /// object contributes at most `KEY_CAP` names of at most
    /// `KEY_LEN_CAP` characters.
    #[test]
    fn long_messages_and_wide_objects_are_capped() {
        let long = "长".repeat(STATUS_MSG_CAP + 40);
        let (digest, _) = verdict_of(
            200,
            &format!(r#"{{"status_code":0,"status_msg":"{long}"}}"#),
        );
        assert_eq!(
            digest
                .status_msg
                .as_ref()
                .map(|message| message.chars().count()),
            Some(STATUS_MSG_CAP)
        );

        let wide: String = (0..KEY_CAP + 10)
            .map(|index| format!(r#""k{index:070}":"v{index}""#))
            .collect::<Vec<_>>()
            .join(",");
        let (digest, _) = verdict_of(200, &format!("{{{wide}}}"));
        assert_eq!(digest.top_level_keys.len(), KEY_CAP);
        assert!(digest
            .top_level_keys
            .iter()
            .all(|key| key.chars().count() <= KEY_LEN_CAP));
        // The values of a wide object are not shape facts.
        assert!(!serde_json::to_string(&digest)
            .expect("serializes")
            .contains("\"v1\""));
    }

    /// The body kinds over the edge shapes: whitespace-only is text (the
    /// anti-bot marker is zero bytes exactly, the ladder's own rule).
    #[test]
    fn body_kinds_over_the_edge_shapes() {
        for (body, kind) in [
            ("", BodyKind::Empty),
            ("  ", BodyKind::Text),
            (" {\"a\":1} ", BodyKind::JsonObject),
            ("\"str\"", BodyKind::JsonOther),
            ("null", BodyKind::JsonOther),
            (" \n<html>", BodyKind::Html),
            ("not json", BodyKind::Text),
        ] {
            let (digest, _) = verdict_of(200, body);
            assert_eq!(digest.body_kind, kind, "body {body:?}");
        }
    }
}
