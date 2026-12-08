//! Shared support for the T 1.5 streaming-downloader integration suite:
//! a hand-rolled loopback HTTP/1.1 mock server and temp-file guards.
//!
//! # Why hand-rolled (and not a mock-server crate)
//!
//! The suite needs byte-level control the crates make awkward:
//! answering `Range` requests with exact `Content-Range` slices,
//! dropping the connection mid-body, trickling bytes below a rate
//! floor, hanging after headers, lying about totals with clean chunked
//! endings. The HTTP subset a `reqwest` client speaks to a plain
//! listener is small (one request per connection, `Connection: close`),
//! so a ~200-line mock gives every behavior the suite injects with
//! zero new dev-dependencies — fully offline and repeatable.
//!
//! # Hermeticity
//!
//! * The listener binds `127.0.0.1:0` (loopback). The repo's red line
//!   about "use localhost, not 127.0.0.1" is for *browser* tests, where
//!   a machine proxy can intercept; these Rust tests use a
//!   `no_proxy()` client for exactly that reason — proxies never see
//!   the loopback traffic.
//! * Any `reqwest` client in this tree panics at build time until a
//!   rustls crypto provider is installed (`rustls-no-provider`, see
//!   the storage::download module docs), so every helper here routes
//!   through [`test_downloader`]/[`loopback_client`], which install
//!   the process-default ring provider first — the same bootstrap
//!   `StreamingDownloader::new` and tauri-plugin-updater perform.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use lumicatch_lib::storage::file_manager::{DownloaderConfig, StreamingDownloader};

// ---------------------------------------------------------------------------
// Mock HTTP server
// ---------------------------------------------------------------------------

/// One request the mock observed, for Range/attempt assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRequest {
    /// Request method (`GET`).
    pub method: String,
    /// Request path (route key).
    pub path: String,
    /// The `Range` header value, if the request carried one.
    pub range: Option<String>,
}

/// What one route does with a request.
#[derive(Clone)]
pub enum Behavior {
    /// Serve the body, honoring `Range` (200 / 206 / 416 with
    /// `Content-Range`), exactly like a healthy PCDN node.
    Serve { body: Arc<Vec<u8>> },
    /// Honor `Range` for the headers, then abort the connection after
    /// `after` body bytes — the 断流 injection.
    DropAfter { body: Arc<Vec<u8>>, after: u64 },
    /// Send `200` headers advertising `total` bytes, then never send a
    /// body byte — the read-gap timeout injection.
    StallBody { total: u64 },
    /// Accept the connection, read the request, then never respond —
    /// the headers-timeout injection.
    StallHeaders,
    /// Serve the body (honoring `Range`) in `burst`-byte pieces every
    /// `interval` — the below-floor-rate injection.
    Trickle {
        body: Arc<Vec<u8>>,
        burst: usize,
        interval: Duration,
    },
    /// Reply with a fixed status and extra headers, empty body (416/500
    /// injections).
    Status {
        code: u16,
        headers: Vec<(String, String)>,
    },
    /// `206` + `Content-Range` advertising `advertise_total`, chunked
    /// body that ends cleanly after the (shorter) `body` — a node whose
    /// stream stops early without an error.
    TruncatedChunked {
        body: Arc<Vec<u8>>,
        advertise_total: u64,
    },
    /// Always `200` with the full body, ignoring any `Range` header —
    /// the Range-ignoring-node injection.
    IgnoreRange { body: Arc<Vec<u8>> },
    /// Honor the `Range` request but resume at a *different* offset
    /// (`start + skew`) — the confused-node injection behind
    /// `RangeMismatch`. Without a `Range` header it serves a plain 200
    /// (the skew only applies to resume attempts).
    RangeAtOffset { body: Arc<Vec<u8>>, skew: u64 },
    /// Answer `206` without any `Content-Range` header — the
    /// bare-206 injection behind `RangeMismatch` (served: none).
    Bare206 { body: Arc<Vec<u8>> },
    /// `206` + `Content-Range` advertising `advertise_total`, chunked
    /// body that sends MORE than advertised — the overrunning-node
    /// injection behind `Overflow` (its bytes get rolled back).
    OverrunChunked {
        body: Arc<Vec<u8>>,
        advertise_total: u64,
    },
}

/// One route: a path and its behavior.
pub struct MockRoute {
    /// Exact request path this route answers.
    pub path: &'static str,
    /// What to do with a matching request.
    pub behavior: Behavior,
}

/// A running loopback mock server. Dropping it aborts every task.
pub struct MockHttpServer {
    /// Listener address (`http://<addr>`).
    addr: std::net::SocketAddr,
    /// Observed requests, in arrival order.
    requests: Arc<StdMutex<Vec<RecordedRequest>>>,
    /// Accept + per-connection tasks, aborted on drop.
    tasks: Arc<StdMutex<Vec<JoinHandle<()>>>>,
}

impl MockHttpServer {
    /// Starts a server answering the given routes.
    pub async fn start(routes: Vec<MockRoute>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("listener address");
        let routes = Arc::new(routes);
        let requests = Arc::new(StdMutex::new(Vec::new()));
        let tasks = Arc::new(StdMutex::new(Vec::new()));

        let accept = tokio::spawn({
            let routes = Arc::clone(&routes);
            let requests = Arc::clone(&requests);
            let tasks = Arc::clone(&tasks);
            async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let conn = tokio::spawn(handle_conn(
                        stream,
                        Arc::clone(&routes),
                        Arc::clone(&requests),
                    ));
                    tasks.lock().expect("task list").push(conn);
                }
            }
        });
        tasks.lock().expect("task list").push(accept);

        Self {
            addr,
            requests,
            tasks,
        }
    }

    /// The URL of one route's path on this server.
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    /// All observed requests for a path, in arrival order.
    pub fn requests_for(&self, path: &str) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .expect("request log")
            .iter()
            .filter(|request| request.path == path)
            .cloned()
            .collect()
    }
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        for task in self.tasks.lock().expect("task list").drain(..) {
            task.abort();
        }
    }
}

/// Reads one HTTP request off the socket: (method, path, headers).
async fn read_request(
    stream: &mut TcpStream,
) -> std::io::Result<(String, String, Vec<(String, String)>)> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") || buffer.len() > 16 * 1024 {
            break;
        }
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let text = String::from_utf8_lossy(&buffer);
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    Ok((method, path, headers))
}

/// Serves one connection: record the request, dispatch to the route's
/// behavior.
async fn handle_conn(
    mut stream: TcpStream,
    routes: Arc<Vec<MockRoute>>,
    requests: Arc<StdMutex<Vec<RecordedRequest>>>,
) {
    let (method, path, headers) = match read_request(&mut stream).await {
        Ok(parsed) => parsed,
        Err(_) => return,
    };
    let range = headers
        .iter()
        .find(|(name, _)| name == "range")
        .map(|(_, value)| value.clone());
    requests.lock().expect("request log").push(RecordedRequest {
        method,
        path: path.clone(),
        range: range.clone(),
    });
    let Some(route) = routes.iter().find(|route| route.path == path) else {
        return;
    };
    serve(&mut stream, &route.behavior, range.as_deref()).await;
}

/// The `Range: bytes=N-` start offset, if the request had one.
fn range_start(range: Option<&str>) -> Option<u64> {
    let value = range?;
    let rest = value.trim().strip_prefix("bytes=")?;
    let start = rest.split_once('-')?.0;
    start.trim().parse().ok()
}

/// Writes a response head with always-safe headers (`Connection:
/// close` so `reqwest` never reuses the socket).
async fn write_head(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    extra: &[(&str, String)],
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {code} {reason}\r\n");
    for (name, value) in extra {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("connection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).await
}

/// The Range-honoring verdict for a body and request: (status, headers,
/// byte range to serve).
fn range_slice(
    body_len: u64,
    range: Option<&str>,
) -> (u16, Vec<(String, String)>, std::ops::Range<u64>) {
    let mut headers = vec![(
        "content-type".to_owned(),
        "application/octet-stream".to_owned(),
    )];
    match range_start(range) {
        None => {
            headers.push(("content-length".to_owned(), body_len.to_string()));
            (200, headers, 0..body_len)
        }
        Some(start) if start < body_len => {
            headers.push((
                "content-range".to_owned(),
                format!("bytes {start}-{}/{body_len}", body_len - 1),
            ));
            headers.push(("content-length".to_owned(), (body_len - start).to_string()));
            (206, headers, start..body_len)
        }
        Some(_) => {
            headers.push(("content-range".to_owned(), format!("bytes */{body_len}")));
            headers.push(("content-length".to_owned(), "0".to_owned()));
            (416, headers, 0..0)
        }
    }
}

async fn serve(stream: &mut TcpStream, behavior: &Behavior, range: Option<&str>) {
    // A real server shrugs when a client vanishes mid-download (the
    // downloader abandons candidates all the time) — write errors just
    // end the connection, they never panic the mock.
    macro_rules! try_write {
        ($stream:expr, $bytes:expr) => {
            match $stream.write_all($bytes).await {
                Ok(()) => {}
                Err(_) => return,
            }
        };
    }
    match behavior {
        Behavior::Serve { body } => {
            let (code, headers, slice) = range_slice(body.len() as u64, range);
            if write_head(stream, code, reason_for(code), &derived_headers(&headers))
                .await
                .is_err()
            {
                return;
            }
            try_write!(stream, &body[slice.start as usize..slice.end as usize]);
            let _ = stream.shutdown().await;
        }
        Behavior::DropAfter { body, after } => {
            let (code, headers, slice) = range_slice(body.len() as u64, range);
            if write_head(stream, code, reason_for(code), &derived_headers(&headers))
                .await
                .is_err()
            {
                return;
            }
            // Exactly `after` body bytes, then the connection dies —
            // the client sees an incomplete message against the
            // advertised Content-Length.
            let cut = slice.start + (*after).min(slice.end - slice.start);
            try_write!(stream, &body[slice.start as usize..cut as usize]);
            // Graceful close (FIN) still reads as a truncated body on
            // the client side because Content-Length promised more.
            let _ = stream.shutdown().await;
        }
        Behavior::StallBody { total } => {
            let headers = vec![
                (
                    "content-type".to_owned(),
                    "application/octet-stream".to_owned(),
                ),
                ("content-length".to_owned(), total.to_string()),
            ];
            if write_head(stream, 200, "OK", &derived_headers(&headers))
                .await
                .is_err()
            {
                return;
            }
            // Hold the connection open with the body never arriving.
            std::future::pending::<()>().await;
        }
        Behavior::StallHeaders => {
            // Read the request (already done), then never answer.
            std::future::pending::<()>().await;
        }
        Behavior::Trickle {
            body,
            burst,
            interval,
        } => {
            let (code, headers, slice) = range_slice(body.len() as u64, range);
            if write_head(stream, code, reason_for(code), &derived_headers(&headers))
                .await
                .is_err()
            {
                return;
            }
            let mut offset = slice.start as usize;
            let end = slice.end as usize;
            while offset < end {
                let next = (offset + burst).min(end);
                try_write!(stream, &body[offset..next]);
                let _ = stream.flush().await;
                tokio::time::sleep(*interval).await;
                offset = next;
            }
            let _ = stream.shutdown().await;
        }
        Behavior::Status { code, headers } => {
            let mut all: Vec<(String, String)> = headers.clone();
            all.push(("content-length".to_owned(), "0".to_owned()));
            if write_head(stream, *code, reason_for(*code), &derived_headers(&all))
                .await
                .is_err()
            {
                return;
            }
            let _ = stream.shutdown().await;
        }
        Behavior::TruncatedChunked {
            body,
            advertise_total,
        } => {
            let headers = vec![
                (
                    "content-range".to_owned(),
                    format!("bytes 0-{}/{advertise_total}", advertise_total - 1),
                ),
                ("transfer-encoding".to_owned(), "chunked".to_owned()),
            ];
            if write_head(stream, 206, "Partial Content", &derived_headers(&headers))
                .await
                .is_err()
            {
                return;
            }
            // One chunk with the short body, then a clean chunked end —
            // a stream that stops early without an error.
            try_write!(stream, format!("{:x}\r\n", body.len()).as_bytes());
            try_write!(stream, body);
            try_write!(stream, b"\r\n0\r\n\r\n");
            let _ = stream.shutdown().await;
        }
        Behavior::IgnoreRange { body } => {
            let headers = vec![
                (
                    "content-type".to_owned(),
                    "application/octet-stream".to_owned(),
                ),
                ("content-length".to_owned(), body.len().to_string()),
            ];
            if write_head(stream, 200, "OK", &derived_headers(&headers))
                .await
                .is_err()
            {
                return;
            }
            try_write!(stream, body);
            let _ = stream.shutdown().await;
        }
        Behavior::RangeAtOffset { body, skew } => {
            // Resume requests get a 206 whose Content-Range starts
            // `skew` bytes past what was requested — a node that
            // answers the Range but from the wrong offset.
            match range_start(range) {
                Some(start) if start > 0 && start + skew < body.len() as u64 => {
                    let served = start + skew;
                    let headers = vec![
                        (
                            "content-range".to_owned(),
                            format!("bytes {}-{}/{}", served, body.len() as u64 - 1, body.len()),
                        ),
                        (
                            "content-length".to_owned(),
                            (body.len() as u64 - served).to_string(),
                        ),
                    ];
                    if write_head(stream, 206, "Partial Content", &derived_headers(&headers))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    try_write!(stream, &body[served as usize..]);
                }
                // Fresh requests (or a skew past the end): a plain 200
                // with the whole body.
                _ => {
                    let headers = vec![
                        (
                            "content-type".to_owned(),
                            "application/octet-stream".to_owned(),
                        ),
                        ("content-length".to_owned(), body.len().to_string()),
                    ];
                    if write_head(stream, 200, "OK", &derived_headers(&headers))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    try_write!(stream, body);
                }
            }
            let _ = stream.shutdown().await;
        }
        Behavior::Bare206 { body } => {
            // 206 without a Content-Range — the downloader must reject
            // it instead of trusting an unknown resume offset.
            let headers = vec![
                (
                    "content-type".to_owned(),
                    "application/octet-stream".to_owned(),
                ),
                ("content-length".to_owned(), body.len().to_string()),
            ];
            if write_head(stream, 206, "Partial Content", &derived_headers(&headers))
                .await
                .is_err()
            {
                return;
            }
            try_write!(stream, body);
            let _ = stream.shutdown().await;
        }
        Behavior::OverrunChunked {
            body,
            advertise_total,
        } => {
            let headers = vec![
                (
                    "content-range".to_owned(),
                    format!("bytes 0-{}/{advertise_total}", advertise_total - 1),
                ),
                ("transfer-encoding".to_owned(), "chunked".to_owned()),
            ];
            if write_head(stream, 206, "Partial Content", &derived_headers(&headers))
                .await
                .is_err()
            {
                return;
            }
            // One chunk that runs past the advertised total — the
            // downloader must roll this candidate's bytes back.
            try_write!(stream, format!("{:x}\r\n", body.len()).as_bytes());
            try_write!(stream, body);
            try_write!(stream, b"\r\n0\r\n\r\n");
            let _ = stream.shutdown().await;
        }
    }
}

/// Flattens `Vec<(String, String)>` into the `write_head` slice shape.
fn derived_headers(headers: &[(String, String)]) -> Vec<(&str, String)> {
    headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.clone()))
        .collect()
}

/// Reason phrases for the codes the mock emits.
fn reason_for(code: u16) -> &'static str {
    match code {
        200 => "OK",
        206 => "Partial Content",
        416 => "Range Not Satisfiable",
        _ => "Status",
    }
}

// ---------------------------------------------------------------------------
// Downloader / client construction for tests
// ---------------------------------------------------------------------------

/// The process-default rustls provider, so `reqwest` clients can be
/// built (see the module docs). Same bootstrap as
/// `StreamingDownloader::new`.
fn ensure_tls_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // rustls 0.23.48 deprecates the ring constructor only for missing
        // post-quantum support; ring stays the deliberate choice over the
        // cmake-pulling aws-lc-rs provider (rationale at the Cargo.toml pin).
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}

/// A loopback-only reqwest client: `no_proxy()` so a machine proxy can
/// never reroute 127.0.0.1 traffic (the suite's hermeticity rule).
pub fn loopback_client() -> reqwest::Client {
    ensure_tls_provider();
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("loopback client builds")
}

/// A downloader over the loopback client with test-tight budgets.
///
/// `connect`/`read_gap` are milliseconds here (300/300 by default),
/// the floor window shrinks to 1s (so below-floor trips in ~1s instead
/// of 10s), and everything else stays production-shaped: the spec's
/// 20KB/s floor and the 256KB chunk.
pub fn test_downloader(
    connect_ms: u64,
    read_gap_ms: u64,
    config: impl FnOnce(&mut DownloaderConfig),
) -> StreamingDownloader {
    let mut full = DownloaderConfig {
        connect_timeout: Duration::from_millis(connect_ms),
        read_gap_timeout: Duration::from_millis(read_gap_ms),
        throughput_floor: 20 * 1024,
        floor_window: Duration::from_secs(1),
        chunk_size: 256 * 1024,
        progress_min_interval: Duration::from_millis(100),
    };
    config(&mut full);
    StreamingDownloader::with_client(loopback_client(), full)
}

/// Starts a mock server plus a fresh download target and returns both.
pub async fn fixture(routes: Vec<MockRoute>, label: &str) -> (MockHttpServer, TempTarget) {
    let server = MockHttpServer::start(routes).await;
    (server, temp_target(label))
}

// ---------------------------------------------------------------------------
// Temp targets
// ---------------------------------------------------------------------------

static TARGET_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A unique temp file path plus cleanup guard — .part included.
pub struct TempTarget {
    /// The download destination.
    pub path: std::path::PathBuf,
}

impl TempTarget {
    /// The `.part` sidecar path (`<target>.part`).
    pub fn part(&self) -> std::path::PathBuf {
        let mut os = self.path.as_os_str().to_os_string();
        os.push(".part");
        std::path::PathBuf::from(os)
    }

    /// Reads the target file's bytes (fails if absent).
    pub fn read(&self) -> Vec<u8> {
        std::fs::read(&self.path).expect("target file readable")
    }
}

impl Drop for TempTarget {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.part());
    }
}

/// Allocates a unique temp target path (and cleans it up on drop).
pub fn temp_target(label: &str) -> TempTarget {
    let unique = TARGET_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "lumicatch-t15-{}-{}-{}.bin",
        label,
        std::process::id(),
        unique
    ));
    let _ = std::fs::remove_file(&path);
    TempTarget { path }
}

// ---------------------------------------------------------------------------
// Bodies and progress
// ---------------------------------------------------------------------------

/// A deterministic pseudo-random body of `len` bytes — byte-exact
/// assertions need content that cannot accidentally match.
pub fn body(len: usize) -> Vec<u8> {
    let mut body = Vec::with_capacity(len);
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    for _ in 0..len {
        // xorshift64* — deterministic, no deps, well-spread bytes.
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        body.push((state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8);
    }
    body
}
