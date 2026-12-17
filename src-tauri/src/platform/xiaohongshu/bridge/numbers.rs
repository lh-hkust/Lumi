//! int64 preservation on the bridge response path (design §4.2 P7;
//! `arbitrary_precision` is crate-global per `Cargo.toml:181-190`).
//!
//! The feature is Cargo-unified across the whole tree, so Xiaohongshu
//! inherits it for free. The mirror (not share) of douyin's
//! `numbers.rs` is ~10 lines of pure function; the object gate returns
//! Xiaohongshu's own [`BridgeError`](super::error::BridgeError), not
//! douyin's.
//!
//! P12's normalization gate: a delivered body that is not a JSON object
//! (a challenge page, HTML, a bare literal) is
//! [`BridgeError::BadResponse`] — `SignFailure` via
//! [`BridgeError::adapter_error`](super::error::BridgeError::adapter_error),
//! never a silent `{}`.

use serde_json::Value;

use super::error::BridgeError;

/// Normalizes one bridge answer's body text into a [`Value`]: the
/// precision-preserving parse (P7) with P12's object gate on top. A body
/// that fails to parse as JSON, or parses to anything but an object, is
/// [`BridgeError::BadResponse`]. The empty-200 marker never reaches this
/// gate — it is the retry ladder's transient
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

    /// Integer literals above 2^53 round-trip through the bridge response
    /// path — the `arbitrary_precision` feature keeps every digit.
    #[test]
    fn unsafe_integer_literals_round_trip_losslessly() {
        let goldens: &[(u64, u64)] = &[
            (9_007_199_254_740_992, 9_007_199_254_740_993),
            (7_350_549_646_003_625_473, 7_350_549_646_003_625_474),
            (18_446_744_073_709_551_614, 18_446_744_073_709_551_615),
        ];
        for &(low, high) in goldens {
            for literal in [low, high] {
                let body = format!(r#"{{"code":0,"note_id_num":{literal}}}"#);
                let value = normalize_body(&body).expect("object body normalizes");
                assert_eq!(
                    value["note_id_num"].as_u64(),
                    Some(literal),
                    "as_u64 must read {literal} exactly"
                );
                if literal <= i64::MAX as u64 {
                    assert_eq!(value["note_id_num"].as_i64(), Some(literal as i64),);
                }
                let reserialized =
                    serde_json::to_string(&value["note_id_num"]).expect("serializes");
                assert_eq!(
                    reserialized,
                    literal.to_string(),
                    "the {literal} literal must re-serialize as the identical digits"
                );
            }
        }
        // The negative edge of i64 survives.
        let body = r#"{"offset":-9223372036854775808,"max":9223372036854775807}"#;
        let value = normalize_body(body).expect("object body normalizes");
        assert_eq!(value["offset"].as_i64(), Some(i64::MIN));
        assert_eq!(value["max"].as_i64(), Some(i64::MAX));
    }

    /// Safe numbers and structures round-trip through the same gate.
    #[test]
    fn safe_numbers_and_structures_round_trip() {
        let body = r#"{"cursor":0,"has_more":true,"score":1.5,"nested":{"deep":[1,2,3]}}"#;
        let value = normalize_body(body).expect("object body normalizes");
        assert_eq!(value["cursor"].as_i64(), Some(0));
        assert_eq!(value["score"].as_f64(), Some(1.5));
        assert!(normalize_body("{}").expect("empty object").is_object());
    }

    /// Non-object bodies — the challenge-page shapes — are `BadResponse`.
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
                "body {body:?} must be a BadResponse"
            );
        }
    }
}
