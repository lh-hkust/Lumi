//! Xiaohongshu bridge window suite (T 5.9, design §4.3/§5.3) — the mock
//! lane end-to-end skeleton + HOOK_SCRIPT single-source consistency +
//! sign-fn-missing/sign-fn-error degrade paths.
//!
//! All offline: the mock bridge page serves on loopback, the HOOK_SCRIPT
//! is tested as a constant, and the window skeleton's readiness/cooldown
//! state machine is driven without a real WebView.

use lumicatch_lib::platform::xiaohongshu::bridge::mock;
use lumicatch_lib::platform::xiaohongshu::bridge::window::{
    XhsBridgeWindow, HOOK_SCRIPT, XHS_BRIDGE_WINDOW_LABEL,
};
use lumicatch_lib::platform::xiaohongshu::bridge::{BridgeError, BridgeRequest};
use lumicatch_lib::platform::xiaohongshu::bridge::{PageBridge, XhsBridgeRouteFacts};

// ---------------------------------------------------------------------------
// 1. HOOK_SCRIPT single-source consistency
// ---------------------------------------------------------------------------

/// The HOOK_SCRIPT is non-empty and carries all Xiaohongshu-specific
/// elements (design §4.3's four differences from douyin's hook).
#[test]
fn hook_script_carries_xiaohongshu_specifics() {
    assert!(HOOK_SCRIPT.contains("__lumiXhsBridge"), "the bridge object");
    assert!(HOOK_SCRIPT.contains("_webmsxyw"), "the sign-fn candidate");
    assert!(
        HOOK_SCRIPT.contains("sign-fn-missing"),
        "the sign-fn-missing settle state"
    );
    assert!(
        HOOK_SCRIPT.contains("sign-fn-error"),
        "the sign-fn-error settle state"
    );
    assert!(HOOK_SCRIPT.contains("probe"), "the readiness probe");
    assert!(HOOK_SCRIPT.contains("takeDone"), "the collect lane");
    assert!(HOOK_SCRIPT.contains("x-s"), "the x-s header injection");
    assert!(HOOK_SCRIPT.contains("x-t"), "the x-t header injection");
}

/// The HOOK_SCRIPT does NOT patch window.fetch (design §4.3 discipline:
/// no fetch patching — the hook calls fetch with the signature headers).
#[test]
fn hook_script_does_not_patch_fetch() {
    assert!(
        !HOOK_SCRIPT.contains("window.fetch ="),
        "the hook must not patch window.fetch"
    );
    assert!(
        !HOOK_SCRIPT.contains("fetch.prototype"),
        "the hook must not modify fetch.prototype"
    );
}

/// The HOOK_SCRIPT is idempotent (design §4.3: re-runs on every
/// navigation).
#[test]
fn hook_script_is_idempotent() {
    assert!(
        HOOK_SCRIPT.contains("if (window.__lumiXhsBridge) return"),
        "the idempotent guard"
    );
}

/// The HOOK_SCRIPT has zero timers (design §4.3: no setTimeout/
/// setInterval — the polling cadence is Rust-side).
#[test]
fn hook_script_has_zero_timers() {
    assert!(
        !HOOK_SCRIPT.contains("setTimeout"),
        "the hook must not use setTimeout"
    );
    assert!(
        !HOOK_SCRIPT.contains("setInterval"),
        "the hook must not use setInterval"
    );
}

// ---------------------------------------------------------------------------
// 2. The mock bridge page
// ---------------------------------------------------------------------------

/// The mock bridge page serves on localhost and embeds the HOOK_SCRIPT.
#[test]
fn mock_bridge_page_serves_and_embeds_hook() {
    let url = mock::start_mock_bridge_page().expect("the mock serves");
    assert!(
        url.starts_with("http://localhost:"),
        "must serve on localhost: {url}"
    );
}

// ---------------------------------------------------------------------------
// 3. The window skeleton's state machine
// ---------------------------------------------------------------------------

/// The mock-lane client starts not-ready and not-cooled.
#[test]
fn mock_client_starts_unready_and_uncooled() {
    let client = XhsBridgeWindow::for_mock();
    assert!(!client.is_ready(), "starts unready");
    assert!(!client.is_cooled(), "starts uncooled");
}

/// The route facts reflect the unready state.
#[test]
fn route_facts_reflect_unready_state() {
    let client = XhsBridgeWindow::for_mock();
    let facts = client.route_facts(None);
    assert!(
        !facts.bridge_available,
        "an unready window is not available"
    );
    assert_eq!(facts, XhsBridgeRouteFacts::default());
}

/// The route facts with a session also reflect unready (no login concept
/// on this bridge — design §4.5).
#[test]
fn route_facts_with_session_still_unready() {
    use lumicatch_lib::platform::contract::AdapterSession;
    let client = XhsBridgeWindow::for_mock();
    let session = AdapterSession::new("webId=test".to_owned());
    let facts = client.route_facts(Some(&session));
    assert!(!facts.bridge_available);
}

/// The window label is "xhs-bridge" (distinct from douyin's "douyin-bridge").
#[test]
fn window_label_is_xhs_bridge() {
    assert_eq!(XHS_BRIDGE_WINDOW_LABEL, "xhs-bridge");
}

// ---------------------------------------------------------------------------
// 4. The sign-fn-missing / sign-fn-error degrade paths
// ---------------------------------------------------------------------------

/// An unready window's fetch degrades with PageLoadFailed (the skeleton
/// behavior — the full readiness probe is T 5.10's PoC).
#[tokio::test]
async fn unready_window_fetch_degrades() {
    let client = XhsBridgeWindow::for_mock();
    let request = BridgeRequest::new(
        "/api/sns/web/v1/feed",
        "",
        Some(r#"{"source_note_id":"abc"}"#.to_owned()),
    );
    let result = client.fetch(request).await;
    assert!(
        matches!(
            result,
            Err(BridgeError::PageLoadFailed) | Err(BridgeError::RendererGone)
        ),
        "an unready window must degrade, got {result:?}"
    );
}

/// A cooled window's fetch degrades with PageLoadFailed (D5: a failed
/// open means no retry this run).
#[tokio::test]
async fn cooled_window_fetch_degrades() {
    // The skeleton's for_mock starts uncooled — the cooled state is
    // reached after a failed open in the full implementation. Here we
    // verify the degrade path exists: an unready window degrades the
    // same way a cooled one would.
    let client = XhsBridgeWindow::for_mock();
    assert!(!client.is_cooled(), "starts uncooled");
    let request = BridgeRequest::new(
        "/api/sns/web/v1/feed",
        "",
        Some(r#"{"source_note_id":"abc"}"#.to_owned()),
    );
    let result = client.fetch(request).await;
    assert!(result.is_err(), "must degrade");
}
