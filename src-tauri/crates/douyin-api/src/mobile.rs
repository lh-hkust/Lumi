//! Douyin mobile App chain — the Story25 (日常作品) detail fallback.
//!
//! Reference: jiji262/douyin-downloader (MIT License),
//! `core/douyin_mobile.py`.
//!
//! The web `aweme/detail` endpoint answers `filter_reason=story_25_filter`
//! for daily works on every session shape (guest and logged in alike, aid
//! swaps don't help), and only the App interface serves the detail. This
//! module anonymously registers an app device, then requests the detail
//! with an `X-Gorgon` signature:
//!
//! * an **independent cookie-less session** — the user's web cookies never
//!   reach the App-API domains;
//! * the device is **cached at process level** (lazily registered — one
//!   anonymous device serves every detail request);
//! * a 200 with an empty/non-JSON body means the *device* was rejected —
//!   one retry on a fresh device; other failures keep the device;
//! * a 5 s total budget per `fetch_story_detail` call (the caller's
//!   preview card only has ~10 s and the web detail already spent some);
//! * every failure returns `None` and never raises — a protocol change
//!   degrades to “daily works still un downloadable”, exactly like before.
//!
//! # Injected app parameters
//!
//! The `aid` / `version_code` / `version_name` / device model ride in
//! [`MobileAppParams`] (defaults matching the reference constants); the
//! application supplies them from its `sign_config.toml`
//! (`DouyinSignConfig.app_id/app_version/device_model`), keeping this
//! crate free of config loading.

use std::sync::OnceLock;
use std::time::Duration;

use rand::RngCore;
use serde_json::Value;

use tokio::sync::Mutex;
use url::Url;

use crate::error::safe_error_text;
use crate::sign::xgorgon::x_gorgon;

/// The web endpoint's filter reason that routes here (the reference's
/// `STORY_FILTER_REASON`).
pub const STORY_FILTER_REASON: &str = "story_25_filter";

/// The device-registration endpoint's default (the reference's
/// `_REGISTER_URL`) — [`MobileAppParams::register_url`] overrides it so the
/// offline tests can point the chain at a loopback mock.
const DEFAULT_REGISTER_URL: &str = "https://log.snssdk.com/service/2/device_register/";

/// The App detail endpoint's default (the reference's `_DETAIL_URL`) —
/// [`MobileAppParams::detail_url`] overrides it.
const DEFAULT_DETAIL_URL: &str = "https://api.amemv.com/aweme/v1/aweme/detail/";

/// Total budget of one `fetch_story_detail` call (the reference's
/// `_REQUEST_TIMEOUT_SECONDS` — the preview card's ~10 s minus the web
/// detail's share).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// The detail's empty-body-answered retry budget: one fresh device (the
/// reference's `_MAX_DEVICE_ATTEMPTS`).
const MAX_DEVICE_ATTEMPTS: usize = 2;

/// Registration response body cap (the reference's `_REGISTER_MAX_BYTES`).
const REGISTER_MAX_BYTES: usize = 64 * 1024;

/// Detail response body cap (the reference's `_DETAIL_MAX_BYTES`).
const DETAIL_MAX_BYTES: usize = 4 * 1024 * 1024;

/// The injectable App-API parameters — the reference's module constants
/// (`_APP_ID` … `_DPI`), supplied by the application from its
/// `sign_config.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileAppParams {
    /// App `aid` (the reference's `1128`).
    pub aid: u32,
    /// App `version_code` (the reference's `390500`).
    pub version_code: u32,
    /// App `version_name` (the reference's `39.5.0`).
    pub version_name: String,
    /// App store channel (the reference's `wandoujia_aweme`).
    pub channel: String,
    /// Android version (the reference's `13`).
    pub os_version: String,
    /// Android API level (the reference's `33`).
    pub os_api: u32,
    /// Device model (the reference's `Pixel 6`).
    pub device_model: String,
    /// Device brand (the reference's `google`).
    pub device_brand: String,
    /// Screen density (the reference's `420`).
    pub dpi: u32,
    /// Screen resolution (the reference's `1080x2400`).
    pub resolution: String,
    /// The device-registration endpoint (the reference's
    /// `_REGISTER_URL` constant; injectable so the offline tests point the
    /// chain at a loopback mock).
    pub register_url: String,
    /// The App detail endpoint (the reference's `_DETAIL_URL`; injectable
    /// for the offline tests).
    pub detail_url: String,
}

impl Default for MobileAppParams {
    fn default() -> Self {
        Self {
            aid: 1128,
            version_code: 390_500,
            version_name: "39.5.0".to_owned(),
            channel: "wandoujia_aweme".to_owned(),
            os_version: "13".to_owned(),
            os_api: 33,
            device_model: "Pixel 6".to_owned(),
            device_brand: "google".to_owned(),
            dpi: 420,
            resolution: "1080x2400".to_owned(),
            register_url: DEFAULT_REGISTER_URL.to_owned(),
            detail_url: DEFAULT_DETAIL_URL.to_owned(),
        }
    }
}

impl MobileAppParams {
    /// The Cronet user agent (the reference's `_USER_AGENT`, format string
    /// and all).
    fn user_agent(&self) -> String {
        format!(
            "com.ss.android.ugc.aweme/{} (Linux; U; Android {}; zh_CN; {}; \
             Build/TQ3A.230805.001; Cronet/TTNetVersion:6b6f6e6e 2024-04-10 \
             QuicVersion:47946d2a 2024-03-28)",
            self.version_code, self.os_version, self.device_model
        )
    }

    /// The common App-API query parameters (the reference's `_APP_QUERY`,
    /// Python-dict order preserved).
    fn app_query(&self) -> Vec<(String, String)> {
        let version_code = self.version_code.to_string();
        vec![
            ("aid".to_owned(), self.aid.to_string()),
            ("app_name".to_owned(), "aweme".to_owned()),
            ("version_code".to_owned(), version_code.clone()),
            ("version_name".to_owned(), self.version_name.clone()),
            ("device_platform".to_owned(), "android".to_owned()),
            ("os".to_owned(), "android".to_owned()),
            ("os_version".to_owned(), self.os_version.clone()),
            ("ssmix".to_owned(), "a".to_owned()),
            ("language".to_owned(), "zh".to_owned()),
            ("channel".to_owned(), self.channel.clone()),
            ("device_type".to_owned(), self.device_model.clone()),
            ("device_brand".to_owned(), self.device_brand.clone()),
            // The query form spells the resolution with a star (`1080*2400`),
            // while the register body spells it with an x (`1080x2400`).
            ("resolution".to_owned(), self.resolution.replace('x', "*")),
            ("dpi".to_owned(), self.dpi.to_string()),
            ("host_abi".to_owned(), "arm64-v8a".to_owned()),
            ("manifest_version_code".to_owned(), version_code.clone()),
            ("update_version_code".to_owned(), version_code),
            ("ac".to_owned(), "wifi".to_owned()),
            ("app_type".to_owned(), "normal".to_owned()),
        ]
    }
}

/// One registered anonymous app device (the reference's `MobileDevice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileDevice {
    /// The platform-assigned device id.
    pub device_id: String,
    /// The platform-assigned install id.
    pub install_id: String,
    /// Our generated device cookie id.
    pub cdid: String,
    /// Our generated open udid.
    pub openudid: String,
}

/// The process-level device cache (the reference's module-global
/// `_cached_device`). A tokio mutex: registration is an await point, and
/// serializing concurrent fallbacks onto one device probe is the same
/// outcome the reference's single-threaded asyncio loop produces.
static CACHED_DEVICE: OnceLock<Mutex<Option<MobileDevice>>> = OnceLock::new();

fn device_cache() -> &'static Mutex<Option<MobileDevice>> {
    CACHED_DEVICE.get_or_init(|| Mutex::new(None))
}

/// Drops the cached device (tests only — the reference's
/// `reset_device_cache`).
pub async fn reset_device_cache() {
    *device_cache().lock().await = None;
}

/// Unix seconds + the millisecond rticket (the reference's `_timestamps`).
fn timestamps() -> (u64, String) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (now.as_secs(), now.as_millis().to_string())
}

/// The request-signature headers (the reference's `_signed_headers`):
/// UA + `X-Gorgon` (query signed as sent, `X-Khronos` carrying the same
/// second) + the SDK headers; a body adds the JSON content type and the
/// `X-SS-STUB` MD5.
fn signed_headers(
    params: &MobileAppParams,
    query: &str,
    khronos: u64,
    body: Option<&str>,
) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = vec![
        ("User-Agent".to_owned(), params.user_agent()),
        (
            "X-Gorgon".to_owned(),
            x_gorgon(query, khronos as u32, body.unwrap_or(""), ""),
        ),
        ("X-Khronos".to_owned(), khronos.to_string()),
        ("sdk-version".to_owned(), "2".to_owned()),
        ("passport-sdk-version".to_owned(), "203226".to_owned()),
    ];
    if let Some(body) = body {
        headers.push((
            "Content-Type".to_owned(),
            "application/json; charset=utf-8".to_owned(),
        ));
        headers.push((
            "X-SS-STUB".to_owned(),
            format!("{:X}", md5::compute(body.as_bytes())),
        ));
    }
    headers
}

/// The query string exactly as signed and sent (the crate's
/// `urlencode`-parity helper — Python `urlencode`, byte for byte).
fn urlencode(pairs: &[(String, String)]) -> String {
    crate::client::urlencode(pairs)
}

/// Builds the exact URL: base + pre-encoded query, sent verbatim (the
/// reference's `URL(…, encoded=True)` — re-encoding would break the
/// X-Gorgon signature).
fn exact_url(base: &str, query: &str) -> Url {
    Url::parse(&format!("{base}?{query}")).expect("the exact App-API URL parses")
}

/// Reads a response body up to `limit` bytes; more than that abandons the
/// read and answers `None` (the reference's `_read_capped`) so an
/// oversized body never enters memory.
async fn read_capped(mut response: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    let mut received: Vec<u8> = Vec::with_capacity(1024);
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                received.extend_from_slice(&chunk);
                if received.len() > limit {
                    return None;
                }
            }
            // End of stream — the body (within budget) is complete.
            Ok(None) => return Some(received),
            // A read failure abandons the read (the reference's exception
            // path collapses to a failed fetch).
            Err(_) => return None,
        }
    }
}

/// A JSON object body, or `None` for empty/non-JSON/non-object bodies (the
/// reference's `_json_object`).
fn json_object(body: Option<&[u8]>) -> Option<Value> {
    let body = body?;
    let parsed: Value = serde_json::from_slice(body).ok()?;
    parsed.as_object().cloned().map(Value::Object)
}

/// One minimal JSON string escape (the register body's hand-built JSON
/// needs only quotes/backslash/control escaping; non-ASCII stays raw like
/// the reference's `ensure_ascii=False`).
fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// The device-registration body (the reference's `_register_body`) — built
/// by hand to keep the reference's exact key order (a `serde_json` map
/// would sort keys; the body is signed by X-SS-STUB, so only self-consistency
/// is required, but order parity keeps it diffable against the reference).
fn register_body(params: &MobileAppParams, cdid: &str, openudid: &str, khronos: u64) -> String {
    let s = |value: &str| format!("\"{}\"", json_escape(value));
    format!(
        "{{\"magic_tag\":\"ss_app_log\",\"header\":{{\
\"display_name\":{display_name},\
\"aid\":{aid},\
\"channel\":{channel},\
\"package\":\"com.ss.android.ugc.aweme\",\
\"app_version\":{app_version},\
\"version_code\":{version_code},\
\"manifest_version_code\":{version_code},\
\"update_version_code\":{version_code},\
\"os\":\"Android\",\
\"os_version\":{os_version},\
\"os_api\":{os_api},\
\"device_model\":{device_model},\
\"device_brand\":{device_brand},\
\"cpu_abi\":\"arm64-v8a\",\
\"density_dpi\":{dpi},\
\"resolution\":\"{resolution}\",\
\"language\":\"zh\",\
\"region\":\"CN\",\
\"tz_name\":\"Asia/Shanghai\",\
\"cdid\":{cdid},\
\"openudid\":{openudid},\
\"clientudid\":{client_udid},\
\"req_id\":{req_id}\
}},\"_gen_time\":{khronos}}}",
        display_name = s("抖音"),
        aid = params.aid,
        channel = s(&params.channel),
        app_version = s(&params.version_name),
        version_code = params.version_code,
        os_version = s(&params.os_version),
        os_api = params.os_api,
        device_model = s(&params.device_model),
        device_brand = s(&params.device_brand),
        dpi = params.dpi,
        resolution = params.resolution,
        cdid = s(cdid),
        openudid = s(openudid),
        client_udid = s(&random_uuid4()),
        req_id = s(&random_uuid4()),
        khronos = khronos,
    )
}

/// A random v4 UUID in the canonical 8-4-4-4-12 lowercase form (the
/// reference's `uuid.uuid4()`).
fn random_uuid4() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40; // version 4
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // variant 10
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// A 16-hex-character random openudid (the reference's 8 `os.urandom` bytes).
fn random_openudid() -> String {
    let mut bytes = [0u8; 8];
    rand::rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Registers one anonymous app device (the reference's `_register_device`):
/// random cdid/openudid, X-Gorgon/X-Khronos/X-SS-STUB signed, redirects
/// refused (a cross-host 307/308 must not replay the device-identifying
/// body), response capped at 64 KiB, both ids validated.
async fn register_device(
    session: &reqwest::Client,
    proxy: Option<&str>,
    params: &MobileAppParams,
) -> Option<MobileDevice> {
    let _ = proxy; // the proxy is baked into `session` by the caller
    let cdid = random_uuid4();
    let openudid = random_openudid();
    let (khronos, rticket) = timestamps();
    let mut query_pairs = params.app_query();
    query_pairs.extend([
        ("cpu_support64".to_owned(), "true".to_owned()),
        ("cdid".to_owned(), cdid.clone()),
        ("openudid".to_owned(), openudid.clone()),
        ("ts".to_owned(), khronos.to_string()),
        ("_rticket".to_owned(), rticket),
    ]);
    let query = urlencode(&query_pairs);
    let body = register_body(params, &cdid, &openudid, khronos);
    let headers = signed_headers(params, &query, khronos, Some(&body));

    let mut request = session
        .post(exact_url(&params.register_url, &query))
        .body(body.into_bytes());
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let Ok(response) = request.send().await else {
        tracing::warn!("story fallback: device register request failed");
        return None;
    };
    let status = response.status().as_u16();
    let raw = if status == 200 {
        read_capped(response, REGISTER_MAX_BYTES).await
    } else {
        None
    };
    let data = json_object(raw.as_deref()).unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    let text_of = |key: &str| -> String {
        data.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let device_id = text_of("device_id_str");
    let install_id = text_of("install_id_str");
    // The reference rejects ids that are nothing but zeros.
    if device_id.trim_matches('0').is_empty() || install_id.trim_matches('0').is_empty() {
        tracing::warn!(status, "story fallback: device_register returned no ids");
        return None;
    }
    tracing::info!("story fallback: registered an anonymous app device");
    Some(MobileDevice {
        device_id,
        install_id,
        cdid,
        openudid,
    })
}

/// The cached device, registering on first use (the reference's `_device`).
async fn device(
    session: &reqwest::Client,
    proxy: Option<&str>,
    params: &MobileAppParams,
) -> Option<MobileDevice> {
    let mut cache = device_cache().lock().await;
    if let Some(cached) = cache.as_ref() {
        return Some(cached.clone());
    }
    let fresh = register_device(session, proxy, params).await?;
    *cache = Some(fresh.clone());
    Some(fresh)
}

/// Evicts the cached device when it is the one that was rejected (the
/// reference's `_evict`).
async fn evict(device: &MobileDevice) {
    let mut cache = device_cache().lock().await;
    if cache.as_ref() == Some(device) {
        *cache = None;
    }
}

/// Requests the App detail (the reference's `_request_detail`): returns
/// `(detail, device_still_usable)`. A 200 with an empty/non-JSON body is a
/// *device* rejection (switch devices, one retry); a non-200 is not
/// evidence against the device.
async fn request_detail(
    session: &reqwest::Client,
    proxy: Option<&str>,
    params: &MobileAppParams,
    device: &MobileDevice,
    aweme_id: &str,
) -> (Option<Value>, bool) {
    let _ = proxy;
    let (khronos, rticket) = timestamps();
    let mut query_pairs = params.app_query();
    query_pairs.extend([
        ("aweme_id".to_owned(), aweme_id.to_owned()),
        ("is_guest_mode".to_owned(), "0".to_owned()),
        ("minor_status".to_owned(), "0".to_owned()),
        ("device_id".to_owned(), device.device_id.clone()),
        ("iid".to_owned(), device.install_id.clone()),
        ("cdid".to_owned(), device.cdid.clone()),
        ("openudid".to_owned(), device.openudid.clone()),
        ("ts".to_owned(), khronos.to_string()),
        ("_rticket".to_owned(), rticket),
    ]);
    let query = urlencode(&query_pairs);
    let headers = signed_headers(params, &query, khronos, None);

    let mut request = session.get(exact_url(&params.detail_url, &query));
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let Ok(response) = request.send().await else {
        // Transport failure — not evidence against the device.
        tracing::warn!("story fallback: app detail request failed");
        return (None, true);
    };
    let status = response.status().as_u16();
    if status != 200 {
        tracing::warn!(status, "story fallback: app detail HTTP status");
        return (None, true);
    }
    let Some(body) = read_capped(response, DETAIL_MAX_BYTES).await else {
        tracing::warn!(
            limit = DETAIL_MAX_BYTES,
            "story fallback: app detail body exceeds the cap"
        );
        return (None, true);
    };
    let Some(data) = json_object(Some(&body)) else {
        // 200 with an empty/invalid body = the request (signature or
        // device) was rejected — try one fresh device.
        tracing::warn!("story fallback: app detail returned an empty body");
        return (None, false);
    };
    let detail = data.get("aweme_detail");
    let status_code = data.get("status_code").and_then(Value::as_i64).unwrap_or(0);
    if status_code != 0 || !detail.is_some_and(Value::is_object) {
        tracing::info!(status_code, "story fallback: app detail unavailable");
        return (None, true);
    }
    let detail = detail.cloned().unwrap_or(Value::Null);
    let returned_id = detail
        .get("aweme_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if returned_id != aweme_id {
        tracing::warn!("story fallback: app detail returned a different aweme");
        return (None, true);
    }
    (Some(detail), true)
}

/// Fetches a daily (Story25) work's detail via the App interface; answers
/// `None` on every failure and never raises (the reference's
/// `fetch_story_detail`).
///
/// `proxy` is an optional proxy URL (`http://…`); the session is
/// cookie-less and redirect-refusing, budgeted at 5 s total.
pub async fn fetch_story_detail(
    aweme_id: &str,
    proxy: Option<&str>,
    params: &MobileAppParams,
) -> Option<Value> {
    // Any reqwest client panics until a process-default rustls provider
    // exists (rustls-no-provider) — install ring first, like every client
    // site in this crate.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let mut builder = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());
    if let Some(proxy) = proxy.filter(|proxy| !proxy.is_empty()) {
        match reqwest::Proxy::all(proxy) {
            Ok(proxy) => builder = builder.proxy(proxy),
            Err(err) => {
                // The raw error text can echo the proxy URL (it can carry
                // credentials) — log the redacted line.
                tracing::warn!(
                    error = %safe_error_text(&err.to_string()),
                    "story fallback: invalid proxy"
                );
            }
        }
    }
    let Ok(session) = builder.build() else {
        tracing::warn!("story fallback: session build failed");
        return None;
    };

    for _attempt in 0..MAX_DEVICE_ATTEMPTS {
        let device = match device(&session, proxy, params).await {
            Some(device) => device,
            None => return None,
        };
        let (detail, device_ok) = request_detail(&session, proxy, params, &device, aweme_id).await;
        if detail.is_some() || device_ok {
            return detail;
        }
        evict(&device).await;
    }
    None
}
