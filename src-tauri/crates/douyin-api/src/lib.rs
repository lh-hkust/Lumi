//! `douyin-api` — the douyin social-platform API surface as a standalone
//! library crate.
//!
//! Full Rust re-implementation of the douyin web/App API stack of the
//! reference project [jiji262/douyin-downloader](https://github.com/jiji262/douyin-downloader)
//! (MIT License — local reference copy used during the port). One crate,
//! three layers:
//!
//! | Layer | Reference (Python) | Module |
//! |-------|--------------------|--------|
//! | Sign engine | `utils/abogus.py`, `utils/xbogus.py`, `utils/xgorgon.py`, `utils/websign.py`, `utils/abogus.py` (`BrowserFingerprintGenerator`), `auth/ms_token_manager.py` + `auth/ms_token_conf.py` | [`sign`] |
//! | API client | `core/api_client.py` (`DouyinAPIClient`) — all **25** public endpoint methods, `get_user_info_via_page` included (**intentionally retained**: the user required a full port of the reference API surface; the app-side route matrix decides when to degrade to the page channel) | [`client`] |
//! | Mobile App chain | `core/douyin_mobile.py` (Story25 detail fallback) | [`mobile`] |
//!
//! # What this crate is (and is not)
//!
//! * It is the **application-side foundation** of the my-content fix: the
//!   reference's endpoint/parameter chain — `resolve_own_sec_uid` via
//!   `POST`-shaped `profile/self`, `listcollection` (form-encoded POST,
//!   `cursor` in the body), the following list's time-cursor pagination
//!   (`max_time`/`min_time` + `user_id`/`gps_access`/`address_book_access`/
//!   `min_change`/`source_type=1`, response keys `followings`/`follow_list`/
//!   `user_list`) — lives here, 1:1 with the reference.
//! * It is **not** the app wiring: nothing under `src-tauri/src/` consumes
//!   this crate yet. The app's own `platform::douyin` adapter keeps its
//!   in-tree sign modules and endpoints until T4 repoints it onto this crate
//!   (see “T4 convergence” below).
//! * It carries **no LumiCatch domain types** (no `WorkMeta`, no storage
//!   shapes): every endpoint answers `serde_json::Value` or the lightweight
//!   normalized types defined here, so the anti-corruption layer stays on
//!   the application side, exactly like the reference's plain-dict payloads.
//!
//! # Salts and configuration stay application-side
//!
//! Every rotating value — the ABogus digest salt (`cus`/`dhzx`), the Argus
//! `x-secsdk-web-signature` salt, the mobile App parameters (`aid`,
//! `version_code`, device model) — is a **call-site parameter** in this
//! crate, never a compiled-in constant and never a file this crate reads:
//! [`DouyinApiClient::new`](client::DouyinApiClient::new) **fails loudly**
//! on a missing salt instead of silently falling back to one.
//! The application loads `sign_config.toml` (AGENTS.md red line:
//! configuration/source separation) and injects the values; that keeps the
//! crate pure-algorithm and the salt swap a config edit.
//!
//! # Offline test discipline
//!
//! Every unit and integration test in this crate is **offline**: networked
//! behaviors are exercised against hand-rolled loopback HTTP servers
//! (tokio `TcpListener`), and the msToken generation tests run the mock or
//! fallback paths only — no test touches the real douyin/bytedance/GitHub
//! endpoints. Fixtures under `tests/fixtures/` are synthetic; no real cookie
//! or token value appears anywhere in this crate.
//!
//! # T4 convergence plan (the intentional intermediate state)
//!
//! The application currently carries its own Rust ports of the four sign
//! algorithms under `src-tauri/src/platform/douyin/sign/` (T 1.2). This
//! crate ports that same code forward — plus everything the reference has
//! and the in-tree module never grew (the `MsTokenManager` network paths,
//! the fingerprint generator, the API client, the mobile chain) — so the two
//! implementations **temporarily coexist** during T2/T3. T4 (a separate
//! task) converges them: the app adapter repoints onto this crate and the
//! in-tree `platform::douyin::sign` modules are deleted in that same change,
//! leaving one implementation. The golden fixtures are duplicated on both
//! sides until then so both implementations stay pinned byte-exact against
//! the Python reference through the transition.
//!
//! # License note
//!
//! The reference implementation is MIT-licensed; this port keeps the
//! algorithmic correspondence documented per module and inherits the
//! repository's MIT stance for its own code.

pub mod client;
pub mod error;
pub mod mobile;
pub mod sign;
