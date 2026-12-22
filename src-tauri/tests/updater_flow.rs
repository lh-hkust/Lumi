//! T 4.5 / FR-SH-06 integration suite — the update flow over a loopback
//! mock update service.
//!
//! Two mock layers, one contract:
//!
//! * `MockUpdateServer` — a hand-rolled loopback HTTP server in this
//!   file (the `tests/common` pattern: byte-level control, zero new
//!   dev-dependencies) serving the tauri-plugin-updater 2.x manifest
//!   contract read from the registry source: the static `platforms`
//!   map with `windows-x86_64-nsis` entries, and minisign-2-style
//!   signatures (the wire format `minisign-verify` 0.2.5 decodes: a
//!   42-byte public-key body, a 74-byte signature body, the trusted
//!   comment, the global signature).
//! * The dev lane (`LUMICATCH_DEV_UPDATE_ENDPOINT` +
//!   `LUMICATCH_DEV_UPDATE_PUBKEY`, the `LUMICATCH_PROBE_URL`
//!   precedent) — the same runtime lane the Node mock server
//!   (`scripts/mock-update-server.mjs`) serves for the manual dev runs;
//!   every automated test below drives this lane.
//!
//! Every test is offline and repeatable: loopback listener, the lane's
//! `no_proxy` configuration, deterministic keys, `tauri::test`'s mock
//! runtime carrying the production plugin wiring.

// T 6.3 (FR-MD-03-A4): the update lane is a desktop-only surface
// (T 6.2's cfg(desktop) gates — the plugin and both ui/app modules);
// the suite compiles only where the lane does. The mobile cross-target
// evidence is the lib check (zero warnings) plus the host run of this
// suite.

#![cfg(desktop)]

use std::io::{BufRead, BufReader, Write};

use ring::signature::KeyPair as _;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex as StdMutex};
use std::thread::JoinHandle;

use lumicatch_lib::app::activation::ActivationScope;
use lumicatch_lib::app::update::{
    self, channel_for, endpoint_for, is_loopback, UpdateChannel, UpdateLane,
};
use lumicatch_lib::core::acquisition::WorkStatus;
use lumicatch_lib::ui::update::{
    check_for_updates, count_active_statuses, install_update, UpdateCheckDto,
};

// ---------------------------------------------------------------------------
// The minisign signer (the wire format the plugin verifies)
// ---------------------------------------------------------------------------

/// Signs with ring's Ed25519 — the same primitive the activation code
/// uses (`app::activation::issuing`), so the suite adds no dependency.
struct Minisign {
    key_pair: ring::signature::Ed25519KeyPair,
    key_id: [u8; 8],
}

impl Minisign {
    /// A deterministic key from a 32-byte seed; the key id is a hash
    /// over the raw public key (minisign uses blake2b-512, unavailable
    /// in this ring pin — any deterministic derivation works for the
    /// mock because both the key line and the signature line derive
    /// it the same way, and the verifier only compares the two).
    fn from_seed(seed: [u8; 32]) -> Self {
        let key_pair =
            ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).expect("valid seed");
        let raw_public = key_pair.public_key().as_ref();
        let output = ring::digest::digest(&ring::digest::SHA512, raw_public);
        let mut key_id = [0u8; 8];
        key_id.copy_from_slice(&output.as_ref()[..8]);
        Self { key_pair, key_id }
    }

    /// The lane's `pubkey` config value: base64 of the two-line `.pub`
    /// file text. The plugin's `verify_signature` runs `base64_to_string`
    /// on the pubkey first — the field is the *file* base64-encoded once,
    /// so that decode yields the two-line `.pub` file text that
    /// `minisign_verify::PublicKey::decode` parses.
    fn pubkey_b64(&self) -> String {
        let raw_public = self.key_pair.public_key().as_ref();
        let mut body = Vec::with_capacity(42);
        body.extend_from_slice(&[0x45, 0x64]);
        body.extend_from_slice(&self.key_id);
        body.extend_from_slice(raw_public);
        let pub_file = format!(
            "untrusted comment: minisign public key {}
{}",
            hex(&self.key_id),
            base64(&body)
        );
        base64(pub_file.as_bytes())
    }

    /// The manifest's four-line signature block over `data`, with the
    /// trusted comment carrying the version (the Tauri CLI's
    /// `timestamp:…\tfile:…\tversion:…` format the plugin's
    /// `verify_signed_version` parses).
    fn signature_block(&self, data: &[u8], version: &str) -> String {
        let signature = self.key_pair.sign(data);
        let trusted_comment = format!("timestamp:0\tfile:pkg\tversion:{version}");
        // The global signature covers the signature ‖ trusted-comment
        // payload (the text after "trusted comment: ").
        let mut global_input = Vec::with_capacity(64 + trusted_comment.len());
        global_input.extend_from_slice(signature.as_ref());
        global_input.extend_from_slice(trusted_comment.as_bytes());
        let global = self.key_pair.sign(&global_input);

        let mut sig_body = Vec::with_capacity(74);
        sig_body.extend_from_slice(&[0x45, 0x64]);
        sig_body.extend_from_slice(&self.key_id);
        sig_body.extend_from_slice(signature.as_ref());
        format!(
            "untrusted comment: mock updater signature\n{}\ntrusted comment: {}\n{}",
            base64(&sig_body),
            trusted_comment,
            base64(global.as_ref())
        )
    }
}

/// Standard base64 — the format the plugin's `base64_to_string` decodes.
fn base64(data: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// Lowercase hex (the key id in the `.pub` comment line).
fn hex(data: &[u8]) -> String {
    data.iter().map(|byte| format!("{byte:02x}")).collect()
}

// ---------------------------------------------------------------------------
// The mock update server
// ---------------------------------------------------------------------------

/// What one channel serves.
#[derive(Clone)]
struct ChannelRelease {
    version: String,
    notes: String,
}

/// The switchable answers one test wants.
#[derive(Clone, Default)]
enum ManifestMode {
    /// The well-signed manifest.
    #[default]
    Ok,
    /// The manifest's signature is made over *other* bytes — a
    /// well-formed minisign block that does not verify against the
    /// package (the refusal case: 校验失败报错不降级).
    BadSignature,
    /// The manifest is malformed JSON (敌对: 清单坏字段).
    Broken,
    /// HTTP 204 — the up-to-date answer.
    Empty,
}

/// The server's answers, guarded by the mutex the handler reads.
struct ServerState {
    beta: ChannelRelease,
    stable: ChannelRelease,
    beta_key: Minisign,
    stable_key: Minisign,
    package: Vec<u8>,
    beta_mode: ManifestMode,
    /// The beta channel's URL path prefix (`/beta/`), distinct from the
    /// stable channel's — 双通道.
    addr: SocketAddr,
}

impl ServerState {
    fn new(addr: SocketAddr) -> Self {
        Self {
            // 内测先于稳定: the beta channel serves 0.6.0 while the
            // stable one still serves 0.5.0 — the same version lands
            // on the beta channel first.
            beta: ChannelRelease {
                version: "0.6.0".to_owned(),
                notes: "T 4.5 mock beta release".to_owned(),
            },
            stable: ChannelRelease {
                version: "0.5.0".to_owned(),
                notes: "T 4.5 mock stable release".to_owned(),
            },
            beta_key: Minisign::from_seed([0x5a; 32]),
            stable_key: Minisign::from_seed([0x6b; 32]),
            package: b"LumiCatch mock update package - T 4.5 integration lane\n"
                .iter()
                .copied()
                .chain([0x2a; 2048])
                .collect(),
            beta_mode: ManifestMode::Ok,
            addr,
        }
    }

    fn manifest(&self, channel: &str) -> (u16, Vec<u8>, Option<Vec<u8>>) {
        // (status, body, package) — `None` for no package route.
        match channel {
            "beta" => match self.beta_mode {
                ManifestMode::Empty => (204, Vec::new(), None),
                ManifestMode::Broken => (
                    200,
                    br#"{"version": "not-a-version", "platforms": null}"#.to_vec(),
                    None,
                ),
                _ => {
                    let signature = match self.beta_mode {
                        ManifestMode::BadSignature => self
                            .beta_key
                            .signature_block(b"other bytes", &self.beta.version),
                        _ => self
                            .beta_key
                            .signature_block(&self.package, &self.beta.version),
                    };
                    (
                        200,
                        manifest_body(
                            &self.beta.version,
                            &self.beta.notes,
                            &signature,
                            &package_url(self.addr, "beta"),
                        )
                        .into_bytes(),
                        None,
                    )
                }
            },
            _ => {
                let signature = self
                    .stable_key
                    .signature_block(&self.package, &self.stable.version);
                (
                    200,
                    manifest_body(
                        &self.stable.version,
                        &self.stable.notes,
                        &signature,
                        &package_url(self.addr, "stable"),
                    )
                    .into_bytes(),
                    None,
                )
            }
        }
    }
}

fn package_url(addr: SocketAddr, channel: &str) -> String {
    format!("http://{addr}/pkg/{channel}.zip")
}

/// The manifest JSON the plugin deserializes (`RemoteRelease`'s static
/// shape with both Windows target keys).
fn manifest_body(version: &str, notes: &str, signature: &str, package_url: &str) -> String {
    // The `signature` member is the whole four-line `.sig` block
    // base64-encoded once more: the plugin's `base64_to_string` decodes
    // the field before handing the text to `Signature::decode`, so the
    // manifest carries base64(the full signature-block text).
    let encoded = base64(signature.as_bytes());
    format!(
        r#"{{"version":"{version}","notes":"{notes}","pub_date":"2026-12-12T00:00:00Z","platforms":{{"windows-x86_64-nsis":{{"url":"{package_url}","signature":"{encoded}"}},"windows-x86_64":{{"url":"{package_url}","signature":"{encoded}"}}}}}}"#
    )
}

/// The running loopback mock update service.
struct MockUpdateServer {
    addr: SocketAddr,
    state: Arc<StdMutex<ServerState>>,
    accept: Option<JoinHandle<()>>,
}

impl MockUpdateServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
        let addr = listener.local_addr().expect("listener address");
        let state = Arc::new(StdMutex::new(ServerState::new(addr)));
        let accept = std::thread::spawn({
            let state = Arc::clone(&state);
            move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { break };
                    let state = Arc::clone(&state);
                    std::thread::spawn(move || {
                        let _ = serve_conn(stream, state);
                    });
                }
            }
        });
        Self {
            addr,
            state,
            accept: None,
        }
        .with_accept(accept)
    }

    fn with_accept(mut self, accept: JoinHandle<()>) -> Self {
        self.accept = Some(accept);
        self
    }

    /// The channel endpoint URL this server serves.
    fn endpoint(&self, channel: &str) -> String {
        format!("http://{}/resource/{channel}/latest.json", self.addr)
    }

    /// The channel's public key (the lane's `pubkey`).
    fn pubkey(&self, channel: &str) -> String {
        match channel {
            "beta" => self.state.lock().unwrap().beta_key.pubkey_b64(),
            _ => self.state.lock().unwrap().stable_key.pubkey_b64(),
        }
    }

    /// Switches the beta channel's manifest mode.
    fn beta_mode(&self, mode: ManifestMode) {
        self.state.lock().unwrap().beta_mode = mode;
    }

    fn package(&self) -> Vec<u8> {
        self.state.lock().unwrap().package.clone()
    }
}

impl Drop for MockUpdateServer {
    fn drop(&mut self) {
        // The accept loop exits when the listener drops; the spawned
        // connection threads end with their streams.
        if let Some(accept) = self.accept.take() {
            drop(accept);
        }
    }
}

/// One connection: read the request line, route, answer, close.
fn serve_conn(mut stream: TcpStream, state: Arc<StdMutex<ServerState>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone().expect("the stream clones"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    // Drain the headers.
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header == "\r\n" || header == "\n" {
            break;
        }
    }

    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_owned();
    let (status, content_type, body): (u16, &str, Vec<u8>) =
        if path == "/pkg/beta.zip" || path == "/pkg/stable.zip" {
            (
                200,
                "application/octet-stream",
                state.lock().unwrap().package.clone(),
            )
        } else if path == "/resource/beta/latest.json" {
            let state = state.lock().unwrap();
            let (status, body, _) = state.manifest("beta");
            (status, "application/json", body)
        } else if path == "/resource/stable/latest.json" {
            let state = state.lock().unwrap();
            let (status, body, _) = state.manifest("stable");
            (status, "application/json", body)
        } else {
            (404, "text/plain", Vec::new())
        };

    let reason = match status {
        200 => "OK",
        204 => "No Content",
        _ => "Not Found",
    };
    let response = if status == 204 {
        "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_owned()
    } else {
        format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
    };
    stream.write_all(response.as_bytes())?;
    if status != 204 {
        stream.write_all(&body)?;
    }
    stream.flush()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// The dev-lane guard (the LUMICATCH_PROBE_URL precedent)
// ---------------------------------------------------------------------------

/// The suite-wide lock: the dev lane lives in process environment
/// variables, so every test that sets them must hold this lock for its
/// whole body — cargo test runs tests on parallel threads, and an
/// interleaved lane would point one test's app at another test's key.
static LANE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Sets the dev lane's two variables (both or neither — half a lane
/// must never fetch), restoring the previous values on drop so
/// parallel test threads never observe each other's lane.
struct DevLaneGuard {
    endpoint: Option<String>,
    pubkey: Option<String>,
}

impl DevLaneGuard {
    fn set(endpoint: &str, pubkey: &str) -> Self {
        let guard = Self::current();
        std::env::set_var("LUMICATCH_DEV_UPDATE_ENDPOINT", endpoint);
        std::env::set_var("LUMICATCH_DEV_UPDATE_PUBKEY", pubkey);
        guard
    }

    fn clear() -> Self {
        let guard = Self::current();
        std::env::remove_var("LUMICATCH_DEV_UPDATE_ENDPOINT");
        std::env::remove_var("LUMICATCH_DEV_UPDATE_PUBKEY");
        guard
    }

    fn current() -> Self {
        Self {
            endpoint: std::env::var("LUMICATCH_DEV_UPDATE_ENDPOINT").ok(),
            pubkey: std::env::var("LUMICATCH_DEV_UPDATE_PUBKEY").ok(),
        }
    }
}

impl Drop for DevLaneGuard {
    fn drop(&mut self) {
        match (self.endpoint.take(), self.pubkey.take()) {
            (Some(endpoint), Some(pubkey)) => {
                std::env::set_var("LUMICATCH_DEV_UPDATE_ENDPOINT", endpoint);
                std::env::set_var("LUMICATCH_DEV_UPDATE_PUBKEY", pubkey);
            }
            _ => {
                std::env::remove_var("LUMICATCH_DEV_UPDATE_ENDPOINT");
                std::env::remove_var("LUMICATCH_DEV_UPDATE_PUBKEY");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The mock app (the production plugin wiring over the mock runtime)
// ---------------------------------------------------------------------------

fn update_app() -> tauri::App<tauri::test::MockRuntime> {
    // The production wiring over the mock runtime. The one difference
    // from `mock_app`: the context carries an `updater` entry in
    // `plugins` — the plugin's setup deserializes its `Config` from
    // there, and `mock_context`'s empty plugin map would fail it with
    // `invalid type: null`. The entry is the minimal legal config (the
    // `pubkey` field is the one required member; every real decision —
    // endpoints, the actual pubkey — is applied per lane through the
    // updater builder, never through this file).
    let mut config = tauri::utils::config::Config::default();
    config
        .plugins
        .0
        .insert("updater".to_owned(), serde_json::json!({"pubkey": ""}));
    let package_info = tauri::PackageInfo {
        name: "test".into(),
        version: "0.5.0".parse().unwrap(),
        authors: "Tauri",
        description: "Tauri test",
        crate_name: "test",
    };
    let runtime_authority = tauri::runtime_authority!(
        std::collections::BTreeMap::default(),
        tauri::utils::acl::resolved::Resolved::default()
    );
    let context = tauri::Context::new(
        config,
        Box::new(tauri::test::noop_assets()),
        None,
        None,
        package_info,
        tauri::Pattern::Brownfield,
        runtime_authority,
        None,
    );
    let builder = tauri::test::mock_builder().plugin(update::plugin());
    builder.build(context).expect("the mock app builds")
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

/// FR-SH-06's channel decision — the 通道选择表. A preview build has no
/// channel; beta and stable builds are themselves.
#[test]
fn the_scope_to_channel_table() {
    assert_eq!(channel_for(ActivationScope::Preview), None);
    assert_eq!(
        channel_for(ActivationScope::Beta),
        Some(UpdateChannel::Beta)
    );
    assert_eq!(
        channel_for(ActivationScope::Stable),
        Some(UpdateChannel::Stable)
    );
}

/// The two channels are two distinct `https` endpoints (内测先于稳定
/// rides on the beta endpoint being a different URL from the stable
/// one); the endpoints are build-time injectable; an empty injection
/// counts as unset.
#[test]
fn the_channels_are_distinct_injectable_https_endpoints() {
    let beta = endpoint_for(UpdateChannel::Beta, None, None);
    let stable = endpoint_for(UpdateChannel::Stable, None, None);
    assert_ne!(beta, stable);
    for url in [&beta, &stable] {
        let parsed = url::Url::parse(url).expect("the placeholder endpoint parses");
        assert_eq!(parsed.scheme(), "https");
    }
    assert!(beta.contains("beta"));
    assert!(stable.contains("stable"));
    assert_eq!(
        endpoint_for(
            UpdateChannel::Beta,
            Some("https://real.example/b.json"),
            None
        ),
        "https://real.example/b.json"
    );
    assert_eq!(
        endpoint_for(UpdateChannel::Beta, Some("  "), None),
        endpoint_for(UpdateChannel::Beta, None, None)
    );
}

/// The lane needs both halves; a malformed endpoint or an empty key
/// degrades to no lane (never a startup failure).
#[test]
fn a_lane_needs_a_well_formed_endpoint_and_key() {
    let lane =
        UpdateLane::new("http://localhost:5182/b/latest.json", "  key  ").expect("the lane parses");
    assert_eq!(
        lane.endpoint.as_str(),
        "http://localhost:5182/b/latest.json"
    );
    assert_eq!(lane.pubkey, "key");
    for bad in [
        ("not a url", "key"),
        ("http://localhost:5182/x", "  "),
        ("http://localhost:5182/x", ""),
    ] {
        assert!(UpdateLane::new(bad.0, bad.1).is_none(), "{bad:?}");
    }
}

/// The loopback rule (the tests/common precedent): `localhost` and the
/// 127.* / ::1 addresses bypass the machine proxy; production
/// endpoints never do.
#[test]
fn loopback_endpoints_are_recognized() {
    for url in [
        "http://localhost:5182/beta/latest.json",
        "http://127.0.0.1:5182/beta/latest.json",
        "http://[::1]:5182/beta/latest.json",
    ] {
        assert!(is_loopback(&url::Url::parse(url).unwrap()), "{url}");
    }
    for url in [
        "https://updates.lumicatch.example/beta/latest.json",
        "https://updates.example.com/latest.json",
    ] {
        assert!(!is_loopback(&url::Url::parse(url).unwrap()), "{url}");
    }
}

/// The jobs-active gate's judgment: only non-terminal runs count.
#[test]
fn only_non_terminal_runs_are_active_jobs() {
    let active = vec![
        WorkStatus::Pending,
        WorkStatus::Parsing,
        WorkStatus::Fetching,
        WorkStatus::Downloading {
            file: "a.mp4".to_owned(),
            index: 1,
            count: 2,
            downloaded: 10,
            total: Some(20),
        },
    ];
    let terminal = vec![
        WorkStatus::Done { files: Vec::new() },
        WorkStatus::Failed {
            code: "download_failed".to_owned(),
        },
    ];
    assert_eq!(count_active_statuses(&active), 4);
    assert_eq!(count_active_statuses(&terminal), 0);
    assert_eq!(count_active_statuses(&[]), 0);
    assert_eq!(
        count_active_statuses(&[terminal[0].clone(), active[0].clone(), terminal[1].clone()]),
        1
    );
}

/// FR-SH-06-A1 — Given 新版本元数据 When 检查 Then 展示版本号与更新日志:
/// the beta lane's check answers `available` with the version and the
/// notes. Runs through the production wiring: the mock runtime's app
/// with the updater plugin, the dev lane pointed at the mock server.
#[test]
fn the_check_reports_the_version_and_notes() {
    let _lane_lock = LANE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = MockUpdateServer::start();
    let _lane = DevLaneGuard::set(&server.endpoint("beta"), &server.pubkey("beta"));
    let app = update_app();

    let dto = tauri::async_runtime::block_on(check_for_updates(app.handle().clone()))
        .expect("the check succeeds");
    assert_eq!(
        dto,
        UpdateCheckDto {
            status: "available",
            version: Some("0.6.0".to_owned()),
            notes: Some("T 4.5 mock beta release".to_owned()),
        }
    );
}

/// FR-SH-06 补充验收 — 内测先于稳定收到同一版本: the beta channel
/// offers 0.6.0 while the stable channel still offers 0.5.0 (the same
/// version rides the beta channel first); both lanes check against
/// their own key.
#[test]
fn the_beta_channel_is_ahead_of_the_stable_channel() {
    let _lane_lock = LANE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = MockUpdateServer::start();

    let _beta_lane = DevLaneGuard::set(&server.endpoint("beta"), &server.pubkey("beta"));
    let beta_app = update_app();
    let beta = tauri::async_runtime::block_on(check_for_updates(beta_app.handle().clone()))
        .expect("the beta check succeeds");
    drop(beta_app);
    drop(_beta_lane);

    let _stable_lane = DevLaneGuard::set(&server.endpoint("stable"), &server.pubkey("stable"));
    let stable_app = update_app();
    let stable = tauri::async_runtime::block_on(check_for_updates(stable_app.handle().clone()))
        .expect("the stable check succeeds");

    // The beta channel offers 0.6.0 — an update over the running 0.5.0.
    assert_eq!(beta.version.as_deref(), Some("0.6.0"));
    // The stable channel still serves 0.5.0 — the running version, so
    // the check answers "up to date": the same release rides the beta
    // channel ahead of the stable one.
    assert_eq!(stable.version, None);
    assert_eq!(stable.status, "up_to_date");
}

/// A check against a channel whose key is the *other* channel's — the
/// packages are signed per channel, so a lane with the wrong key sees
/// a signature it cannot trust (the 双通道 key separation the risk
/// table's "泄露则换通道公钥发版" rides on).
#[test]
fn the_channels_have_separate_keys() {
    let _lane_lock = LANE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = MockUpdateServer::start();
    // The lane points at the BETA endpoint but carries the STABLE
    // channel's public key: the beta channel's package is signed by the
    // beta key, so the mismatched lane must refuse the download at the
    // signature step — the pin that the two channels really are two
    // keys, and a package from one never verifies against the other.
    let _lane = DevLaneGuard::set(&server.endpoint("beta"), &server.pubkey("stable"));
    let app = update_app();

    // The manifest itself parses (the check succeeds — the manifest is
    // valid JSON and announces the beta version)…
    let result = tauri::async_runtime::block_on(check_for_updates(app.handle().clone()));
    if let Ok(dto) = result {
        assert_eq!(dto.status, "available");
    }

    // …but the package it serves does not verify against the stable
    // key: the download refuses with the signature failure, and the
    // app holds nothing.
    use lumicatch_lib::ui::update::download_update as download_command;
    let error = tauri::async_runtime::block_on(async {
        let handle = app.handle().clone();
        download_command(handle).await.err().unwrap()
    });
    assert_eq!(error.code, "update_bad_signature", "{error:?}");
    assert!(update::ensure_pending_cell(app.handle())
        .pending()
        .is_none());
}

/// FR-SH-06 补充验收 — 签名不匹配包被拒: a package whose signature does
/// not verify against the channel key is refused — `update_bad_signature`,
/// nothing held for install, nothing installed (校验失败报错不降级).
#[test]
fn a_bad_signature_package_is_refused() {
    let _lane_lock = LANE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = MockUpdateServer::start();
    server.beta_mode(ManifestMode::BadSignature);
    let _lane = DevLaneGuard::set(&server.endpoint("beta"), &server.pubkey("beta"));
    let app = update_app();

    let error = tauri::async_runtime::block_on(async {
        use lumicatch_lib::ui::update::download_update as download_command;
        let handle = app.handle().clone();
        download_command(handle).await.err().unwrap()
    });
    assert_eq!(error.code, "update_bad_signature", "{error:?}");
    // Nothing is held for install.
    assert!(update::ensure_pending_cell(app.handle())
        .pending()
        .is_none());
    // And the install, in turn, refuses with nothing held.
    let install = install_update(app.handle().clone(), false);
    assert!(install.is_err());
    assert_eq!(install.unwrap_err().code, "update_not_downloaded");
}

/// The download-verify-hold happy path: a well-signed package is
/// downloaded, verified, and held for the install.
#[test]
fn a_signed_package_downloads_and_is_held() {
    let _lane_lock = LANE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = MockUpdateServer::start();
    let _lane = DevLaneGuard::set(&server.endpoint("beta"), &server.pubkey("beta"));
    let app = update_app();

    use lumicatch_lib::ui::update::download_update as download_command;
    let dto = tauri::async_runtime::block_on(async {
        let handle = app.handle().clone();
        download_command(handle)
            .await
            .expect("the download succeeds")
    });
    assert_eq!(dto.version, "0.6.0");
    assert_eq!(dto.size, server.package().len() as u64);
    let pending = update::ensure_pending_cell(app.handle()).pending();
    assert!(pending.is_some(), "the verified package is held");
    // The held bytes are exactly the package the server served.
    let pending = pending.unwrap();
    assert_eq!(pending.bytes, server.package());
    assert_eq!(pending.update.version, "0.6.0");
}

/// FR-SH-06-H2 (automated half) — 更新源不可达时应用功能不受影响:
/// the check fails cleanly with `update_check_failed` and the app's
/// other state is untouched. (The manual half — the running app keeps
/// collecting — rides the L5 record.)
#[test]
fn an_unreachable_source_is_a_clean_failure() {
    let _lane_lock = LANE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // A lane pointing at a port with no listener: connection refused.
    let _lane = DevLaneGuard::set("http://127.0.0.1:1/latest.json", "key");
    let app = update_app();

    let error = tauri::async_runtime::block_on(check_for_updates(app.handle().clone()))
        .expect_err("the check fails");
    assert_eq!(error.code, "update_check_failed", "{error:?}");
}

/// 敌对 — 清单坏字段: a malformed manifest (bad version, null
/// platforms) fails the check with `update_check_failed`; the app is
/// otherwise unaffected.
#[test]
fn a_broken_manifest_is_a_clean_failure() {
    let _lane_lock = LANE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = MockUpdateServer::start();
    server.beta_mode(ManifestMode::Broken);
    let _lane = DevLaneGuard::set(&server.endpoint("beta"), &server.pubkey("beta"));
    let app = update_app();

    let error = tauri::async_runtime::block_on(check_for_updates(app.handle().clone()))
        .expect_err("the broken manifest fails the check");
    assert_eq!(error.code, "update_check_failed", "{error:?}");
}

/// The up-to-date path: a channel answering 204 (or nothing newer) is
/// `up_to_date` — a quiet answer, never an error.
#[test]
fn an_empty_channel_answers_up_to_date() {
    let _lane_lock = LANE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = MockUpdateServer::start();
    server.beta_mode(ManifestMode::Empty);
    let _lane = DevLaneGuard::set(&server.endpoint("beta"), &server.pubkey("beta"));
    let app = update_app();

    let dto = tauri::async_runtime::block_on(check_for_updates(app.handle().clone()))
        .expect("the empty channel is not an error");
    assert_eq!(
        dto,
        UpdateCheckDto {
            status: "up_to_date",
            version: None,
            notes: None,
        }
    );
}

/// A build with no lane (neither dev variable set) answers
/// `no_channel` without touching the network.
#[test]
fn no_lane_answers_no_channel() {
    let _lane_lock = LANE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _guard = DevLaneGuard::clear();
    let app = update_app();

    let dto = tauri::async_runtime::block_on(check_for_updates(app.handle().clone()))
        .expect("the laneless check is not an error");
    assert_eq!(
        dto,
        UpdateCheckDto {
            status: "no_channel",
            version: None,
            notes: None,
        }
    );
    // And the download, with no lane, refuses.
    use lumicatch_lib::ui::update::download_update as download_command;
    let error = tauri::async_runtime::block_on(async {
        let handle = app.handle().clone();
        download_command(handle).await.err().unwrap()
    });
    assert_eq!(error.code, "update_no_channel", "{error:?}");
}

/// The debug-build install refusal: a verified package is held, but
/// `install_update` never launches the installer from a debug build
/// (`update_debug_install`) — the Windows installer launch exits the
/// app, and a debug build's lanes point at mock servers.
#[test]
fn a_debug_build_never_installs() {
    let _lane_lock = LANE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = MockUpdateServer::start();
    let _lane = DevLaneGuard::set(&server.endpoint("beta"), &server.pubkey("beta"));
    let app = update_app();

    use lumicatch_lib::ui::update::download_update as download_command;
    tauri::async_runtime::block_on(async {
        let handle = app.handle().clone();
        download_command(handle)
            .await
            .expect("the download succeeds")
    });
    let error = install_update(app.handle().clone(), false).expect_err("debug refuses");
    assert_eq!(error.code, "update_debug_install", "{error:?}");
    // The held package survives the refusal — a release build with the
    // same cell would proceed to the installer.
    assert!(update::ensure_pending_cell(app.handle())
        .pending()
        .is_some());
}

/// The install command's engine-facing half: with no pending package
/// the refusal names the missing package — the engine lookup (which the
/// jobs gate reads the run table through) is absent here and must not
/// crash the command on the engine-less path either.
///
/// The jobs gate itself (`update_jobs_active`) sits **after** the
/// debug-build refusal in `install_gates`'s order, so a debug-mode
/// integration test can never reach it; its judgment (only
/// non-terminal runs count) and its gate order (including `force`
/// proceeding past it) are table-tested in `src/ui/update.rs`'s
/// `the_install_gates_run_in_order` and
/// `only_non_terminal_runs_are_active_jobs`. A true end-to-end jobs
/// refusal needs a release build against a real installer package
/// (T 4.10's lane).
#[test]
fn the_install_command_refuses_without_a_pending_package() {
    let _lane_lock = LANE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = MockUpdateServer::start();
    let _lane = DevLaneGuard::set(&server.endpoint("beta"), &server.pubkey("beta"));
    let app = update_app();

    // The engine-less install path: no runs in flight, no pending
    // update — the refusal names the missing package first.
    let error = install_update(app.handle().clone(), false).expect_err("nothing is held");
    assert_eq!(error.code, "update_not_downloaded", "{error:?}");
}
