//! Golden-vector tests for the douyin sign engine — the crate-side twin of
//! the application suite (`src-tauri/tests/sign_golden.rs`).
//!
//! Each algorithm's table in `tests/fixtures/golden/sign/` holds fixed
//! inputs → expected outputs recorded by running the Python reference
//! implementation (jiji262/douyin-downloader, MIT) with every
//! nondeterministic input pinned (see the fixtures README for the
//! regeneration method). These tests drive the Rust port table-driven and
//! demand **byte-exact** equality per row.
//!
//! T2/T3 note: the application's in-tree sign modules and this crate carry
//! the same fixture tables through the transition — both implementations
//! stay pinned against the same reference rows; T4 deletes the twin suites
//! together with the in-tree modules.

use douyin_api::sign::abogus::{a_bogus, ABogusRequest};
use douyin_api::sign::ms_token::{compose_false_ms_token, MS_TOKEN_ALPHABET};
use douyin_api::sign::websign::{sign_web_url, web_signature};
use douyin_api::sign::xbogus::x_bogus;
use douyin_api::sign::xgorgon::x_gorgon;

/// Parses a golden table (compile-time embedded — a missing file breaks the
/// build, which is exactly the hermetic behavior the fixtures README wants).
fn table(file: &str) -> serde_json::Value {
    let raw = match file {
        "websign" => include_str!("fixtures/golden/sign/websign.json"),
        "xbogus" => include_str!("fixtures/golden/sign/xbogus.json"),
        "xgorgon" => include_str!("fixtures/golden/sign/xgorgon.json"),
        "abogus" => include_str!("fixtures/golden/sign/abogus.json"),
        "ms_token" => include_str!("fixtures/golden/sign/ms_token.json"),
        other => panic!("unknown golden table {other}"),
    };
    serde_json::from_str(raw).unwrap_or_else(|err| panic!("{file}.json must parse: {err}"))
}

fn vectors(table: &serde_json::Value, key: &str) -> Vec<serde_json::Value> {
    table[key]
        .as_array()
        .unwrap_or_else(|| panic!("golden table misses `{key}`"))
        .clone()
}

#[test]
fn websign_golden_vectors_are_byte_exact() {
    let table = table("websign");
    let rows = vectors(&table, "vectors");
    assert!(
        rows.len() >= 8,
        "expected a real table, got {} rows",
        rows.len()
    );
    for vector in &rows {
        let name = vector["name"].as_str().expect("name");
        let uifid = vector["uifid"].as_str().expect("uifid");
        let timestamp = vector["timestamp"].as_str().expect("timestamp");
        let query = vector["query"].as_str().expect("query");
        let salt = vector["salt"].as_str().expect("salt");
        let expected = vector["expected"].as_str().expect("expected");
        assert_eq!(
            web_signature(uifid, timestamp, query, salt),
            expected,
            "websign vector `{name}` must match the reference byte for byte"
        );
    }

    for vector in vectors(&table, "url_vectors") {
        let name = vector["name"].as_str().expect("name");
        let url = vector["url"].as_str().expect("url");
        let uifid = vector["uifid"].as_str().expect("uifid");
        let verify_fp = vector["verify_fp"].as_str();
        let timestamp = vector["timestamp"].as_u64().expect("timestamp");
        let salt = vector["salt"].as_str().expect("salt");
        let expected_url = vector["expected_url"].as_str().expect("expected_url");
        assert_eq!(
            sign_web_url(url, uifid, verify_fp, timestamp, salt).expect("url signs"),
            expected_url,
            "websign url vector `{name}` must match the reference byte for byte"
        );
    }
}

#[test]
fn xbogus_golden_vectors_are_byte_exact() {
    let rows = vectors(&table("xbogus"), "vectors");
    assert!(
        rows.len() >= 6,
        "expected a real table, got {} rows",
        rows.len()
    );
    for vector in &rows {
        let name = vector["name"].as_str().expect("name");
        let url = vector["url"].as_str().expect("url");
        let user_agent = vector["user_agent"].as_str().expect("user_agent");
        let timestamp = vector["timestamp"].as_u64().expect("timestamp") as u32;
        let expected = vector["expected"].as_str().expect("expected");
        assert_eq!(
            x_bogus(url, user_agent, timestamp).expect("xbogus signs"),
            expected,
            "xbogus vector `{name}` must match the reference byte for byte"
        );
    }
}

#[test]
fn xgorgon_golden_vectors_are_byte_exact() {
    let rows = vectors(&table("xgorgon"), "vectors");
    assert!(
        rows.len() >= 8,
        "expected a real table, got {} rows",
        rows.len()
    );
    for vector in &rows {
        let name = vector["name"].as_str().expect("name");
        let query = vector["query"].as_str().expect("query");
        let khronos = vector["khronos"].as_u64().expect("khronos") as u32;
        let body = vector["body"].as_str().expect("body");
        let cookie = vector["cookie"].as_str().expect("cookie");
        let expected = vector["expected"].as_str().expect("expected");
        assert_eq!(
            x_gorgon(query, khronos, body, cookie),
            expected,
            "xgorgon vector `{name}` must match the reference byte for byte"
        );
    }
}

#[test]
fn abogus_golden_vectors_are_byte_exact() {
    let rows = vectors(&table("abogus"), "vectors");
    assert!(
        rows.len() >= 7,
        "expected a real table, got {} rows",
        rows.len()
    );
    for vector in &rows {
        let name = vector["name"].as_str().expect("name");
        let random_values: [u16; 3] = vector["random_values"]
            .as_array()
            .and_then(|picks| {
                let values: Vec<u16> = picks
                    .iter()
                    .map(|pick| pick.as_u64().expect("u16 draw") as u16)
                    .collect();
                values.try_into().ok()
            })
            .expect("three random_values");
        let request = ABogusRequest {
            params: vector["params"].as_str().expect("params"),
            body: vector["body"].as_str().expect("body"),
            user_agent: vector["user_agent"].as_str().expect("user_agent"),
            fingerprint: vector["fingerprint"].as_str().expect("fingerprint"),
            start_ms: vector["start_ms"].as_u64().expect("start_ms"),
            end_ms: vector["end_ms"].as_u64().expect("end_ms"),
            random_values,
        };
        let salt = vector["salt"].as_str().expect("salt");
        let expected = vector["expected"].as_str().expect("expected");
        assert_eq!(
            a_bogus(&request, salt).expect("abogus signs"),
            expected,
            "abogus vector `{name}` must match the reference byte for byte"
        );
    }
}

#[test]
fn ms_token_golden_vectors_are_byte_exact() {
    let table = table("ms_token");
    let alphabet = table["alphabet"].as_str().expect("alphabet");
    let rows = vectors(&table, "vectors");
    assert!(
        rows.len() >= 2,
        "expected a real table, got {} rows",
        rows.len()
    );
    for vector in &rows {
        let name = vector["name"].as_str().expect("name");
        let picks: Vec<usize> = vector["picks"]
            .as_array()
            .expect("picks")
            .iter()
            .map(|pick| pick.as_u64().expect("usize pick") as usize)
            .collect();
        let expected = vector["expected"].as_str().expect("expected");
        assert_eq!(
            compose_false_ms_token(alphabet, &picks).expect("token composes"),
            expected,
            "ms_token vector `{name}` must match the reference byte for byte"
        );
    }
    // The pinned alphabet is exactly what the module ships.
    assert_eq!(alphabet, MS_TOKEN_ALPHABET);
}
