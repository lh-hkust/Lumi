//! Golden-vector tests for the douyin sign engine (T 1.2).
//!
//! Each algorithm's table in `tests/fixtures/golden/sign/` holds fixed
//! inputs → expected outputs recorded by running the Python reference
//! implementation (jiji262/douyin-downloader, MIT) on this machine with every
//! nondeterministic input pinned (see the fixtures README for the
//! regeneration method). These tests drive the Rust port table-driven and
//! demand **byte-exact** equality per row.
//!
//! T4 (the crate convergence): the sign algorithms now live in the
//! `douyin-api` crate; the app-side `platform::douyin::sign` module is the
//! facade. This suite keeps running the same fixture tables **through the
//! facade** — the convergence's zero-drift evidence: the app's consumed
//! import surface resolves to the crate's implementation and produces the
//! same byte-exact outputs (the crate's own suite runs the same fixtures
//! against the implementation directly).

use std::fs;
use std::path::PathBuf;

use lumicatch_lib::platform::douyin::sign::abogus::{a_bogus, ABogusRequest};
use lumicatch_lib::platform::douyin::sign::config::{DouyinSignConfig, SignConfig};
use lumicatch_lib::platform::douyin::sign::ms_token::{compose_false_ms_token, MS_TOKEN_ALPHABET};
use lumicatch_lib::platform::douyin::sign::websign::sign_web_url;
use lumicatch_lib::platform::douyin::sign::websign::web_signature;
use lumicatch_lib::platform::douyin::sign::xbogus::x_bogus;
use lumicatch_lib::platform::douyin::sign::xgorgon::x_gorgon;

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

// ---------------------------------------------------------------------------
// Acceptance: swapping the salt is a config edit — same process, no rebuild.
// ---------------------------------------------------------------------------

/// A config body with swappable salts.
const CONFIG_TEMPLATE: &str = "[douyin]\nsecsdk_salt = \"{secsdk}\"\nabogus_salt = \"{abogus}\"\napp_id = 1128\napp_version = \"39.5.0\"\ndevice_model = \"Pixel 6\"\n";

fn temp_config_path() -> PathBuf {
    std::env::temp_dir().join(format!("lumicatch-sign-swap-{}.toml", std::process::id()))
}

fn write_config(path: &PathBuf, secsdk: &str, abogus: &str) {
    fs::write(
        path,
        CONFIG_TEMPLATE
            .replace("{secsdk}", secsdk)
            .replace("{abogus}", abogus),
    )
    .expect("write temp config");
}

fn find_vector(table: &serde_json::Value, name: &str) -> serde_json::Value {
    table["vectors"]
        .as_array()
        .expect("vectors")
        .iter()
        .find(|vector| vector["name"].as_str() == Some(name))
        .cloned()
        .unwrap_or_else(|| panic!("vector `{name}` missing"))
}

#[test]
fn swapping_the_salt_in_the_config_file_changes_signatures_without_a_rebuild() {
    // Salt values and fixed inputs mirror the golden tables; expected outputs
    // come from the same reference run (websign rows `basic`/`salt_b_basic`,
    // abogus rows `get_basic`/`salt_b`).
    let websign_table = table("websign");
    let abogus_table = table("abogus");
    let websign_a = find_vector(&websign_table, "basic");
    let websign_b = find_vector(&websign_table, "salt_b_basic");
    let abogus_a = find_vector(&abogus_table, "get_basic");
    let abogus_b = find_vector(&abogus_table, "salt_b");
    let salt_a = websign_a["salt"].as_str().expect("salt a");
    let salt_b = websign_b["salt"].as_str().expect("salt b");
    let expected_a = websign_a["expected"].as_str().expect("md5 a");
    let expected_b = websign_b["expected"].as_str().expect("md5 b");
    let query = websign_a["query"].as_str().expect("query");
    let uifid = websign_a["uifid"].as_str().expect("uifid");
    let timestamp = websign_a["timestamp"].as_str().expect("timestamp");
    let abogus_salt_a = abogus_a["salt"].as_str().expect("abogus salt a");
    let abogus_salt_b = abogus_b["salt"].as_str().expect("abogus salt b");

    let path = temp_config_path();
    write_config(&path, salt_a, abogus_salt_a);

    // Phase A: compute under salt A by reading the config from disk.
    let config_a = SignConfig::load_from(&path).expect("config A loads");
    assert_eq!(
        config_a.douyin,
        DouyinSignConfig {
            secsdk_salt: salt_a.to_owned(),
            abogus_salt: abogus_salt_a.to_owned(),
            app_id: 1128,
            app_version: "39.5.0".to_owned(),
            device_model: "Pixel 6".to_owned(),
        }
    );
    let websign_a = web_signature(uifid, timestamp, query, &config_a.douyin.secsdk_salt);
    let abogus_out_a = {
        let request = ABogusRequest {
            params: abogus_a["params"].as_str().expect("params"),
            body: abogus_a["body"].as_str().expect("body"),
            user_agent: abogus_a["user_agent"].as_str().expect("user_agent"),
            fingerprint: abogus_a["fingerprint"].as_str().expect("fingerprint"),
            start_ms: abogus_a["start_ms"].as_u64().expect("start_ms"),
            end_ms: abogus_a["end_ms"].as_u64().expect("end_ms"),
            random_values: [1234, 5678, 9000],
        };
        a_bogus(&request, &config_a.douyin.abogus_salt).expect("abogus signs")
    };

    // The same process now swaps the salt by editing the config file only.
    write_config(&path, salt_b, abogus_salt_b);

    // Phase B: reload from disk (no rebuild — the salts are file data).
    let config_b = SignConfig::load_from(&path).expect("config B loads");
    let websign_b = web_signature(uifid, timestamp, query, &config_b.douyin.secsdk_salt);
    let abogus_out_b = {
        let request = ABogusRequest {
            params: abogus_b["params"].as_str().expect("params"),
            body: abogus_b["body"].as_str().expect("body"),
            user_agent: abogus_b["user_agent"].as_str().expect("user_agent"),
            fingerprint: abogus_b["fingerprint"].as_str().expect("fingerprint"),
            start_ms: abogus_b["start_ms"].as_u64().expect("start_ms"),
            end_ms: abogus_b["end_ms"].as_u64().expect("end_ms"),
            random_values: [1234, 5678, 9000],
        };
        a_bogus(&request, &config_b.douyin.abogus_salt).expect("abogus signs")
    };

    assert_ne!(
        websign_a, websign_b,
        "swapping the salt must change the signature"
    );
    assert_ne!(
        abogus_out_a, abogus_out_b,
        "swapping the abogus salt must change the token"
    );
    // And both phases match the reference outputs for their respective salts.
    assert_eq!(
        websign_a, expected_a,
        "salt A output must match the reference"
    );
    assert_eq!(
        websign_b, expected_b,
        "salt B output must match the reference"
    );
    assert_eq!(
        abogus_out_a,
        abogus_a["expected"].as_str().expect("expected a"),
        "abogus salt A output must match the reference"
    );
    assert_eq!(
        abogus_out_b,
        abogus_b["expected"].as_str().expect("expected b"),
        "abogus salt B output must match the reference"
    );

    let _ = fs::remove_file(&path);
}
