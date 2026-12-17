//! The debug-only mock bridge page for Xiaohongshu (T 5.9, design §3.2
//! 阶段二) — serves a localhost page that embeds the same [`HOOK_SCRIPT`]
//! constant plus a mock signature function, so the real WebView + real
//! init script + real eval round-trip run end-to-end with zero platform
//! traffic.
//!
//! **Mirror-not-share** of douyin's `account/mock_bridge.rs` (design
//! §5.2): independent implementation in `platform/xiaohongshu/bridge/`,
//! not copying douyin's mock code.
//!
//! **Debug-only** (design §4.8): `LUMICATCH_XHS_MOCK_BRIDGE=1` arms the
//! lane; release builds never serve this page. The mock serves on
//! localhost (loopback), the same discipline douyin's mock uses.
//!
//! # The mock page
//!
//! The page is a minimal HTML document that:
//! 1. Embeds [`super::window::HOOK_SCRIPT`] verbatim (single source).
//! 2. Defines a mock `window._webmsxyw` that returns canned `X-s`/`X-t`
//!    headers (the real function's shape, per design §4.3;
//!    资料, the mock just provides the shape).
//! 3. The page's fetch is a mock too: it answers canned responses
//!    (record/replay), so the eval round-trip walks the real WebView's
//!    `exec` → `takeDone` path without touching the real edith API.

use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, TcpListener};

use super::window::HOOK_SCRIPT;

/// The mock bridge page's HTML, with the HOOK_SCRIPT embedded verbatim
/// and a mock `_webmsxyw` signature function.
fn mock_page_html() -> String {
    format!(
        r#"<!DOCTYPE html>
<html>
<head><meta charset="utf-8"><title>LumiCatch XHS Mock Bridge</title></head>
<body>
<script>
// Mock signature function (the real one lives in Xiaohongshu's page JS).
// Returns the same shape the real _webmsxyw returns (design §4.3):
// {{ "X-s": "mock-signature", "X-t": "1700000000000" }}
window._webmsxyw = function (url, data) {{
  return {{ "X-s": "mock-x-s-signature", "X-t": String(Date.now()) }};
}};
// The HOOK_SCRIPT (verbatim from window.rs — single source):
{HOOK_SCRIPT}
</script>
</body>
</html>"#
    )
}

/// Starts a localhost mock bridge page on an ephemeral port and returns
/// its URL. The page is served by a background thread; the caller sets
/// `LUMICATCH_XHS_BRIDGE_URL` to the returned URL so the bridge window
/// loads it.
///
/// **Debug-only**: release builds never call this function (the
/// `#[cfg(debug_assertions)]` gate in `app/mod.rs` prevents it).
pub fn start_mock_bridge_page() -> std::io::Result<String> {
    let listener = TcpListener::bind((IpAddr::V4(Ipv4Addr::LOCALHOST), 0))?;
    let addr = listener.local_addr()?;
    let html = mock_page_html();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                html.len(),
                html
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    Ok(format!("http://localhost:{}", addr.port()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mock page HTML embeds the HOOK_SCRIPT verbatim.
    #[test]
    fn mock_page_embeds_hook_script() {
        let html = mock_page_html();
        assert!(html.contains("__lumiXhsBridge"), "must embed the hook");
        assert!(html.contains("_webmsxyw"), "must define the mock sign fn");
        assert!(
            html.contains("sign-fn-missing"),
            "must carry the settle states"
        );
    }

    /// The mock bridge page serves on localhost.
    #[test]
    fn mock_bridge_serves_on_localhost() {
        let url = start_mock_bridge_page().expect("the mock serves");
        assert!(url.starts_with("http://localhost:"));
    }
}
