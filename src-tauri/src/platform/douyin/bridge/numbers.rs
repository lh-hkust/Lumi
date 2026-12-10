//! int64 preservation on the bridge response path (design §1 P7; EB §3
//! L95; EC §D/§E).
//!
//! The hazard the reference guarded with `quoteUnsafeIntegerLiterals`:
//! an id literal above 2^53 (19-digit `collects_id` / `aweme_id` values)
//! losing digits wherever a JavaScript number parse touches it. The
//! decision (P7's primary recommendation, gated by risk U-B4's evidence
//! rule): **`serde_json`'s `arbitrary_precision` feature is enabled**
//! (the `lumicatch` crate's `Cargo.toml` line) — a parsed
//! [`serde_json::Value`] keeps every numeric literal's exact text, so
//! `as_i64` reads the 19-digit ids, serialization re-emits the identical
//! digits, and literals beyond u64 (which the default `Number` would
//! degrade to f64) survive as their literal text. The feature is
//! Cargo-unified across the whole tree (U-B4: crate-global behavior), so
//! its acceptance evidence is the full check chain re-run green — the
//! backup plan (a pre-parse scan quoting unsafe literals, the reference's
//! own trick) was not needed.
//!
//! The transport analysis that makes this sufficient: this port's §4.4
//! hook carries the body as **text** (`Response.text()` → a JSON-escaped
//! string through `takeDone`), so no JavaScript number parse ever touches
//! the bytes; the only number boundary on the bridge path is the Rust
//! parse below.
//!
//! P12's normalization gate lives here too: a delivered body that is not
//! a JSON object (a challenge page, HTML, a bare literal) is
//! [`BridgeError::BadResponse`] — the same exit the direct chain's
//! non-JSON answer takes (`AdapterError::SignFailure` via
//! [`BridgeError::adapter_error`]). The reference degraded a non-dict
//! body to `{}`; the design deliberately routes it to the typed refusal
//! instead (P12's documented divergence).

use serde_json::Value;

use super::error::BridgeError;

/// Normalizes one bridge answer's body text into a [`Value`]: the
/// precision-preserving parse (P7 — see the module doc) with P12's object
/// gate on top. A body that fails to parse as JSON, or parses to anything
/// but an object, is [`BridgeError::BadResponse`]. The empty-200 marker
/// never reaches this gate — it is the retry ladder's transient
/// ([`super::retry`]), classified before normalization runs.
pub fn normalize_body(text: &str) -> Result<Value, BridgeError> {
    let value: Value = serde_json::from_str(text).map_err(|_| BridgeError::BadResponse)?;
    if value.is_object() {
        Ok(value)
    } else {
        Err(BridgeError::BadResponse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// U18A-A3 (golden): integer literals above 2^53 round-trip through
    /// the bridge response path — parse to `as_i64`, serialize back to the
    /// identical digits — spanning the JS-unsafe range up to u64's max.
    #[test]
    fn unsafe_integer_literals_round_trip_losslessly() {
        let goldens: &[(u64, u64)] = &[
            (9_007_199_254_740_992, 9_007_199_254_740_993), // 2^53, 2^53+1
            (7_350_549_646_003_625_473, 7_350_549_646_003_625_474), // 19-digit collects_id shapes
            (18_446_744_073_709_551_614, 18_446_744_073_709_551_615), // u64::MAX-1, u64::MAX
        ];
        for &(low, high) in goldens {
            for literal in [low, high] {
                let body = format!(r#"{{"status_code":0,"collects_id":{literal}}}"#);
                let value = normalize_body(&body).expect("object body normalizes");
                assert_eq!(
                    value["collects_id"].as_u64(),
                    Some(literal),
                    "as_u64 must read {literal} exactly"
                );
                if literal <= i64::MAX as u64 {
                    assert_eq!(
                        value["collects_id"].as_i64(),
                        Some(literal as i64),
                        "as_i64 must read {literal} exactly"
                    );
                } else {
                    // Above i64::MAX (u64::MAX's edge): honestly out of
                    // i64's range — none, never a rounded guess.
                    assert_eq!(value["collects_id"].as_i64(), None);
                }
                // The precision pin: serializing the number VALUE itself
                // must re-emit the identical digits — the exact property
                // P7 demands (the literal survives; a `Value`'s object
                // keys order alphabetically, which is pre-existing
                // serde_json behavior, not a precision fact).
                let reserialized =
                    serde_json::to_string(&value["collects_id"]).expect("serializes");
                assert_eq!(
                    reserialized,
                    literal.to_string(),
                    "the {literal} literal must re-serialize as the identical digits"
                );
                // And the whole object round-trips content-stable.
                let round: Value =
                    serde_json::from_str(&serde_json::to_string(&value).expect("serializes"))
                        .expect("parses back");
                assert_eq!(round, value);
            }
        }
        // The negative edge of i64 survives the same way.
        let body = r#"{"offset":-9223372036854775808,"max":9223372036854775807}"#;
        let value = normalize_body(body).expect("object body normalizes");
        assert_eq!(value["offset"].as_i64(), Some(i64::MIN));
        assert_eq!(
            serde_json::to_string(&value["offset"]).expect("serializes"),
            "-9223372036854775808"
        );
        assert_eq!(value["max"].as_i64(), Some(i64::MAX));
        assert_eq!(
            serde_json::to_string(&value["max"]).expect("serializes"),
            "9223372036854775807"
        );
    }

    /// U18A-A3 (arbitrary_precision pin): literals *beyond* u64 keep their
    /// exact text instead of degrading to f64 — the property the feature
    /// was enabled for. `as_i64` reports none (out of range, honestly),
    /// and serialization preserves every digit.
    #[test]
    fn literals_beyond_u64_keep_their_text() {
        for literal in ["18446744073709551616", "123456789012345678901234567890"] {
            let body = format!(r#"{{"collects_id":{literal}}}"#);
            let value = normalize_body(&body).expect("object body normalizes");
            assert_eq!(
                value["collects_id"].as_i64(),
                None,
                "beyond i64 is out of range — none, not a rounded guess"
            );
            let reserialized = serde_json::to_string(&value).expect("serializes");
            assert!(
                reserialized.contains(literal),
                "the {literal} literal must survive serialization digit-exact: {reserialized}"
            );
        }
    }

    /// U18A-A3 (full path): the request→bridge→response round-trip — a
    /// `BridgeAnswer` carrying a 19-digit id in its body text survives
    /// the answer's own serde boundary, then normalization reads and
    /// re-emits it exactly.
    #[test]
    fn answer_carries_unsafe_integers_through_both_boundaries() {
        let answer = super::super::BridgeAnswer {
            status: 200,
            body: r#"{"status_code":0,"collects_id":7350549646003625473}"#.to_owned(),
        };
        let wire = serde_json::to_string(&answer).expect("serializes");
        let back: super::super::BridgeAnswer = serde_json::from_str(&wire).expect("parses back");
        assert_eq!(back, answer);

        let value = normalize_body(&back.body).expect("object body normalizes");
        assert_eq!(
            value["collects_id"].as_i64(),
            Some(7_350_549_646_003_625_473)
        );
        assert_eq!(
            serde_json::to_string(&value["collects_id"]).expect("serializes"),
            "7350549646003625473"
        );
    }

    /// Safe numbers are unaffected: JS-safe integers, floats, and nested
    /// objects all round-trip through the same gate.
    #[test]
    fn safe_numbers_and_structures_round_trip() {
        let body = r#"{"cursor":0,"has_more":true,"score":1.5,"count":9007199254740991,"nested":{"deep":[1,2,3]}}"#;
        let value = normalize_body(body).expect("object body normalizes");
        assert_eq!(value["count"].as_i64(), Some(9_007_199_254_740_991));
        assert_eq!(value["score"].as_f64(), Some(1.5));
        // Content-stable round-trip (a `Value`'s object keys order
        // alphabetically — pre-existing serde_json behavior).
        let round: Value =
            serde_json::from_str(&serde_json::to_string(&value).expect("serializes"))
                .expect("parses back");
        assert_eq!(round, value, "canonical literals re-serialize canonically");
        // The empty object is a valid (if useless) object body.
        assert!(normalize_body("{}")
            .expect("empty object is an object")
            .is_object());
    }

    /// U18A-A4 support (P12's object gate): non-object bodies — the
    /// challenge-page shapes — are `BadResponse`, never a silent `{}`.
    #[test]
    fn non_object_bodies_are_bad_responses() {
        for body in [
            "<html><body>challenge</body></html>",
            "[]",
            r#""a bare string""#,
            "42",
            "null",
            "true",
            "{broken json",
            "",
            "   ",
        ] {
            assert_eq!(
                normalize_body(body),
                Err(BridgeError::BadResponse),
                "body {body:?} must be a BadResponse, not a degrade to {{}}"
            );
        }
    }
}
