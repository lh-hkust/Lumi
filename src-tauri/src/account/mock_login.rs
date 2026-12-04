//! The mock login page (T 1.9 / FR-AC-01-A1): a loopback HTTP page that
//! writes the douyin key cookies the moment it loads — the stand-in for
//! the platform login the acceptance scenarios drive.
//!
//! Two consumers:
//!
//! * the **automated suite** (`tests/account_login.rs`): serves the page
//!   on an ephemeral loopback port, fetches it over raw HTTP, and feeds
//!   the `Set-Cookie` pairs it observes into the login detector — the
//!   "mock 登录页写入关键 Cookie → 轮询检测" chain minus the GUI;
//! * the **dev run** (`tauri dev` with `LUMICATCH_MOCK_LOGIN=1`, debug
//!   builds only — the wiring in `app/mod.rs`): the app serves this page
//!   and points the login WebView at it, so the *real* window walks
//!   检测 → 加密 → 入库 → 关窗 end to end with no platform traffic.
//!
//! The cookies are `HttpOnly` + `Secure`-shaped fake values over plain
//! HTTP (a cookie jar accepts the attributes as spelled; only the login
//! detector's name/value pairs matter here). Values are obviously fake
//! (`mock-…`) so a leaked value is identifiable as test data on sight.
//!
//! Hand-rolled HTTP on `tokio::net` (the tests/common convention): the
//! subset a GET speaks to a plain listener is one request per
//! connection, so ~70 lines give the full behavior with zero new
//! dependencies.

use std::net::SocketAddr;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// The mock page's fake session values: [`COOKIE_WHITELIST`] names with
/// identifiable `mock-…` values — exactly what the page's `Set-Cookie`
/// headers deliver (the reference login state carries these key names
/// after a real login).
pub fn mock_cookie_pairs() -> Vec<(String, String)> {
    crate::account::cookies::COOKIE_WHITELIST
        .iter()
        .map(|name| (name.to_string(), format!("mock-{name}-value")))
        .collect()
}

/// The mock page's HTML body: a login-form stand-in. The cookies arrive
/// via the response's `Set-Cookie` headers (below), so the page itself
/// only needs to look like a login page.
fn page_body() -> String {
    "<!doctype html>\
     <html><head><meta charset=\"utf-8\"><title>Mock Login</title></head>\
     <body style=\"font-family: system-ui; padding: 2rem\">\
     <h1>Mock login page</h1>\
     <p>Key cookies have been written by this response.</p>\
     </body></html>"
        .to_owned()
}

/// Builds the raw HTTP/1.1 response the server answers with: the HTML
/// body plus one `Set-Cookie` header per key cookie (each `HttpOnly`,
/// matching how the real platform delivers them — invisible to
/// `document.cookie`, visible to the WebView cookie store).
fn http_response() -> Vec<u8> {
    let body = page_body();
    let mut head = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n");
    for (name, value) in mock_cookie_pairs() {
        head.push_str(&format!("Set-Cookie: {name}={value}; Path=/; HttpOnly\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    let mut response = head.into_bytes();
    response.extend_from_slice(body.as_bytes());
    response
}

/// Serves the mock login page on `listener`, one connection per call.
async fn serve_connection(mut stream: TcpStream) {
    // Read the request head (the body is never interesting; a GET has
    // none and the connection closes after the response anyway).
    let mut buf = [0u8; 2048];
    match stream.read(&mut buf).await {
        Ok(read) if read > 0 => {}
        _ => return,
    }
    let _ = stream.write_all(&http_response()).await;
    let _ = stream.shutdown().await;
}

/// Runs the mock login page server until the process ends: binds
/// `listener`, accepts connections forever. Returns the bound address
/// (the URL the login WebView points at: `http://<addr>/`).
pub async fn serve(listener: TcpListener) -> SocketAddr {
    let addr = listener
        .local_addr()
        .expect("the listener is bound, so its address is known");
    tokio::spawn(async move {
        loop {
            let (stream, _) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(_) => continue,
            };
            tokio::spawn(serve_connection(stream));
        }
    });
    addr
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page writes every whitelisted key cookie — the login
    /// detector's marker pair included.
    #[test]
    fn mock_pairs_cover_the_whitelist() {
        let pairs = mock_cookie_pairs();
        assert_eq!(pairs.len(), crate::account::cookies::COOKIE_WHITELIST.len());
        let cookies = crate::account::cookies::KeyCookies::from_pairs(pairs);
        assert!(cookies.is_logged_in(), "the page alone marks a login");
        assert!(cookies.names().any(|name| name == "sessionid"));
    }

    /// The HTTP response carries one `Set-Cookie` header per key cookie.
    #[test]
    fn response_sets_every_key_cookie() {
        let raw = String::from_utf8(http_response()).expect("the response is ASCII/UTF-8");
        for name in crate::account::cookies::COOKIE_WHITELIST {
            assert!(
                raw.contains(&format!("Set-Cookie: {name}=mock-{name}-value;")),
                "the page must set {name}"
            );
        }
        assert!(raw.contains("HttpOnly"));
    }
}
