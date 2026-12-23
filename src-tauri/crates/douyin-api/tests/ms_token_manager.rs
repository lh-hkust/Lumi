//! Integration suite for `MsTokenManager`'s network paths — all offline,
//! against a hand-rolled loopback mock (the repo's established mock-server
//! pattern: one request per connection, `Connection: close`).
//!
//! The mock answers two routes:
//!
//! * `GET /conf.yaml` — a synthetic conf document (the real F2 shape,
//!   placeholder `strData`) whose mssdk URL points back at this mock's own
//!   `/token` route;
//! * `POST /token` — the mssdk endpoint, answering the configured
//!   `Set-Cookie: msToken=…` (or nothing, for the missing-header case).
//!
//! Covers the reference behaviors that unit tests can't reach: real-token
//! generation through `Set-Cookie` extraction, the length gate against the
//! endpoint, the 60 s per-scope cache, the 300 s generation backoff, and the
//! fallback ladder when the conf endpoint is unreachable.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use douyin_api::sign::ms_token::{is_valid_ms_token, MsTokenManager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// A two-route loopback mock with hit counters.
struct Mock {
    hits: Arc<Hits>,
}

#[derive(Default)]
struct Hits {
    conf: AtomicU64,
    token: AtomicU64,
}

impl Mock {
    /// (conf hits, token hits) — for the cache/backoff assertions.
    fn counts(&self) -> (u64, u64) {
        (
            self.hits.conf.load(Ordering::SeqCst),
            self.hits.token.load(Ordering::SeqCst),
        )
    }
}

/// Spawns the mock on an ephemeral loopback port and returns
/// (`handle`, `http://127.0.0.1:<port>`).
async fn spawn_mock(token: Option<String>) -> (Mock, String) {
    install_ring_provider();
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral loopback port");
    let port = listener.local_addr().expect("local addr").port();
    let hits = Arc::new(Hits::default());
    let server_hits = Arc::clone(&hits);
    let token = Arc::new(token);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let hits = Arc::clone(&server_hits);
            let token = Arc::clone(&token);
            tokio::spawn(async move {
                serve_one(stream, hits, port, &token).await;
            });
        }
    });
    (Mock { hits }, format!("http://127.0.0.1:{port}"))
}

/// Serves one request per connection.
async fn serve_one(mut stream: TcpStream, hits: Arc<Hits>, port: u16, token: &Option<String>) {
    let mut buffer = vec![0u8; 32 * 1024];
    let Ok(read) = stream.read(&mut buffer).await else {
        return;
    };
    let request = String::from_utf8_lossy(&buffer[..read]).to_string();
    let request_line = request.lines().next().unwrap_or_default().to_owned();

    let (body, set_cookie) = if request_line.contains("GET /conf.yaml") {
        hits.conf.fetch_add(1, Ordering::SeqCst);
        (conf_body(port), None)
    } else if request_line.contains("POST /token") {
        hits.token.fetch_add(1, Ordering::SeqCst);
        ("{}".to_owned(), token.clone())
    } else {
        (String::new(), None)
    };

    let mut response = String::new();
    if body.is_empty() {
        response
            .push_str("HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    } else {
        let content_type = if request_line.contains("conf.yaml") {
            "text/yaml"
        } else {
            "application/json"
        };
        response.push_str(&format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nConnection: close\r\n"
        ));
        if let Some(token) = set_cookie {
            response.push_str(&format!("Set-Cookie: msToken={token}; Path=/\r\n"));
        }
        response.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
        response.push_str(&body);
    }
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// The synthetic conf document — the real F2 `conf.yaml` shape with the
/// mssdk URL pointing back at this mock's own `/token` route (placeholder
/// `strData`; no real payload anywhere).
fn conf_body(port: u16) -> String {
    format!(
        "f2:\n  douyin:\n    msToken:\n      url: \"http://127.0.0.1:{port}/token\"\n      magic: 538969122\n      version: 1\n      dataType: 8\n      ulr: 0\n      strData: \"placeholder-not-a-real-payload\"\n"
    )
}

/// Any reqwest client panics at build time until a process-default rustls
/// provider exists (rustls-no-provider) — install ring first, exactly like
/// the crate's own client sites do.
fn install_ring_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}

// ---------------------------------------------------------------------------
// Generation through the mock
// ---------------------------------------------------------------------------

#[tokio::test]
async fn real_token_flows_through_set_cookie_extraction() {
    let token = "t".repeat(164);
    let (server, base) = spawn_mock(Some(token.clone())).await;
    let manager = MsTokenManager::with_conf_url("agent", format!("{base}/conf.yaml"));

    let got = manager.ensure_ms_token(&HashMap::new()).await;
    assert_eq!(got, token, "the real token must come through");
    assert!(is_valid_ms_token(&got));
    assert_eq!(server.counts(), (1, 1), "one conf probe, one token probe");
}

#[tokio::test]
async fn generated_tokens_are_cached_per_scope_inside_the_ttl() {
    let token = "t".repeat(164);
    let (server, base) = spawn_mock(Some(token.clone())).await;
    let manager = MsTokenManager::with_conf_url("agent", format!("{base}/conf.yaml"));

    let mut cookies = HashMap::new();
    cookies.insert("s_v_web_id".to_owned(), "verify-x".to_owned());
    let first = manager.ensure_ms_token(&cookies).await;
    assert_eq!(first, token);

    // Second call inside the 60 s TTL: served from the scope cache — no
    // re-probe (the reference's `_generated_tokens` fast path).
    let second = manager.ensure_ms_token(&cookies).await;
    assert_eq!(second, token);
    assert_eq!(server.counts(), (1, 1), "no re-probe inside the TTL");

    // A different cookie scope is a different cache key — the token endpoint
    // probes anew; the conf stays cached inside its 1 h TTL (the reference's
    // class-level `_cached_conf` fast path).
    let mut other = HashMap::new();
    other.insert("s_v_web_id".to_owned(), "verify-y".to_owned());
    let third = manager.ensure_ms_token(&other).await;
    assert_eq!(third, token);
    assert_eq!(
        server.counts(),
        (1, 2),
        "token probe per scope, conf still cached"
    );
}

#[tokio::test]
async fn wrong_length_tokens_degrade_to_the_fallback() {
    // The endpoint answers a Set-Cookie whose trimmed length is neither 164
    // nor 184 — the reference's length gate must reject it and fall back.
    let bad = "too-short-token".to_owned();
    let (server, base) = spawn_mock(Some(bad)).await;
    let manager = MsTokenManager::with_conf_url("agent", format!("{base}/conf.yaml"));

    let token = manager.ensure_ms_token(&HashMap::new()).await;
    assert_eq!(token.len(), 184, "fallback shape: {token}");
    assert!(token.ends_with("=="));
    assert_eq!(server.counts(), (1, 1));
}

#[tokio::test]
async fn missing_set_cookie_degrades_to_the_fallback() {
    let (server, base) = spawn_mock(None).await;
    let manager = MsTokenManager::with_conf_url("agent", format!("{base}/conf.yaml"));

    let token = manager.ensure_ms_token(&HashMap::new()).await;
    assert_eq!(token.len(), 184, "fallback shape: {token}");
    assert!(token.ends_with("=="));
    assert_eq!(server.counts(), (1, 1));
}

// ---------------------------------------------------------------------------
// Backoff (the reference's stampede protection)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unreachable_conf_degrades_to_the_fallback() {
    // A loopback port nothing listens on: connection refused fast, still
    // offline — the "GitHub unreachable" degrade path.
    let manager = MsTokenManager::with_conf_url("agent", "http://127.0.0.1:9/conf.yaml");
    let token = manager.ensure_ms_token(&HashMap::new()).await;
    assert_eq!(token.len(), 184, "fallback shape: {token}");
    assert!(token.ends_with("=="));
}

#[tokio::test]
async fn one_generation_failure_backs_off_every_caller() {
    let (server, base) = spawn_mock(None).await;
    let manager = MsTokenManager::with_conf_url("agent", format!("{base}/conf.yaml"));

    let first = manager.ensure_ms_token(&HashMap::new()).await;
    assert_eq!(first.len(), 184);
    assert_eq!(server.counts(), (1, 1));

    // Within the 300 s backoff window every call answers the fallback
    // WITHOUT another probe — the hit counters must stay pinned.
    for _ in 0..3 {
        let again = manager.ensure_ms_token(&HashMap::new()).await;
        assert_eq!(again.len(), 184);
    }
    assert_eq!(server.counts(), (1, 1), "backoff suppresses re-probes");
}

#[tokio::test]
async fn backoff_is_per_scope_but_probe_failure_blocks_all_scopes() {
    // The reference's `_generation_retry_after` is class-level: one failed
    // generation backs off every cookie scope, not just the failing one.
    let (server, base) = spawn_mock(None).await;
    let manager = MsTokenManager::with_conf_url("agent", format!("{base}/conf.yaml"));

    let mut scope_a = HashMap::new();
    scope_a.insert("s_v_web_id".to_owned(), "verify-a".to_owned());
    let _ = manager.ensure_ms_token(&scope_a).await;
    assert_eq!(server.counts(), (1, 1));

    let mut scope_b = HashMap::new();
    scope_b.insert("s_v_web_id".to_owned(), "verify-b".to_owned());
    let _ = manager.ensure_ms_token(&scope_b).await;
    assert_eq!(server.counts(), (1, 1), "the backoff covers all scopes");
}

/// The probe budget is bounded: a dead (accepting but never answering)
/// endpoint must not hold a generation past the configured timeout. Uses an
/// artificially tiny budget so the suite stays fast.
#[tokio::test]
async fn a_hanging_endpoint_fails_within_the_probe_budget() {
    install_ring_provider();
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind dead-endpoint port");
    let port = listener.local_addr().expect("local addr").port();
    tokio::spawn(async move {
        // Accept and never answer — the hang injection.
        loop {
            if listener.accept().await.is_err() {
                break;
            }
        }
    });

    let manager = MsTokenManager::with_timeout(
        "agent",
        format!("http://127.0.0.1:{port}/conf.yaml"),
        Duration::from_millis(300),
    );
    let started = std::time::Instant::now();
    let token = manager.ensure_ms_token(&HashMap::new()).await;
    assert_eq!(token.len(), 184, "fallback shape after the budget");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the timeout must bound the probe, took {:?}",
        started.elapsed()
    );
}
